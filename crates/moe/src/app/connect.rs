use std::sync::Arc;
use std::time::Instant;

use futures::channel::mpsc;
use gpui::Context;
use moe_acp::{AgentKind, Client, Event};
use moe_core::orchestrator::{self, Decision};
use moe_plugins::wit;
use moe_core::{Item, Level};
use moe_i18n::I18n;
use serde_json::{Value, json};

use crate::session::parse_models;
use super::*;

impl Moe {
    // ---- agent side ---------------------------------------------------------

    fn mcp_servers(&self, sid: u64) -> Vec<Value> {
        let mut v = self.plugins.mcp_servers();
        match std::env::current_exe() {
            Ok(exe) => v.push(moe_mcp::server_entry(&exe, &self.sessions.iter().find(|s| s.id == sid).map(|s| s.key.clone()).unwrap_or_default())),
            Err(e) => tracing::warn!(error = %e, "no current exe; sessions MCP not offered"),
        }
        v
    }

    pub(super) fn connect(&mut self, sid: u64, cx: &mut Context<Self>) {
        let mcp = self.mcp_servers(sid);
        let thinking = self.thinking_display.clone();
        let Some(s) = self.session_mut(sid) else { return };
        s.connecting = true;
        let (agent, cwd, profile_id) = (s.agent, s.cwd.clone(), s.profile_id.clone());
        let extra_env = self.profile_env(agent, profile_id.as_deref());
        let worktree = self.sessions.iter().find(|s| s.id == sid)
            .filter(|s| matches!(s.role.as_str(), "worker" | "reviewer") && s.worktree.as_ref() == Some(&s.cwd))
            .and_then(|s| s.card_id)
            .and_then(|id| crate::store::with("session card", |db| db.card(id)))
            .map(|c| (std::path::PathBuf::from(c.project), c.id));
        let Some(s) = self.session_mut(sid) else { return };
        let meta = json!({"model": s.model, "effort": s.effort, "thinking": thinking, "resume": s.t.resume, "permission_mode": s.perm_mode});
        // Antigravity resumes with session/load and replays its history: drop the replay.
        s.replaying = s.agent == AgentKind::Agy && s.t.resume.is_some();
        let key = s.key.clone();
        let (tx, mut rx) = mpsc::unbounded::<Event>();
        let loaded = tx.clone();
        cx.spawn(async move |this, cx| {
            // The agent runs under its own detached `moe hold`, so it outlives this app
            // (restart, update, crash); events reach us through the holder's socket.
            let k = key.clone();
            let c2 = cwd.clone();
            let env_hold = extra_env.clone();
            let held = cx.background_executor().spawn(async move {
                if let Some((project, card)) = worktree {
                    crate::orchestra::restore_session_worktree(&project, card, &c2).map_err(moe_acp::AcpError::Hold)?;
                }
                moe_acp::hold::spawn_with_env(&k, agent, &c2, &env_hold).and_then(|sock| Client::attach(&sock, 0))
            }).await;
            let client = match held {
                Ok((c, mut events)) => {
                    let fwd = tx.clone();
                    cx.background_executor()
                        .spawn(async move {
                            while let Some(e) = events.next().await {
                                if fwd.unbounded_send(e).is_err() {
                                    break;
                                }
                            }
                        })
                        .detach();
                    Ok(c)
                }
                Err(e) => {
                    tracing::warn!(sid, error = %e, "agent holder unavailable; running the agent inside Moe (it stops when Moe quits)");
                    Client::spawn_with_env(agent, &cwd, tx, &extra_env)
                }
            };
            let opened = cx
                .background_executor()
                .spawn(async move {
                    let c = client?;
                    let (id, result) = c.open_session(&cwd, mcp, meta).await?;
                    let _ = loaded.unbounded_send(Event::Loaded);
                    Ok::<_, moe_acp::AcpError>((c, id, result))
                })
                .await;
            if this.update(cx, |this, cx| this.connected(sid, opened, cx)).is_err() {
                return;
            }
            while let Some(ev) = rx.next().await {
                if this.update(cx, |this, cx| this.on_event(sid, ev, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// After a restart: picks up an agent still running under its holder, replaying what
    /// it said since the transcript was last saved. No new ACP session is opened.
    pub fn reattach(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        if s.client.is_some() || s.acp_id.is_none() || !moe_acp::hold::alive(&s.key) {
            return;
        }
        let (sock, from) = (moe_acp::hold::sock_path(&s.key), s.last_seq);
        tracing::info!(sid, key = %s.key, from, "reattaching to held agent");
        // A prompt unanswered when saved: its end comes in the replay. Output saved after a turn
        // end (the agent woke on its own) is not a turn Moe sent, and nothing would ever end it.
        s.running = s.t.awaiting_turn_end();
        if s.running {
            s.turn_started = Some(Instant::now());
        }
        cx.spawn(async move |this, cx| {
            let attached = cx.background_executor().spawn(async move { Client::attach(&sock, from) }).await;
            let mut rx = match attached {
                Ok((c, rx)) => {
                    let ok = this.update(cx, |this, cx| {
                        if let Some(s) = this.session_mut(sid) {
                            s.client = Some(c);
                        }
                        cx.notify();
                    });
                    if ok.is_err() {
                        return;
                    }
                    rx
                }
                Err(e) => {
                    tracing::warn!(sid, error = %e, "reattach failed");
                    this.update(cx, |this, cx| {
                        if let Some(s) = this.session_mut(sid) {
                            s.running = false;
                            s.acp_id = None;
                        }
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            while let Some(ev) = rx.next().await {
                if this.update(cx, |this, cx| this.on_event(sid, ev, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn connected(&mut self, sid: u64, opened: Result<(Arc<Client>, String, Value), moe_acp::AcpError>, cx: &mut Context<Self>) {
        let hint = self.i18n.t("connect-hint");
        let Some(s) = self.session_mut(sid) else { return };
        s.connecting = false;
        match opened {
            Ok((c, id, result)) => {
                tracing::info!(sid, acp = %id, "session open");
                let (models, current) = parse_models(&result);
                let agent = s.agent;
                if !models.is_empty() {
                    s.models.clone_from(&models);
                }
                if s.model.is_none() {
                    s.model = current;
                }
                if !crate::session::is_placeholder_models(&models) {
                    self.discovered_models.insert(agent, models);
                }
                let Some(s) = self.session_mut(sid) else { return };
                s.client = Some(c);
                s.acp_id = Some(id.clone());
                // Antigravity's own session id is its resume token.
                if s.agent == AgentKind::Agy {
                    s.t.resume = Some(id.clone());
                }
                // Plugins (e.g. Backboard) hear about it; they never block the chat.
                let ev = wit::Event::SessionStart(wit_session(s));
                self.plugins.emit(ev);
                // The acp id is the resume token: without a save a crash before the first turn ends loses it.
                self.save(sid);
                let Some(s) = self.session_mut(sid) else { return };
                for blocks in std::mem::take(&mut s.queue) {
                    self.send_blocks(sid, blocks, cx);
                }
            }
            Err(e) => {
                tracing::error!(sid, error = %e, "could not open session");
                s.failed = true;
                s.queue.clear();
                s.t.items.push(Item::Error { text: format!("{e}\n{hint}") });
            }
        }
        cx.notify();
    }

    fn on_event(&mut self, sid: u64, ev: Event, cx: &mut Context<Self>) {
        // A question card takes the keyboard when it shows (see `render`).
        if let Event::Permission { params, .. } = &ev
            && params["toolCall"]["_meta"]["moe"]["questions"].is_array()
        {
            self.ask_autofocus = Some(sid);
        }
        // Live rate-limit updates from Claude Code stream.
        if let Event::Update(params) = &ev
            && params["update"]["sessionUpdate"] == "session_info_update"
            && let Some(rl) = params["update"]["_meta"]["moe"]["rateLimit"].as_object()
        {
            let val = serde_json::Value::Object(rl.clone());
            let (s_agent, s_profile) = self.sessions.iter().find(|s| s.id == sid).map_or((AgentKind::Claude, None), |s| (s.agent, s.profile_id.clone()));
            self.profile_limits.entry((s_agent, s_profile.clone())).or_default().apply_event(&val);
            if s_agent == AgentKind::Claude && s_profile.is_none() {
                self.claude_limits.get_or_insert_default().apply_event(&val);
            }
        }
        // Persistent permission rules answer before the mode or the user does.
        let rule_ctx = matches!(ev, Event::Permission { .. }).then(|| (self.perm_rules.clone(), self.project_of(sid).map(|p| p.display().to_string()).unwrap_or_default(), I18n::new(self.i18n.lang)));
        let is_current = self.current == Some(sid);
        let is_stream_chunk = matches!(
            &ev,
            Event::Update(p) if matches!(p["update"]["sessionUpdate"].as_str(), Some("agent_message_chunk" | "agent_thought_chunk"))
        );
        let Some(s) = self.session_mut(sid) else { return };
        // The replay point moves only once the transcript has applied everything before it.
        if let Event::Seq(n) = ev {
            s.last_seq = n;
            return;
        }
        if s.replaying && !matches!(ev, Event::Loaded | Event::Exited(_)) {
            return;
        }
        match ev {
            Event::Loaded => s.replaying = false,
            Event::Seq(_) => {}
            Event::Update(params) => {
                let update = &params["update"];
                if update["sessionUpdate"] == "_moe_steer_taken"
                    && let Some(mid) = update["messageId"].as_u64()
                {
                    s.accept_steer(mid);
                } else {
                    s.t.apply(&params);
                }
            }
            // A prompt sent before a restart finished while Moe was away.
            Event::Orphan(v) => {
                if s.running
                    && let Some(r) = v.get("result").filter(|r| r.get("stopReason").is_some()).cloned()
                {
                    tracing::info!(sid, "turn that ended while Moe was away");
                    self.turn_done(sid, Ok(r), cx);
                    return;
                }
                tracing::debug!(sid, ?v, "orphan response ignored");
            }
            Event::Permission { id, params } => {
                s.t.push_permission(id.clone(), &params);
                let last = s.t.items.len() - 1;
                if rule_ctx.is_some_and(|(rules, project, i)| super::perm::rule_answer(s, last, &rules, &project, &i)) {
                    // answered by a persistent rule
                } else if auto_answer(s, last) {
                    // answered by the session's permission mode
                } else if s.level.auto_approve()
                    && let Some(Item::Permission(p)) = s.t.items.last_mut()
                    && p.questions.is_empty()
                    && let Some(o) = p.options.iter().find(|o| o.kind == "allow_once")
                {
                    tracing::info!(sid, title = %p.title, "ultra: auto-approved once");
                    if let Some(c) = &s.client {
                        c.respond(id, moe_acp::permission_selected(&o.id));
                    }
                    p.answer = Some(o.name.clone());
                }
            }
            // Only the connection ended (a newer attach, or Moe is going away): the agent lives on.
            Event::Exited(_) if s.client.as_ref().is_some_and(|_| moe_acp::hold::alive(&s.key)) && !s.connecting => {
                tracing::info!(sid, "detached from held agent; it keeps running");
                s.client = None;
            }
            Event::Exited(tail) => {
                tracing::warn!(sid, "agent process exited");
                s.t.agent_exited();
                if s.running || s.connecting || !tail.is_empty() && s.client.is_some() {
                    let last = tail.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().to_string();
                    s.t.items.push(Item::Error { text: format!("agent exited. {last}") });
                }
                s.client = None;
                s.acp_id = None;
                s.running = false;
                s.connecting = false;
                s.idle_compacting = false;
                for message in &mut s.queued {
                    message.steering = false;
                    message.changing = false;
                }
            }
        }
        // Work the agent does on its own (a background task woke it) counts as activity.
        if let Some(s) = self.session_mut(sid)
            && s.t.awake.is_some()
        {
            s.last_activity = std::time::SystemTime::now();
        }
        self.ensure_ticking(cx);
        if is_stream_chunk {
            if is_current {
                self.schedule_notify(cx);
            }
        } else {
            cx.notify();
        }
    }

    /// Fires a silent `/compact` while a Claude session is idle (just before the 1h prompt cache expires).
    pub fn start_idle_compaction(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        if s.running || s.connecting || s.client.is_none() || s.acp_id.is_none() || s.idle_compacting {
            return;
        }
        tracing::info!(sid, key = %s.key, "starting idle compaction before prompt cache expires");
        s.idle_compacting = true;
        s.idle_compacted_at = Some(s.last_activity);
        if !s.t.items.iter().rev().take(3).any(|it| matches!(it, Item::Compact { done: false, .. })) {
            s.t.items.push(Item::Compact { done: false, from: 0, to: None, idle: true });
        }
        self.send_blocks(sid, vec![json!({"type": "text", "text": "/compact"})], cx);
        cx.notify();
    }

    pub(super) fn turn_done(&mut self, sid: u64, r: Result<Value, moe_acp::AcpError>, cx: &mut Context<Self>) {
        // The agent's late reply to a turn cancel_turn already closed locally.
        if self.sessions.iter().any(|s| s.id == sid && !s.running && s.turn_started.is_none()) {
            tracing::debug!(sid, "late end of a turn already closed");
            return;
        }
        let was_idle_compact = self.sessions.iter().any(|s| s.id == sid && s.idle_compacting);
        // Coordinator/worker bookkeeping once this turn is fully recorded.
        let me = cx.entity();
        // The user's queued message first, then coordinator notes (they wait for an idle session).
        let me2 = me.clone();
        cx.defer(move |cx| me2.update(cx, |this, cx| this.send_queued(sid, cx)));
        if !was_idle_compact {
            cx.defer(move |cx| me.update(cx, |this, cx| this.orchestra_turn_end(sid, cx)));
        }
        let Some(s) = self.session_mut(sid) else { return };
        s.running = false;
        s.idle_compacting = false;
        if s.agent == AgentKind::Claude && r.as_ref().is_ok_and(|v| v["stopReason"] == "cancelled") {
            s.queued.retain(|m| !m.steering);
        }
        if !was_idle_compact {
            s.last_activity = std::time::SystemTime::now();
        }
        s.failed = !was_idle_compact && r.is_err();
        let secs = s.turn_started.take().map_or(0, |t| t.elapsed().as_secs());
        if was_idle_compact {
            // Drop any dangling in-progress idle compaction spinner if compact_boundary never came.
            s.t.items.retain(|it| !matches!(it, Item::Compact { done: false, idle: true, .. }));
            if let Err(e) = &r {
                tracing::warn!(sid, error = %e, "idle compaction failed");
            }
            self.save(sid);
            cx.notify();
            return;
        }
        let resp = match r {
            Ok(v) => v,
            Err(e) => {
                let msg = e.to_string();
                let (agent, profile_id) = (s.agent, s.profile_id.clone());
                tracing::error!(sid, error = %msg, "prompt failed");
                s.t.items.push(Item::Error { text: msg.clone() });
                if moe_core::migrate::is_rate_limit_error(&msg) {
                    self.suggest_quota_migration_from(agent, profile_id.as_deref(), cx);
                }
                cx.notify();
                return;
            }
        };
        let stop = s.t.end_turn(&resp, secs);
        let cwd = s.cwd.clone();
        let drift_cwd = cwd.clone();
        self.save(sid);
        self.refresh_git(cwd, cx);
        if self.feat_vibe_drift {
            self.run_drift_audit(sid, drift_cwd, cx);
        }
        let Some(s) = self.session_mut(sid) else { return };
        if s.level == Level::Off {
            let ev = wit::Event::TurnEnd(wit::TurnEnd { session: wit_session(s), decision: wit::Decision::Off, detail: None });
            self.plugins.emit(ev);
            cx.notify();
            return;
        }
        let decision = orchestrator::decide(&s.t, &stop, s.level, s.rounds);
        // A message the user queued takes the next turn instead of an automatic continue.
        let auto = matches!(decision, Decision::Continue(_)) && s.level.max_rounds() > s.rounds && s.queued.is_empty();
        let prompt = match &decision {
            Decision::Continue(n) if auto => Some(n.prompt()),
            _ => None,
        };
        let (kind, detail) = wit_decision(&decision);
        let ev = wit::Event::TurnEnd(wit::TurnEnd { session: wit_session(s), decision: kind, detail });
        self.plugins.emit(ev);
        let Some(s) = self.session_mut(sid) else { return };
        // "Done" adds nothing the agent's own last message doesn't already say.
        if decision != Decision::Done {
            s.t.items.push(Item::Orchestrator { decision, sent: prompt.is_some() });
        }
        if let Some(p) = prompt {
            s.rounds += 1;
            self.send_blocks(sid, vec![json!({"type": "text", "text": p})], cx);
        }
        cx.notify();
    }

    fn run_drift_audit(&self, sid: u64, cwd: std::path::PathBuf, cx: &mut Context<Self>) {
        let toast_title = self.i18n.t("drift-toast");
        cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move {
                    let diff_out = std::process::Command::new("git")
                        .arg("-C")
                        .arg(&cwd)
                        .args(["diff", "HEAD"])
                        .output()
                        .ok()
                        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                        .unwrap_or_default();
                    let status_out = std::process::Command::new("git")
                        .arg("-C")
                        .arg(&cwd)
                        .args(["status", "--porcelain"])
                        .output()
                        .ok()
                        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                        .unwrap_or_default();
                    let changed: Vec<String> = status_out
                        .lines()
                        .filter(|l| l.len() > 3)
                        .map(|l| l[3..].trim().trim_matches('"').to_string())
                        .collect();
                    if diff_out.trim().is_empty() && changed.len() <= 15 {
                        return moe_core::drift::DriftReport::default();
                    }
                    moe_core::drift::audit_turn_diff(&cwd, &diff_out, &changed, 15)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.feat_vibe_drift {
                    return;
                }
                if report.is_empty() {
                    if this.drift_reports.remove(&sid).is_some() {
                        cx.notify();
                    }
                } else {
                    if report.has_critical {
                        this.notify(
                            "vibe-drift",
                            moe_plugins::wit_ui::Notification {
                                title: toast_title,
                                body: report.findings.first().map(|f| format!("{}: {}", f.file, f.detail)),
                                color: moe_plugins::wit_ui::Color::Amber,
                                progress: moe_plugins::wit_ui::Progress::None,
                                sticky: false,
                                buttons: vec![],
                            },
                        );
                    }
                    this.drift_reports.insert(sid, report);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

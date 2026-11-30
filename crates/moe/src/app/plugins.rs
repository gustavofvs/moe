use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{ClipboardItem, Context};
use moe_core::orchestrator::{Decision, StopWhy};
use moe_plugins::wit;
use moe_core::Next;
use moe_i18n::I18n;

use crate::session::Session;
use super::*;

/// Bundled plugins: in the .app's Resources, or the repo's assets when running from cargo.
pub fn builtin_plugins_dir() -> PathBuf {
    let bundled = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("../Resources/plugins")));
    bundled.filter(|d| d.is_dir()).unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/plugins")))
}

pub fn wit_session(s: &Session) -> wit::Session {
    let u = &s.t.usage;
    wit::Session {
        id: s.id,
        title: s.display_title().to_string(),
        project: s.folder(),
        cwd: s.cwd.display().to_string(),
        agent: s.agent.code().to_string(),
        branch: s.branch(),
        acp_id: s.acp_id.clone(),
        usage: wit::Usage {
            cost_usd: u.cost.as_ref().filter(|(_, c)| c == "USD").map(|(a, _)| *a),
            tokens: u.tokens,
            turns: u.turns,
            agent_secs: u.agent_secs,
            context: if u.ctx_size > 0 { u.ctx_used as f32 / u.ctx_size as f32 } else { 0. },
        },
        last_message: s.t.last_agent_text().map(str::to_string),
    }
}

pub(super) fn wit_decision(d: &Decision) -> (wit::Decision, Option<String>) {
    match d {
        Decision::Done => (wit::Decision::Done, None),
        Decision::Continue(Next::FixNow { what }) => (wit::Decision::FixNow, Some(what.clone())),
        Decision::Continue(Next::Verify) => (wit::Decision::Verify, None),
        Decision::Continue(Next::NextStep { step, .. }) => (wit::Decision::NextStep, Some(step.clone())),
        Decision::Continue(Next::Resume) => (wit::Decision::Resume, None),
        Decision::Stop { reason: StopWhy::Loop { what, .. } } => (wit::Decision::Loop, Some(what.clone())),
        Decision::Stop { reason: StopWhy::RoundLimit } => (wit::Decision::RoundLimit, None),
        Decision::Stop { reason: StopWhy::Cancelled } => (wit::Decision::Cancelled, None),
        Decision::Stop { reason: StopWhy::Refused } => (wit::Decision::Refused, None),
    }
}

/// Labels for an orchestrator decision.
pub fn decision_text(i: &I18n, d: &Decision) -> String {
    let v = |s: &String| -> moe_i18n::Value<'static> { s.clone().into() };
    match d {
        Decision::Done => i.t("orch-done"),
        Decision::Continue(Next::FixNow { what }) => i.ta("orch-fix", &[("what", v(what))]),
        Decision::Continue(Next::Verify) => i.t("orch-verify"),
        Decision::Continue(Next::NextStep { step, done, total }) => i.ta("orch-next", &[("step", v(step)), ("done", (*done).into()), ("total", (*total).into())]),
        Decision::Continue(Next::Resume) => i.t("orch-resume"),
        Decision::Stop { reason: StopWhy::Loop { what, times } } => i.ta("orch-loop", &[("what", v(what)), ("n", (*times).into())]),
        Decision::Stop { reason: StopWhy::RoundLimit } => i.t("orch-limit"),
        Decision::Stop { reason: StopWhy::Cancelled } => i.t("orch-cancelled"),
        Decision::Stop { reason: StopWhy::Refused } => i.t("orch-refused"),
    }
}

impl Moe {
    /// Runs what plugins asked for and repaints when their UI changed.
    pub(super) fn pump_plugins(&mut self, cx: &mut Context<Self>) {
        if self.pump_toasts() {
            cx.notify();
        }
        for c in self.plugins.take_commands() {
            tracing::info!(?c, "plugin command");
            match c {
                moe_plugins::Command::Send { session, text } => {
                    if self.sessions.iter().any(|s| s.id == session && !s.running) {
                        self.send_user(session, text, vec![], cx);
                    } else {
                        tracing::warn!(session, "plugin send dropped: no such idle session");
                    }
                }
                moe_plugins::Command::Copy(t) => cx.write_to_clipboard(ClipboardItem::new_string(t)),
                moe_plugins::Command::Open(p) => {
                    if let Err(e) = crate::platform::open_path(std::ffi::OsStr::new(&p)) {
                        tracing::warn!(path = %p, error = %e, "open failed");
                    }
                }
                moe_plugins::Command::OpenView { plugin, id } => {
                    if let Some(sid) = self.current {
                        self.show_plugin_view(sid, plugin, id, cx);
                    }
                }
            }
        }
        if self.booting && self.plugins.ready() && self.boot_started.elapsed() > Duration::from_millis(900) {
            tracing::info!(ms = self.boot_started.elapsed().as_millis() as u64, "startup screen done");
            self.booting = false;
            cx.notify();
        }
        let v = self.plugins.shared.lock().unwrap().version;
        if v != self.plugin_version {
            self.plugin_version = v;
            self.refresh_cards_cache();
            cx.notify();
        }
        // Poll Claude plan usage limits on startup and every 3 minutes in the background.
        if self.limits_fetched.is_none_or(|t| t.elapsed() >= Duration::from_secs(180)) {
            self.refresh_claude_limits(cx);
        }
    }

    pub fn refresh_claude_limits(&mut self, cx: &mut Context<Self>) {
        if self.limits_in_flight {
            return;
        }
        self.limits_in_flight = true;
        self.limits_fetched = Some(Instant::now());
        let profiles = self.agent_profiles.clone();
        cx.spawn(async move |this, cx| {
            let (fetched_claude, fetched_codex, extra_limits, idle_on) = cx
                .background_executor()
                .spawn(async move {
                    let mut extra: Vec<((AgentKind, Option<String>), crate::limits::PlanLimits)> = vec![];
                    for prof in &profiles {
                        let Some(kind) = prof.agent_kind() else { continue };
                        let lim = match kind {
                            AgentKind::Claude => crate::limits::fetch_claude_limits_in(Some(&prof.config_dir)),
                            AgentKind::Codex => crate::limits::fetch_codex_limits_in(Some(&prof.config_dir)),
                            AgentKind::Agy => None,
                        };
                        if let Some(lim) = lim {
                            extra.push(((kind, Some(prof.id.clone())), lim));
                        }
                    }
                    (
                        crate::limits::fetch_claude_limits(),
                        crate::limits::fetch_codex_limits(),
                        extra,
                        crate::session::idle_compaction_enabled(),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.limits_in_flight = false;
                let mut changed = this.idle_compaction_enabled != idle_on;
                this.idle_compaction_enabled = idle_on;
                let mut hit_profiles: Vec<(AgentKind, Option<String>)> = vec![];
                if let Some(lim) = fetched_codex {
                    this.profile_limits.insert((AgentKind::Codex, None), lim.clone());
                    this.codex_limits = Some(lim);
                    changed = true;
                }
                if let Some(lim) = fetched_claude {
                    let hit_5h = lim.five_hour.as_ref().is_some_and(|w| w.utilization >= 0.99 || w.status.as_deref() == Some("rejected"));
                    this.profile_limits.insert((AgentKind::Claude, None), lim.clone());
                    this.claude_limits = Some(lim);
                    if hit_5h {
                        hit_profiles.push((AgentKind::Claude, None));
                    }
                    changed = true;
                }
                for ((kind, pid), lim) in extra_limits {
                    let hit_5h = lim.five_hour.as_ref().is_some_and(|w| w.utilization >= 0.99 || w.status.as_deref() == Some("rejected"));
                    this.profile_limits.insert((kind, pid.clone()), lim);
                    if hit_5h {
                        hit_profiles.push((kind, pid));
                    }
                    changed = true;
                }
                for (kind, pid) in hit_profiles {
                    this.suggest_quota_migration_from(kind, pid.as_deref(), cx);
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn refresh_cards_cache(&mut self) {
        self.cards_by_id = Arc::new(load_cards_map());
        // Built here, not per row per frame: the move log is a DB read.
        let flags = self.cards_by_id.values().map(|c| {
            let back = c.lane == "building"
                && crate::store::with("card events", |db| db.events(c.id)).is_some_and(|ev| crate::view::sent_back(&ev, c.note.as_deref()));
            let reviewing = self.sessions.iter().any(|r| r.role == "reviewer" && r.card_id == Some(c.id) && !r.archived);
            (c.id, (back, reviewing))
        });
        self.card_flags = Arc::new(flags.collect());
    }

    /// Opens the worker session for card `#id`, or its project board if no worker session exists.
    pub fn open_card_ref(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(card) = self.cards_by_id.get(&id).cloned() else { return };
        if let Some(wid) = card
            .session_key
            .as_ref()
            .and_then(|k| self.sessions.iter().find(|s| &s.key == k && !s.archived))
            .or_else(|| self.sessions.iter().find(|s| s.card_id == Some(id) && !s.archived))
            .map(|s| s.id)
        {
            self.board = None;
            self.select(wid, cx);
            return;
        }
        let proj = PathBuf::from(&card.project);
        if proj.is_dir() {
            self.open_board(proj, cx);
        }
    }

    /// A click on something a plugin drew.
    /// A press on the agent's own plugin band (Claude Code mods), sent back to its engine.
    pub fn agent_ui_press(&self, plugin: &str, handle: u64) {
        let Some(s) = self.cur() else { return };
        if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
            tracing::info!(plugin, handle, "agent band press");
            c.notify("_moe/ui_press", serde_json::json!({"sessionId": a, "plugin": plugin, "handle": handle}));
        }
    }

    pub fn plugin_action(&self, plugin: &str, action: String) {
        self.plugins.action(plugin, action, self.cur().map(wit_session));
    }

    /// Turns a plugin on/off and restarts the plugin host so it takes effect.
    pub fn set_plugin_enabled(&mut self, name: &str, on: bool, cx: &mut Context<Self>) {
        tracing::info!(plugin = name, on, "plugin toggled");
        self.plugin_overrides.insert(name.to_string(), on);
        // Turning a plugin on is the approval of the permissions its card lists.
        if on && let Some(m) = self.plugins.plugins().into_iter().find(|m| m.name == name) {
            self.plugin_approved.insert(name.to_string(), m.permissions);
        }
        self.save_settings();
        self.plugins = moe_plugins::Host::start(&builtin_plugins_dir(), &moe_plugins::plugins_dir(), &self.plugin_overrides, &self.plugin_approved, self.i18n.lang.code());
        self.toasts.retain_app();
        self.plugin_version = u64::MAX;
        cx.notify();
    }
}

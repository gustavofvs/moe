use std::path::PathBuf;
use std::time::Duration;

use futures::channel::mpsc;
use gpui::Context;
use moe_acp::AgentKind;
use moe_core::Item;
use serde_json::{Value, json};

use crate::session::{PendingMessage, Session};
use super::*;

/// (added, removed, files) of uncommitted work, untracked files counted as added lines.
/// Ends a session's agent for good (it would otherwise outlive Moe under its holder).
/// `stop_session`'s rule: a session may stop itself or one it started; a worker only itself.
fn may_stop(caller: u64, role: &str, target: u64, target_parent: Option<u64>) -> Result<(), String> {
    if caller == target || (role != "worker" && target_parent == Some(caller)) {
        Ok(())
    } else {
        Err(format!("session {caller} may only stop itself{}", if role == "worker" { "" } else { " or sessions it started" }))
    }
}

/// How `send_message` delivers to a session.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Delivery {
    /// Idle: a turn of its own.
    Send,
    /// Joins the running turn.
    Steer,
    /// Waits in `Session::queued` for the turn's end.
    Queue,
    /// Stops the running turn and goes first in the queue.
    Interrupt,
}

/// `send_message`'s choice by the target's state and the caller's `priority` (Claude Code's
/// `now`/`next`/`later`); `steers` is whether the agent can join a running turn.
fn delivery(running: bool, priority: &str, steers: bool) -> Result<Delivery, String> {
    Ok(match priority {
        "now" | "next" | "later" if !running => Delivery::Send,
        "now" => Delivery::Interrupt,
        "next" if steers => Delivery::Steer,
        "next" | "later" => Delivery::Queue,
        p => return Err(format!("priority must be now, next or later, not {p:?}")),
    })
}

impl Moe {
    // ---- sessions MCP -------------------------------------------------------

    pub(super) fn start_mcp_listener(&self, cx: &mut Context<Self>) {
        let (tx, mut rx) = mpsc::unbounded::<McpCall>();
        let path = moe_mcp::socket_path();
        if let Err(e) = moe_mcp::listen(&path, move |req, reply| {
            let _ = tx.unbounded_send(McpCall { req, reply });
        }) {
            tracing::error!(error = %e, path = %path.display(), "sessions MCP socket not available");
            return;
        }
        cx.spawn(async move |this, cx| {
            while let Some(call) = rx.next().await {
                // read_terminal can wait for new output: it waits on its own, so other calls go on.
                let wait = if call.req.tool == "read_terminal" { call.req.args["wait_for_output_ms"].as_u64().unwrap_or(0).min(30_000) } else { 0 };
                if wait > 0 {
                    cx.spawn({
                        let this = this.clone();
                        async move |cx| {
                            let tab = call.req.args["tab_id"].as_str().map(str::to_string);
                            let probe = |cx: &mut gpui::AsyncApp| this.update(cx, |this, _| this.term_probe(this.caller(&call.req), tab.as_deref())).ok().flatten();
                            let before = probe(cx);
                            let until = std::time::Instant::now() + Duration::from_millis(wait);
                            let mut waited = true;
                            while std::time::Instant::now() < until {
                                cx.background_executor().timer(Duration::from_millis(100)).await;
                                if probe(cx) != before {
                                    waited = false;
                                    break;
                                }
                            }
                            let r = this.update(cx, |this, cx| this.handle_mcp(&call.req, cx)).unwrap_or_else(|_| Err("moe is closing".into()));
                            let r = r.map(|t| if waited { format!("[waited {wait}ms: no new output]\n\n{t}") } else { t });
                            let _ = call.reply.send(r);
                        }
                    })
                    .detach();
                    continue;
                }
                let r = this.update(cx, |this, cx| this.handle_mcp(&call.req, cx));
                let _ = call.reply.send(r.unwrap_or_else(|_| Err("moe is closing".into())));
            }
        })
        .detach();
    }

    /// A session for the sessions MCP. `session_id` is its key: numeric ids are renumbered on
    /// every Moe launch, so an id held across a restart would name another session.
    fn session_json(&self, s: &Session) -> Value {
        let plan: Vec<Value> = s.t.plan().unwrap_or_default().iter().map(|p| json!({"content": p.content, "status": format!("{:?}", p.status).to_lowercase()})).collect();
        json!({
            "session_id": s.key, "title": s.display_title(), "agent": s.agent.code(), "cwd": s.cwd, "status": s.status(),
            "parent": s.parent.and_then(|p| self.sessions.iter().find(|x| x.id == p)).map(|p| p.key.clone()), "plan": plan, "last_message": s.t.last_agent_text(),
            "turns": s.t.usage.turns, "tokens": s.t.usage.tokens,
        })
    }

    /// The session that made an MCP call (by key, or the numeric id older agents send).
    pub fn caller(&self, req: &moe_mcp::Request) -> Option<u64> {
        let v = req.from.as_deref()?;
        self.sessions.iter().find(|s| s.key == v).map(|s| s.id).or_else(|| v.parse().ok())
    }

    fn handle_mcp(&mut self, req: &moe_mcp::Request, cx: &mut Context<Self>) -> Result<String, String> {
        tracing::info!(tool = %req.tool, from = ?req.from, "sessions MCP call");
        let a = &req.args;
        // A session is named by its key (stable) or, from older agents, its numeric id.
        let resolve = |v: &str| self.sessions.iter().find(|s| s.key == v).map(|s| s.id).or_else(|| v.parse().ok());
        // Targets by key only: a numeric id from before a restart would silently name another session.
        let target = |key: &str| -> Result<u64, String> {
            let v = a[key].as_str().ok_or_else(|| format!("{key} is required"))?;
            self.sessions.iter().find(|s| s.key == v).map(|s| s.id).ok_or_else(|| format!("no session {v}: use a session_id from list_sessions (numeric ids change when Moe restarts)"))
        };
        let from = req.from.as_deref().and_then(resolve);
        {
            // The one role guard of this entry point; board_tool keeps only the own-card/epoch check.
            let role = from.and_then(|f| self.sessions.iter().find(|s| s.id == f)).map_or("", |s| s.role.as_str());
            let card = a["card"].as_i64().or_else(|| a["card"].as_str().and_then(|s| s.trim_start_matches('#').parse().ok()));
            let from_lane = card.filter(|_| req.tool == "board_move").and_then(|c| crate::store::with("card", |db| db.card(c))).map(|c| c.lane);
            crate::orchestra::tool_allowed(role, &req.tool, from_lane.as_deref(), a["lane"].as_str())?;
        }
        match req.tool.as_str() {
            "list_sessions" => Ok(serde_json::to_string_pretty(&self.sessions.iter().map(|s| self.session_json(s)).collect::<Vec<_>>()).unwrap_or_default()),
            "get_session" => {
                let id = target("session_id")?;
                let s = self.sessions.iter().find(|s| s.id == id).ok_or("no such session")?;
                Ok(serde_json::to_string_pretty(&self.session_json(s)).unwrap_or_default())
            }
            "watch_pr" => self.watch_pr(from.ok_or("this tool only works from inside a Moe session")?, a),
            "send_message" => {
                let id = target("session_id")?;
                let msg = a["message"].as_str().ok_or("message is required")?;
                let priority = a["priority"].as_str().unwrap_or("next");
                let s = self.sessions.iter().find(|s| s.id == id).ok_or("no such session")?;
                // agy speaks plain ACP: no _moe/steer, so "next" waits for the turn's end.
                let how = delivery(s.running, priority, s.agent != AgentKind::Agy)?;
                let sender = from.and_then(|f| self.sessions.iter().find(|s| s.id == f)).map_or_else(|| "another session".to_string(), |f| format!("session {} ({})", f.id, f.display_title()));
                let text = format!("[moe] Message from {sender}:\n{msg}");
                tracing::info!(sid = id, priority, ?how, "send_message");
                match how {
                    Delivery::Send => self.send_system(id, text, "note", cx),
                    Delivery::Steer => {
                        let message = PendingMessage::new(text, vec![], Some("note"));
                        let mid = message.id;
                        self.session_mut(id).ok_or("no such session")?.queued.push(message);
                        self.steer(id, mid, false, cx);
                        cx.notify();
                    }
                    Delivery::Queue | Delivery::Interrupt => {
                        let s = self.session_mut(id).ok_or("no such session")?;
                        let message = PendingMessage::new(text, vec![], Some("note"));
                        if how == Delivery::Queue {
                            s.queued.push(message);
                        } else {
                            // Ahead of the queue: turn_done's send_queued runs it once the cancel lands.
                            s.queued.insert(0, message);
                            if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
                                c.cancel(a);
                            }
                        }
                        cx.notify();
                    }
                }
                Ok(match how {
                    Delivery::Send => format!("sent: session {id} starts a turn with it"),
                    Delivery::Steer => format!("steered: session {id} reads it in its current turn"),
                    Delivery::Queue => format!("queued: session {id} reads it when its turn ends"),
                    Delivery::Interrupt => format!("interrupted: session {id}'s turn was stopped; it reads this next"),
                })
            }
            "spawn_task" | "start_session" => {
                let prompt = a["prompt"].as_str().ok_or("prompt is required")?.to_string();
                let parent = from.and_then(|f| self.sessions.iter().find(|s| s.id == f));
                let agent = a["agent"].as_str().and_then(AgentKind::from_code).or(parent.map(|p| p.agent)).unwrap_or(self.agent);
                let cwd = a["cwd"].as_str().map(PathBuf::from).filter(|p| p.is_dir()).or(parent.map(|p| p.cwd.clone())).unwrap_or_else(|| self.cwd.clone());
                let id = self.create_session(agent, cwd, from, cx);
                if let Some(s) = self.session_mut(id) {
                    s.title = a["title"].as_str().map_or_else(|| prompt.chars().take(70).collect(), str::to_string);
                }
                self.send_user(id, prompt, vec![], cx);
                let key = self.sessions.iter().find(|s| s.id == id).map(|s| s.key.clone()).unwrap_or_default();
                Ok(json!({"session_id": key, "status": "started"}).to_string())
            }
            "stop_session" => {
                let id = target("session_id")?;
                let end = a["end"].as_bool().unwrap_or(false);
                let reason = a["reason"].as_str().unwrap_or("stopped by its orchestrator");
                let s = self.sessions.iter().find(|s| s.id == id).ok_or("no such session")?;
                if let Some(f) = from.and_then(|f| self.sessions.iter().find(|s| s.id == f)) {
                    may_stop(f.id, &f.role, id, s.parent)?;
                }
                let (running, card) = (s.running, s.card_id.filter(|_| s.role == "worker"));
                tracing::info!(sid = id, end, reason, from = ?from, "stop_session");
                if running {
                    self.cancel_turn(id, cx);
                }
                if !end {
                    return Ok(if running { format!("cancelled: session {id}'s turn stops (closed locally in 5 s if the agent doesn't answer)") } else { format!("session {id} was not running") });
                }
                if let Some(s) = self.session_mut(id) {
                    stop_agent(s);
                    s.client = None;
                    s.acp_id = None;
                    s.running = false;
                    s.turn_started = None;
                    s.archived = true;
                }
                self.save(id);
                if let Some(c) = card.and_then(|c| crate::store::with("card", |db| db.card(c))).filter(|c| !matches!(c.lane.as_str(), "ready" | "done")) {
                    crate::store::with("release", |db| db.release(c.id));
                    let _ = self.move_card(c.id, "inbox", None, Some(&format!("worker ended: {reason}")), cx);
                }
                cx.notify();
                Ok(format!("ended: session {id} stopped and archived{}", card.map_or(String::new(), |c| format!("; card #{c} back to the inbox"))))
            }
            "dismiss_task" => {
                let id = target("session_id")?;
                let s = self.sessions.iter().find(|s| s.id == id).ok_or("no such session")?;
                if let Some(f) = from.and_then(|f| self.sessions.iter().find(|s| s.id == f)) {
                    may_stop(f.id, &f.role, id, s.parent)?;
                }
                if let (Some(c), Some(acp)) = (&s.client, &s.acp_id) {
                    c.cancel(acp);
                }
                stop_agent(s);
                crate::store::delete(&s.key);
                self.sessions.retain(|s| s.id != id);
                if self.current == Some(id) {
                    self.current = None;
                }
                cx.notify();
                Ok(format!("session {id} dismissed"))
            }
            "artifact" => {
                let sid = from.ok_or("artifacts are published from inside a Moe session")?;
                let content = a["content"].as_str().ok_or("content is required")?.to_string();
                let kind = a["kind"].as_str().unwrap_or("");
                if !kind.is_empty() && !moe_core::artifact::KINDS.contains(&kind) {
                    return Err(format!("kind must be one of {:?}", moe_core::artifact::KINDS));
                }
                let s = self.session_mut(sid).ok_or("calling session is gone")?;
                let art = s.t.publish(a["id"].as_str(), kind, a["title"].as_str().unwrap_or(""), content);
                tracing::info!(sid, id = %art.id, version = art.version, kind = %art.kind, "artifact published");
                self.save(sid);
                cx.notify();
                Ok(format!("Artifact {} v{} ({}) is shown in Moe as a card; update it with id \"{}\".", art.title, art.version, art.kind, art.id))
            }
            "update_plan" | "mark_chapter" | "wrap_up" => {
                let sid = from.ok_or("this tool only works from inside a Moe session")?;
                let s = self.session_mut(sid).ok_or("calling session is gone")?;
                match req.tool.as_str() {
                    "update_plan" => {
                        let entries: Vec<Value> = a["items"].as_array().or(a["entries"].as_array()).cloned().unwrap_or_default();
                        let entries: Vec<Value> = entries.iter().map(|e| json!({"content": e["content"].as_str().or(e["title"].as_str()).unwrap_or_default(), "status": e["status"].as_str().unwrap_or("pending")})).collect();
                        s.t.apply(&json!({"update": {"sessionUpdate": "plan", "entries": entries}}));
                    }
                    "mark_chapter" => s.t.items.push(Item::Chapter { title: a["title"].as_str().unwrap_or_default().to_string() }),
                    _ => s.t.items.push(Item::Chapter { title: format!("✓ {}", a["recap"].as_str().or(a["summary"].as_str()).unwrap_or_default()) }),
                }
                cx.notify();
                Ok("ok".into())
            }
            "restart_app" => {
                tracing::info!(?from, "restart requested by an agent");
                self.save_all();
                cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    cx.update(crate::restart);
                })
                .detach();
                Ok("Moe restarts in a moment; you keep running and it reattaches.".into())
            }
            "board_list" | "board_add" | "board_move" | "board_decide" | "spawn_worker" | "integrate" | "set_base_branch" | "adr" => self.board_tool(&req.tool, a, from, cx),
            "run_in_terminal" | "read_terminal" | "open_terminal_tab" | "list_terminal_tabs" | "stop_terminal_tab" => self.terminal_tool(&req.tool, a, from, cx),
            other => Err(format!("unknown tool {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_session_only_reaches_yourself_or_sessions_you_started() {
        assert!(may_stop(1, "coordinator", 1, None).is_ok(), "itself");
        assert!(may_stop(1, "coordinator", 5, Some(1)).is_ok(), "its worker");
        assert!(may_stop(1, "coordinator", 5, Some(2)).is_err(), "another project's worker");
        assert!(may_stop(5, "worker", 5, Some(1)).is_ok(), "a worker itself");
        assert!(may_stop(5, "worker", 6, Some(5)).is_err(), "a worker never stops others");
    }

    #[test]
    fn send_message_steers_queues_or_starts_a_turn() {
        use Delivery::*;
        for p in ["now", "next", "later"] {
            assert_eq!(delivery(false, p, true), Ok(Send), "idle, {p}");
            assert_eq!(delivery(false, p, false), Ok(Send), "idle agy, {p}");
        }
        assert_eq!(delivery(true, "next", true), Ok(Steer));
        assert_eq!(delivery(true, "next", false), Ok(Queue));
        assert_eq!(delivery(true, "later", true), Ok(Queue));
        assert_eq!(delivery(true, "now", true), Ok(Interrupt));
        assert_eq!(delivery(true, "now", false), Ok(Interrupt));
        assert!(delivery(true, "soon", true).is_err());
        assert!(delivery(false, "soon", true).is_err());
    }
}

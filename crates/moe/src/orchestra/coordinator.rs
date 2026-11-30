use std::path::{Path, PathBuf};

use gpui::Context;
use moe_acp::AgentKind;
use moe_core::Item;

use crate::app::Moe;
use crate::store;
use super::{is_worker_worktree, cards_json, effective_pick, project_pick, coordinator_prompt, LEASE, short};

impl Moe {
    /// Switches the orchestrator on for a project (or opens its coordinator).
    pub fn start_orchestrator(&mut self, project: PathBuf, cx: &mut Context<Self>) -> Option<u64> {
        if is_worker_worktree(&project) {
            tracing::warn!(project = %project.display(), "no orchestrator for a worker's worktree");
            return None;
        }
        if let Some(id) = self.coordinator(&project) {
            self.select(id, cx);
            return Some(id);
        }
        let id = self.spawn_coordinator(project, None, cx);
        self.select(id, cx);
        Some(id)
    }

    /// Creates the project's coordinator without leaving the current view.
    fn spawn_coordinator(&mut self, project: PathBuf, request: Option<&str>, cx: &mut Context<Self>) -> u64 {
        let (current, board) = (self.current, self.board.clone());
        let board_now = cards_json(&Self::board_cards(&project), &self.sessions);
        // The project's (or global) main agent and model, if the user picked them.
        let agent = effective_pick(&project, "orch_agent").and_then(|c| AgentKind::from_code(&c)).unwrap_or(self.agent);
        let model = if project_pick(&project, "orch_agent").is_some() {
            project_pick(&project, "orch_model")
        } else {
            effective_pick(&project, "orch_model")
        };
        let id = self.create_session(agent, project.clone(), None, cx);
        let title = self.i18n.t("orchestrator");
        if let Some(s) = self.session_mut(id) {
            s.role = "coordinator".into();
            s.title = title;
            s.level = moe_core::Level::Off;
            if model.is_some() {
                s.model = model;
            }
        }
        self.save(id);
        tracing::info!(id, project = %project.display(), "orchestrator started");
        let instructions = coordinator_prompt(&project, &board_now);
        match request {
            // One message: the instructions ride ahead of the user's request (two prompts in
            // a row would start two turns); the transcript shows both, the request as a bubble.
            Some(r) => {
                if let Some(s) = self.session_mut(id) {
                    s.t.items.push(Item::User { text: instructions.clone(), images: vec![], at: moe_db::now() as u64, system: Some("orchestrator".into()) });
                    s.preamble = Some(instructions);
                }
                self.send_user(id, r.to_string(), vec![], cx);
            }
            // Opened from the sidebar: nothing is sent until the user writes; their first
            // message carries the instructions (no turn spent on a greeting).
            None => {
                if let Some(s) = self.session_mut(id) {
                    s.t.items.push(Item::User { text: instructions.clone(), images: vec![], at: moe_db::now() as u64, system: Some("orchestrator".into()) });
                    s.preamble = Some(instructions);
                }
            }
        }
        // create_session selects the new session; stay where the user was.
        self.current = current;
        self.board = board;
        cx.notify();
        id
    }

    /// Switches the orchestrator off: its session is stopped and archived; workers already
    /// running keep their cards until they finish.
    pub fn stop_orchestrator(&mut self, project: &Path, cx: &mut Context<Self>) {
        let Some(cid) = self.coordinator(project) else { return };
        if let Some(s) = self.session_mut(cid) {
            crate::app::stop_agent(s);
            s.client = None;
            s.acp_id = None;
            s.running = false;
            s.archived = true;
        }
        self.coord_queue.remove(&cid);
        self.save(cid);
        tracing::info!(project = %project.display(), cid, "orchestrator stopped");
        self.board_changed(cx);
    }

    /// Tells the project's coordinator something; queued while it works, urgent first.
    pub fn notify_coordinator(&mut self, project: &Path, text: String, urgent: bool, cx: &mut Context<Self>) {
        let Some(cid) = self.coordinator(project) else { return };
        let q = self.coord_queue.entry(cid).or_default();
        if urgent {
            q.insert(0, format!("URGENT: {text}"));
        } else {
            q.push(text);
        }
        self.flush_coordinator(cid, cx);
    }

    /// Sends queued [moe] notes once the coordinator is idle.
    pub fn flush_coordinator(&mut self, cid: u64, cx: &mut Context<Self>) {
        let idle = self.sessions.iter().any(|s| s.id == cid && !s.running && !s.connecting);
        if !idle {
            return;
        }
        let notes = self.coord_queue.remove(&cid).unwrap_or_default();
        if notes.is_empty() {
            return;
        }
        tracing::info!(cid, n = notes.len(), "coordinator notified");
        let text = notes.into_iter().map(|n| format!("[moe] {n}")).collect::<Vec<_>>().join("\n");
        self.send_system(cid, text, "note", cx);
    }

    /// After any card change: refresh cache, repaint and let plugins (Backboard) sync.
    pub fn board_changed(&mut self, cx: &mut Context<Self>) {
        self.board_version += 1;
        self.refresh_cards_cache();
        cx.notify();
    }

    /// Turn-end bookkeeping for workers and coordinators.
    pub fn orchestra_turn_end(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter().find(|s| s.id == sid) else { return };
        match s.role.as_str() {
            "coordinator" => self.flush_coordinator(sid, cx),
            // A reviewer is done once its card left validating: stop and archive it.
            "reviewer" => {
                let card_lane = s.card_id.and_then(|c| store::with("card", |db| db.card(c))).map(|c| c.lane);
                let stop = super::leases::should_stop_finished_agent("reviewer", card_lane.as_deref(), s.running, s.connecting, s.t.tasks_running(), s.t.awake.is_some(), !s.queued.is_empty());
                if stop && let Some(s) = self.session_mut(sid) {
                    crate::app::stop_agent(s);
                    s.client = None;
                    s.acp_id = None;
                    s.archived = true;
                    self.save(sid);
                }
            }
            "worker" => {
                let (key, tokens, last) = (s.key.clone(), s.t.usage.tokens, s.t.last_agent_text().unwrap_or_default());
                let Some(c) = s.card_id.and_then(|c| store::with("card", |db| db.card(c))) else { return };
                if c.session_key.as_deref() == Some(key.as_str()) {
                    store::with("heartbeat", |db| db.heartbeat(c.id, c.lease_epoch, LEASE));
                    store::with("spent", |db| db.add_spent(c.id, tokens as i64 - c.spent_tokens));
                }
                self.notify_coordinator(&PathBuf::from(&c.project), format!("worker of card #{} \"{}\" ended a turn (card in {}): {}", c.id, c.title, c.lane, short(last, 500)), false, cx);
                self.stop_finished_agents(Some(c.id), cx);
                self.board_changed(cx);
            }
            "arena" => self.arena_turn_end(sid, cx),
            _ => {}
        }
    }
}

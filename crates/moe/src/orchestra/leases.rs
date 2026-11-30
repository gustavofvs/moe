use std::path::PathBuf;

use gpui::Context;

use crate::app::Moe;
use crate::store;
use super::{AGENT_TTL, LEASE};

/// Whether an active session keeps its card's lease alive: the worker that holds it, or the
/// reviewer while the card is in validating (gates and review can outlast the lease).
fn keeps_lease(role: &str, lane: &str, holder: Option<&str>, key: &str) -> bool {
    match role {
        "worker" => holder == Some(key),
        "reviewer" => lane == "validating",
        _ => false,
    }
}

/// Whether a worker or reviewer's agent process (holder + moe acp + claude/codex + MCPs)
/// should be shut down now to save memory/CPU while keeping the session resumable.
pub(crate) fn should_stop_finished_agent(
    role: &str,
    card_lane: Option<&str>,
    running: bool,
    connecting: bool,
    tasks_running: bool,
    awake: bool,
    has_queued: bool,
) -> bool {
    if running || connecting || tasks_running || awake || has_queued {
        return false;
    }
    match role {
        "worker" => card_lane != Some("building"),
        "reviewer" => card_lane != Some("validating"),
        _ => false,
    }
}

impl Moe {
    /// Every minute: renew leases of workers that are active, expire silent ones, and stop
    /// agents idle past `AGENT_TTL` (the next message reconnects and resumes them).
    pub fn leases_tick(&mut self, cx: &mut Context<Self>) {
        let now = std::time::SystemTime::now();
        let idle_on = self.idle_compaction_enabled;
        let limits = self.claude_limits.clone();
        // Idle compaction: fire before the 1h prompt cache expires (at 90% = 54m), and keep
        // sessions armed for idle compaction alive past AGENT_TTL until they compact.
        let mut to_compact: Vec<u64> = vec![];
        let mut any_scheduled = false;
        for s in &self.sessions {
            match s.idle_compact_state(idle_on, limits.as_ref(), now) {
                crate::session::IdleCompactState::Scheduled(at) if now >= at => to_compact.push(s.id),
                crate::session::IdleCompactState::Scheduled(_) => any_scheduled = true,
                _ => {}
            }
        }
        for sid in to_compact {
            self.start_idle_compaction(sid, cx);
        }
        // Not while background tasks run (results come back to this agent) or while idle compaction is armed/running.
        for s in self.sessions.iter_mut().filter(|s| {
            s.client.is_some()
                && !s.running
                && !s.connecting
                && s.t.awake.is_none()
                && !s.t.tasks_running()
                && !matches!(
                    s.idle_compact_state(idle_on, limits.as_ref(), now),
                    crate::session::IdleCompactState::Scheduled(_) | crate::session::IdleCompactState::Running
                )
        }) {
            if now.duration_since(s.last_activity).is_ok_and(|d| d > AGENT_TTL) {
                tracing::info!(sid = s.id, key = %s.key, "agent idle past its TTL; stopping it (resumes on the next message)");
                crate::app::stop_agent(s);
                s.client = None;
                s.acp_id = None;
            }
        }
        self.stop_finished_agents(None, cx);
        if any_scheduled {
            cx.notify();
        }
        for s in self.sessions.iter().filter(|s| matches!(s.role.as_str(), "worker" | "reviewer") && (s.running || s.connecting)) {
            if let Some(c) = s.card_id.and_then(|c| store::with("card", |db| db.card(c)))
                && keeps_lease(&s.role, &c.lane, c.session_key.as_deref(), &s.key)
            {
                store::with("heartbeat", |db| db.heartbeat(c.id, c.lease_epoch, LEASE));
            }
        }
        self.release_orphaned_leases(cx);
        let expired = store::with("expire", |db| db.expire_leases(moe_db::now())).unwrap_or_default();
        for id in expired {
            // Fencing: the old worker is stopped; its epoch can no longer write.
            if let Some(s) = self.sessions.iter().find(|s| s.card_id == Some(id))
                && let (Some(c), Some(a)) = (&s.client, &s.acp_id)
            {
                c.cancel(a);
            }
            if let Some(c) = store::with("card", |db| db.card(id)) {
                self.notify_coordinator(&PathBuf::from(&c.project), format!("card #{id} \"{}\": its worker went silent and lost the lease; it is back in the inbox", c.title), c.urgent, cx);
            }
            self.board_changed(cx);
        }
    }

    /// The one rule for a worker that is archived, ended or removed: a card it left in
    /// `needs_you` stops holding a WIP slot (other lanes expire through their lease).
    pub fn release_orphaned_leases(&mut self, cx: &mut Context<Self>) {
        if !store::with("release orphans", |db| db.release_orphaned_leases()).unwrap_or_default().is_empty() {
            self.board_changed(cx);
        }
    }

    /// Stops the agent process of any idle worker/reviewer whose card has moved past its work
    /// lane (keeping the session, transcript and resume token intact so future messages resume it).
    pub fn stop_finished_agents(&mut self, card_id: Option<i64>, cx: &mut Context<Self>) {
        let mut stopped = false;
        for s in &mut self.sessions {
            if s.client.is_none() || !matches!(s.role.as_str(), "worker" | "reviewer") {
                continue;
            }
            if card_id.is_some() && s.card_id != card_id {
                continue;
            }
            let lane = s.card_id.and_then(|cid| store::with("card", |db| db.card(cid))).map(|c| c.lane);
            if should_stop_finished_agent(&s.role, lane.as_deref(), s.running, s.connecting, s.t.tasks_running(), s.t.awake.is_some(), !s.queued.is_empty()) {
                tracing::info!(sid = s.id, key = %s.key, role = %s.role, card = ?s.card_id, lane = ?lane, "stopping finished worker/reviewer agent process");
                crate::app::stop_agent(s);
                s.client = None;
                s.acp_id = None;
                stopped = true;
            }
        }
        if stopped {
            cx.notify();
        }
    }

    /// A worker whose card waits in `needs_you` starts a new turn: the card goes back to
    /// `building` (and the coordinator hears it through `move_card`).
    pub fn worker_resumed(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter().find(|s| s.id == sid && s.role == "worker") else { return };
        let Some(c) = s.card_id.and_then(|c| store::with("card", |db| db.card(c))) else { return };
        if c.lane == "needs_you" && c.session_key.as_deref() == Some(s.key.as_str()) {
            tracing::info!(sid, card = c.id, "worker resumed; card back to building");
            store::with("heal reset", |db| db.reset_heal_attempts(c.id));
            let _ = self.move_card(c.id, "building", None, Some("o worker retomou"), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_reviewer_renews_the_validating_lease() {
        assert!(keeps_lease("worker", "building", Some("k"), "k"));
        assert!(!keeps_lease("worker", "building", Some("other"), "k"));
        assert!(keeps_lease("reviewer", "validating", Some("k"), "r"));
        assert!(!keeps_lease("reviewer", "building", Some("k"), "r"));
        assert!(!keeps_lease("coordinator", "validating", None, "c"));
    }

    #[test]
    fn finished_worker_and_reviewer_stop_rule() {
        // Worker stops once its card leaves building and nothing is active.
        assert!(!should_stop_finished_agent("worker", Some("building"), false, false, false, false, false));
        for lane in ["validating", "ready", "needs_you", "done", "archived"] {
            assert!(should_stop_finished_agent("worker", Some(lane), false, false, false, false, false), "worker should stop in {lane}");
        }
        assert!(should_stop_finished_agent("worker", None, false, false, false, false, false));
        // Still running, connecting, background tasks (#16), awake, or queued messages keep it alive.
        assert!(!should_stop_finished_agent("worker", Some("validating"), true, false, false, false, false));
        assert!(!should_stop_finished_agent("worker", Some("validating"), false, true, false, false, false));
        assert!(!should_stop_finished_agent("worker", Some("validating"), false, false, true, false, false));
        assert!(!should_stop_finished_agent("worker", Some("validating"), false, false, false, true, false));
        assert!(!should_stop_finished_agent("worker", Some("validating"), false, false, false, false, true));
        // Reviewer stays alive only while card is in validating.
        assert!(!should_stop_finished_agent("reviewer", Some("validating"), false, false, false, false, false));
        assert!(should_stop_finished_agent("reviewer", Some("ready"), false, false, false, false, false));
        assert!(should_stop_finished_agent("reviewer", Some("building"), false, false, false, false, false));
        assert!(should_stop_finished_agent("reviewer", Some("done"), false, false, false, false, false));
        // Coordinator and chat sessions are never stopped by this rule.
        assert!(!should_stop_finished_agent("coordinator", Some("done"), false, false, false, false, false));
        assert!(!should_stop_finished_agent("chat", None, false, false, false, false, false));
    }
}

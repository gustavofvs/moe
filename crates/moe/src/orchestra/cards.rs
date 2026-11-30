use std::path::PathBuf;

use gpui::Context;
use moe_acp::AgentKind;
use moe_db::{Card, NewCard};
use serde_json::{Value, json};

use crate::app::Moe;
use crate::store;
use super::{short, run_gates, base_branch, reviewer_prompt, project_key, git, wip_limit, list_adrs, cards_json, write_adr, commit_adr, adr_on_base, set_base_branch, ensure_worktree, project_pick, global_pick, effective_pick, LEASE, worker_prompt, setup_worktree, worktree_dir, integrate_branch, max_heal_attempts, extract_gate_failure};

/// The role rules of the sessions MCP: what a session of `role` may call. `from_lane`/`to_lane`
/// matter only for `board_move`. Coordinators, chats and outside callers (empty role) may do all.
pub fn tool_allowed(role: &str, tool: &str, from_lane: Option<&str>, to_lane: Option<&str>) -> Result<(), String> {
    let r = match role {
        "worker" | "reviewer" if matches!(tool, "spawn_worker" | "integrate" | "set_base_branch" | "board_add" | "start_session" | "spawn_task" | "restart_app") => Err(format!("a {role} cannot call {tool}; ask the orchestrator with a note on your card")),
        "worker" if tool == "board_move" && !matches!(to_lane, Some("building" | "validating" | "needs_you")) => Err("a worker moves its card only to building, validating or needs_you".into()),
        "reviewer" if tool == "board_move" && !(from_lane == Some("validating") && matches!(to_lane, Some("ready" | "building"))) => Err("a reviewer moves a card only out of validating, to ready or building".into()),
        _ => Ok(()),
    };
    if let Err(e) = &r {
        tracing::warn!(role, tool, ?from_lane, ?to_lane, "sessions MCP call refused: {e}");
    }
    r
}

/// Whether the card's `session_key` still names a live (non-archived) session: a second worker
/// on the card would fight the first over its branch.
fn holds_session<'a>(key: Option<&str>, mut sessions: impl Iterator<Item = (&'a str, bool)>) -> bool {
    key.is_some_and(|k| sessions.any(|(sk, archived)| sk == k && !archived))
}

/// What happens to a card whose gates failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GateFailureAction {
    /// Send it back to its worker to fix (attempt is within the limit and budget).
    AutoHeal,
    /// Too many consecutive failed attempts: a person decides.
    EscalateLimit,
    /// The card's token budget is spent: a person decides.
    EscalateBudget,
}

/// Pure rule for a failed gate run: `attempt` is the consecutive failure count (already bumped).
pub(crate) fn decide_gate_failure(attempt: i64, limit: u32, spent: i64, budget: Option<i64>) -> GateFailureAction {
    if budget.is_some_and(|b| b > 0 && spent >= b) {
        return GateFailureAction::EscalateBudget;
    }
    if attempt > i64::from(limit) {
        return GateFailureAction::EscalateLimit;
    }
    GateFailureAction::AutoHeal
}

impl Moe {
    /// Moves a card from the UI or a tool, then reacts (gates, notes, plugins).
    pub fn move_card(&mut self, id: i64, lane: &str, epoch: Option<i64>, note: Option<&str>, cx: &mut Context<Self>) -> Result<Card, String> {
        let before = store::with("card", |db| db.card(id)).ok_or("no such card")?;
        let card = store::with("move card", |db| db.move_card(id, lane, epoch, note)).ok_or("move refused (stale lease epoch or bad lane)")?;
        let project = PathBuf::from(&card.project);
        if lane == "validating" && before.lane != "validating" {
            self.run_card_gates(card.clone(), cx);
        }
        // Sent back from validating (review or gates) with a note: the worker that owns the
        // branch fixes it.
        if before.lane == "validating" && card.lane == "building"
            && let Some(n) = note
            && let Some(wid) = card.session_key.as_ref().and_then(|k| self.sessions.iter().find(|s| &s.key == k && s.role == "worker" && !s.running)).map(|s| s.id)
        {
            self.send_system(wid, format!("[moe] Your card came back from validation. Fix this, then move it to validating again (epoch {}):\n{}", card.lease_epoch, short(n, 3000)), "note", cx);
        }
        if before.lane != card.lane {
            self.stop_finished_agents(Some(id), cx);
            let mut text = format!("card #{id} \"{}\" moved {} → {}", card.title, before.lane, card.lane);
            if let Some(n) = note {
                text.push_str(&format!(": {}", short(n, 600)));
            }
            // If a card moves back to building, warn any active dependent cards (ADR 0019).
            if card.lane == "building" {
                let deps = store::with("card dependents", |db| db.card_dependents(id)).unwrap_or_default();
                let mut affected = vec![];
                for dep_id in deps {
                    if let Some(dc) = store::with("dependent card", |db| db.card(dep_id))
                        && matches!(dc.lane.as_str(), "building" | "validating" | "ready")
                    {
                        let _ = store::with("dep note", |db| db.log(dep_id, "note", &format!("dependency #{id} moved back to building")));
                        affected.push(format!("#{dep_id}"));
                    }
                }
                if !affected.is_empty() {
                    text.push_str(&format!(" (affects dependent cards: {})", affected.join(", ")));
                }
            }
            self.notify_coordinator(&project, text, card.urgent && card.lane == "inbox", cx);
            self.plugins_card_moved(&card, &before.lane);
        }
        self.board_changed(cx);
        Ok(card)
    }

    /// Plugins with the "board" permission (Backboard) hear every move made in Moe.
    fn plugins_card_moved(&self, card: &Card, from: &str) {
        self.plugins.card_moved(card, from);
    }

    fn run_card_gates(&mut self, card: Card, cx: &mut Context<Self>) {
        let dir = card.worktree.clone().map_or_else(|| PathBuf::from(&card.project), PathBuf::from);
        cx.spawn(async move |this, cx| {
            let d = dir.clone();
            let (ok, out) = cx.background_executor().spawn(async move { run_gates(&d) }).await;
            this.update(cx, |this, cx| this.gates_done(card.id, ok, &out, cx)).ok();
        })
        .detach();
    }

    fn spawn_reviewer(&mut self, card: &Card, cx: &mut Context<Self>) {
        let Some(dir) = card.worktree.clone().map(PathBuf::from).filter(|d| d.is_dir()) else {
            let _ = self.move_card(card.id, "ready", None, Some("gates passed (no worktree to review)"), cx);
            return;
        };
        let project = PathBuf::from(&card.project);
        let base = base_branch(&project).unwrap_or_else(|| "HEAD~1".into());
        let parent = self.coordinator(&project);
        let agent = parent.and_then(|c| self.sessions.iter().find(|s| s.id == c)).map_or(self.agent, |s| s.agent);
        let sid = self.create_session(agent, dir, parent, cx);
        if let Some(s) = self.session_mut(sid) {
            s.role = "reviewer".into();
            s.level = moe_core::Level::Off;
            s.card_id = Some(card.id);
            s.title = format!("#{} {}", card.id, card.title);
        }
        self.save(sid);
        tracing::info!(card = card.id, sid, "clean-context reviewer started");
        self.send_system(sid, reviewer_prompt(card, &base, card.lease_epoch), "worker", cx);
        self.board_changed(cx);
    }

    fn gates_done(&mut self, id: i64, ok: bool, out: &str, cx: &mut Context<Self>) {
        store::with("gate log", |db| db.log(id, "gate", &format!("{} {}", if ok { "pass" } else { "FAIL" }, short(out, 2000))));
        let Some(card) = store::with("card", |db| db.card(id)) else { return };
        if card.lane != "validating" {
            return;
        }
        if ok {
            // Gates pass: a reviewer with a clean context reads the diff before "ready".
            store::with("heal reset", |db| db.reset_heal_attempts(id));
            store::with("gate log", |db| db.log(id, "gate", "gates passed; clean-context review started"));
            self.spawn_reviewer(&card, cx);
            return;
        }
        let dir = card.worktree.clone().map_or_else(|| PathBuf::from(&card.project), PathBuf::from);
        let limit = max_heal_attempts(&dir);
        let attempt = store::with("heal bump", |db| db.bump_heal_attempts(id)).unwrap_or(card.heal_attempts + 1);
        let excerpt = extract_gate_failure(out, 2_000);
        match decide_gate_failure(attempt, limit, card.spent_tokens, card.budget_tokens) {
            GateFailureAction::AutoHeal => {
                tracing::info!(card = id, attempt, limit, "gates failed; auto-heal round");
                let note = format!("gates failed (auto-heal {attempt}/{limit}):\n{excerpt}");
                let _ = self.move_card(id, "building", None, Some(&note), cx);
            }
            GateFailureAction::EscalateLimit => {
                tracing::warn!(card = id, attempt, limit, "gates keep failing; escalating to the user");
                let note = format!("gates failed {attempt} times in a row (auto-heal limit {limit}); a person needs to look:\n{excerpt}");
                let _ = self.move_card(id, "needs_you", None, Some(&note), cx);
            }
            GateFailureAction::EscalateBudget => {
                tracing::warn!(card = id, spent = card.spent_tokens, budget = ?card.budget_tokens, "gates failed with the token budget spent; escalating");
                let note = format!("gates failed and the card's token budget is spent ({} / {}); a person needs to look:\n{excerpt}", card.spent_tokens, card.budget_tokens.unwrap_or_default());
                let _ = self.move_card(id, "needs_you", None, Some(&note), cx);
            }
        }
    }

    /// The worktree could not be made: the worker never started, so its lease and session go
    /// and the card returns to the inbox with the reason.
    fn worker_not_started(&mut self, sid: u64, card: i64, err: &str, cx: &mut Context<Self>) {
        tracing::error!(sid, card, error = %err, "worker worktree failed; spawn undone");
        if let Some(s) = self.sessions.iter().find(|s| s.id == sid) {
            store::delete(&s.key);
        }
        self.sessions.retain(|s| s.id != sid);
        store::with("release", |db| db.release(card));
        let _ = self.move_card(card, "inbox", None, Some(&format!("worker could not start: {err}")), cx);
        cx.notify();
    }

    /// The sessions MCP's kanban tools.
    pub fn board_tool(&mut self, tool: &str, a: &Value, from: Option<u64>, cx: &mut Context<Self>) -> Result<String, String> {
        let caller = from.and_then(|f| self.sessions.iter().find(|s| s.id == f));
        let caller_role = caller.map_or_else(String::new, |s| s.role.clone());
        let caller_card = caller.and_then(|s| s.card_id);
        let project = a["project"].as_str().map(PathBuf::from).or_else(|| from.and_then(|f| self.project_of(f))).ok_or("project is required (absolute path)")?;
        let card_arg = || a["card"].as_i64().or_else(|| a["card"].as_str().and_then(|s| s.trim_start_matches('#').parse().ok())).ok_or_else(|| "card is required".to_string());
        match tool {
            "board_list" => {
                let cards = Self::board_cards(&project);
                let wip = store::with("wip", |db| db.wip(&project_key(&project))).unwrap_or(0);
                Ok(serde_json::to_string_pretty(&json!({"project": project, "base_branch": base_branch(&project), "checked_out": git(&project, &["symbolic-ref", "--short", "HEAD"]).ok(), "wip": wip, "wip_limit": wip_limit(&project), "adrs": list_adrs(&project).iter().map(|(n, t, s, f)| json!({"n": n, "title": t, "status": s, "file": f})).collect::<Vec<_>>(), "cards": cards_json(&cards, &self.sessions)})).unwrap_or_default())
            }
            "board_add" => {
                let title = a["title"].as_str().ok_or("title is required")?;
                let new = NewCard {
                    project: project_key(&project),
                    title: title.into(),
                    spec: a["spec"].as_str().unwrap_or_default().into(),
                    urgent: a["urgent"].as_bool().unwrap_or(false),
                    budget_tokens: a["budget_tokens"].as_i64(),
                    ..Default::default()
                };
                let id = store::with("add card", |db| db.add_card(&new)).ok_or("could not add the card")?;
                if let Some(arr) = a["depends_on"].as_array() {
                    let deps: Vec<i64> = arr.iter().filter_map(serde_json::Value::as_i64).collect();
                    if !deps.is_empty() {
                        let res = store::with("set card deps", |db| db.set_card_deps(id, &deps));
                        if res.is_none() {
                            return Err(format!("card #{id} added, but could not set depends_on (check for missing card or cycle)"));
                        }
                    }
                }
                self.board_changed(cx);
                Ok(format!("card #{id} added to the inbox"))
            }
            "board_move" => {
                let id = card_arg()?;
                let lane = a["lane"].as_str().ok_or("lane is required")?;
                let epoch = a["epoch"].as_i64();
                if caller_role == "worker" || caller_role == "reviewer" {
                    if caller_card != Some(id) {
                        return Err(format!("you work on card #{}; you can only move that card", caller_card.unwrap_or_default()));
                    }
                    if epoch.is_none() {
                        return Err("pass the card's lease epoch".into());
                    }
                }
                if let Some(arr) = a["depends_on"].as_array() {
                    let deps: Vec<i64> = arr.iter().filter_map(serde_json::Value::as_i64).collect();
                    if store::with("set card deps", |db| db.set_card_deps(id, &deps)).is_none() {
                        return Err("could not update depends_on (check for missing card or cycle)".into());
                    }
                }
                let c = self.move_card(id, lane, epoch, a["note"].as_str(), cx)?;
                Ok(format!("card #{} is now in {}{}", c.id, c.lane, if c.lane == "validating" { "; Moe is running the gates" } else { "" }))
            }
            "adr" => {
                let (file, commit) = write_adr(&project, a)?;
                if let Some(c) = a["card"].as_i64() {
                    store::with("decision", |db| db.log(c, "decision", &format!("ADR {}", file.display())));
                }
                if !adr_on_base(&project) {
                    return Ok(format!("ADR written: {} (not committed: the checkout is not on the base branch; commit it with the work)", file.display()));
                }
                let (p, card) = (project.clone(), a["card"].as_i64());
                cx.background_executor()
                    .spawn(async move {
                        if let Err(e) = commit_adr(&p, &commit) {
                            tracing::warn!(error = %e, "ADR commit failed");
                            if let Some(c) = card {
                                store::with("adr note", |db| db.log(c, "note", &format!("ADR commit failed, commit it by hand: {e}")));
                            }
                        }
                    })
                    .detach();
                Ok(format!("ADR written: {} (committing in the background; a failure is logged as a note on the card)", file.display()))
            }
            "set_base_branch" => {
                let b = a["branch"].as_str().ok_or("branch is required")?.trim();
                git(&project, &["rev-parse", "--verify", "--quiet", b]).map_err(|_| format!("{b} is not a branch of this project"))?;
                set_base_branch(&project, b);
                Ok(format!("base branch is now {b}: workers start from it and integration merges into it"))
            }
            "board_decide" => {
                let id = card_arg()?;
                let text = a["text"].as_str().ok_or("text is required")?;
                store::with("decision", |db| db.log(id, "decision", text)).ok_or("could not log it")?;
                Ok(format!("decision logged on card #{id}"))
            }
            "spawn_worker" => {
                if caller_role == "worker" {
                    return Err("spawn depth is 1: a worker cannot spawn workers. Ask the orchestrator with a note on your card.".into());
                }
                let id = card_arg()?;
                let brief = a["brief"].as_str().or(a["prompt"].as_str()).ok_or("brief is required")?.to_string();
                let key = project_key(&project);
                let wip = store::with("wip", |db| db.wip(&key)).unwrap_or(0);
                let limit = wip_limit(&project);
                if wip >= limit {
                    return Err(format!("WIP limit reached ({wip}/{limit} workers busy). Wait for one to finish, or do it yourself."));
                }
                let card = store::with("card", |db| db.card(id)).ok_or("no such card")?;
                let blockers = store::with("open blockers", |db| db.open_blockers(id)).unwrap_or_default();
                if !blockers.is_empty() {
                    let list = blockers.iter().map(|(bid, lane)| format!("#{bid} ({lane})")).collect::<Vec<_>>().join(", ");
                    return Err(format!("card #{id} is blocked by {list}; finish dependencies first"));
                }
                if holds_session(card.session_key.as_deref(), self.sessions.iter().map(|s| (s.key.as_str(), s.archived))) {
                    return Err(format!("card #{id} already has a worker session; call stop_session(end) on it first, then spawn again"));
                }
                let base = base_branch(&project).ok_or("no base branch yet: ask the user which branch the work starts from and merges into (suggest develop or main), then call set_base_branch")?;
                // Paths are known up front; the git work (worktree add) runs in the background below.
                let (dir, branch) = (worktree_dir(&project, id), format!("moe/card-{id}"));
                // The user's pick for workers (project override, else global) wins over the orchestrator's.
                let proj_worker = project_pick(&project, "worker_agent").and_then(|c| AgentKind::from_code(&c));
                let picked = proj_worker.or_else(|| global_pick("worker_agent").and_then(|c| AgentKind::from_code(&c)));
                let agent = picked.or_else(|| a["agent"].as_str().and_then(AgentKind::from_code)).or(caller.map(|c| c.agent)).unwrap_or(self.agent);
                let raw_model = if proj_worker.is_some() {
                    project_pick(&project, "worker_model")
                } else {
                    effective_pick(&project, "worker_model")
                };
                let model = raw_model.filter(|_| picked.is_some_and(|p| p == agent));
                let sid = self.create_session(agent, dir.clone(), from, cx);
                let skey = self.session_mut(sid).map(|s| s.key.clone()).unwrap_or_default();
                let epoch = store::with("lease", |db| db.lease(id, &skey, Some(&branch), Some(&dir.display().to_string()), LEASE)).ok_or("could not lease the card")?;
                if let Some(s) = self.session_mut(sid) {
                    s.role = "worker".into();
                    s.level = moe_core::Level::Off;
                    if model.is_some() {
                        s.model = model;
                    }
                    s.card_id = Some(id);
                    s.branch_name = Some(branch.clone());
                    s.worktree = Some(dir.clone());
                    s.title = format!("#{id} {}", card.title);
                }
                self.save(sid);
                let card = store::with("card", |db| db.card(id)).unwrap_or(card);
                let prompt = worker_prompt(&card, &dir, &branch, epoch, &brief);
                // The brief goes out once the warm target is in place, so no cargo runs mid-clone.
                let (proj, wdir, br, base) = (project.clone(), dir.clone(), branch.clone(), base);
                cx.spawn(async move |this, cx| {
                    let r = cx.background_executor().spawn(async move { ensure_worktree(&proj, id, &base).map(|(_, _, created)| (created, setup_worktree(&proj, &wdir, &br, id, created))) }).await;
                    match r {
                        Ok((_, failed)) => {
                            if let Some(e) = failed {
                                store::with("setup note", |db| db.log(id, "note", &e));
                            }
                            let _ = this.update(cx, |this, cx| this.send_system(sid, prompt, "worker", cx));
                        }
                        Err(e) => {
                            let _ = this.update(cx, |this, cx| this.worker_not_started(sid, id, &e, cx));
                        }
                    }
                })
                .detach();
                self.board_changed(cx);
                tracing::info!(card = id, sid, %branch, epoch, "worker spawned");
                let key = self.sessions.iter().find(|s| s.id == sid).map(|s| s.key.clone()).unwrap_or_default();
                Ok(json!({"session_id": key, "card": id, "branch": branch, "worktree": dir, "epoch": epoch}).to_string())
            }
            "integrate" => {
                let id = card_arg()?;
                let card = store::with("card", |db| db.card(id)).ok_or("no such card")?;
                if card.lane != "ready" {
                    return Err(format!("card #{id} is in {}, not ready: only ready cards are integrated", card.lane));
                }
                let blockers = store::with("open blockers", |db| db.open_blockers(id)).unwrap_or_default();
                if !blockers.is_empty() {
                    let list = blockers.iter().map(|(bid, lane)| format!("#{bid} ({lane})")).collect::<Vec<_>>().join(", ");
                    return Err(format!("card #{id} cannot be integrated while blocked by {list}"));
                }
                if self.integrating.is_some() {
                    return Err("another card is being integrated; merges are serial. Try again when it is done.".into());
                }
                let branch = card.branch.clone().ok_or("this card has no branch to merge")?;
                self.integrating = Some(id);
                let project2 = project.clone();
                cx.spawn(async move |this, cx| {
                    let p = project2.clone();
                    let b = branch.clone();
                    let r = cx.background_executor().spawn(async move { integrate_branch(&p, &b) }).await;
                    this.update(cx, |this, cx| this.integrated(id, &project2, r, cx)).ok();
                })
                .detach();
                Ok(format!("integrating card #{id}: merging {} and running the gates; you will get a [moe] note", card.branch.unwrap_or_default()))
            }
            other => Err(format!("unknown board tool {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_limit_the_tools() {
        for role in ["worker", "reviewer"] {
            for t in ["spawn_worker", "integrate", "set_base_branch", "board_add", "start_session", "spawn_task", "restart_app"] {
                assert!(tool_allowed(role, t, None, None).is_err(), "{role} {t}");
                assert!(tool_allowed("coordinator", t, None, None).is_ok());
            }
            assert!(tool_allowed(role, "board_list", None, None).is_ok());
        }
        assert!(tool_allowed("", "integrate", None, None).is_ok(), "outside callers");
        for to in ["building", "validating", "needs_you"] {
            assert!(tool_allowed("worker", "board_move", Some("building"), Some(to)).is_ok(), "{to}");
        }
        for to in ["ready", "done", "inbox", "wontdo"] {
            assert!(tool_allowed("worker", "board_move", Some("building"), Some(to)).is_err(), "{to}");
        }
        assert!(tool_allowed("reviewer", "board_move", Some("validating"), Some("ready")).is_ok());
        assert!(tool_allowed("reviewer", "board_move", Some("validating"), Some("building")).is_ok());
        assert!(tool_allowed("reviewer", "board_move", Some("building"), Some("ready")).is_err());
        assert!(tool_allowed("reviewer", "board_move", Some("validating"), Some("done")).is_err());
        assert!(tool_allowed("coordinator", "board_move", Some("ready"), Some("done")).is_ok());
    }

    #[test]
    fn a_card_with_any_unarchived_session_refuses_a_second_worker() {
        let s = [("a", false), ("b", true)];
        assert!(holds_session(Some("a"), s.into_iter()), "idle but not archived");
        assert!(!holds_session(Some("b"), s.into_iter()), "archived");
        assert!(!holds_session(Some("z"), s.into_iter()));
        assert!(!holds_session(None, s.into_iter()));
    }

    #[test]
    fn gate_failures_heal_until_the_limit_or_budget() {
        use GateFailureAction::*;
        assert_eq!(decide_gate_failure(1, 3, 0, None), AutoHeal);
        assert_eq!(decide_gate_failure(3, 3, 0, None), AutoHeal);
        assert_eq!(decide_gate_failure(4, 3, 0, None), EscalateLimit);
        assert_eq!(decide_gate_failure(1, 0, 0, None), EscalateLimit, "limit 0 disables auto-heal");
        assert_eq!(decide_gate_failure(1, 3, 500, Some(500)), EscalateBudget);
        assert_eq!(decide_gate_failure(1, 3, 499, Some(500)), AutoHeal);
        assert_eq!(decide_gate_failure(1, 3, 10, Some(0)), AutoHeal, "zero budget means unset");
    }
}

use std::path::PathBuf;

use gpui::Context;
use moe_acp::AgentKind;
use moe_db::{Card, NewCard};
use serde_json::{Value, json};

use crate::app::Moe;
use crate::store;
use super::{short, run_gates, base_branch, reviewer_prompt, project_key, git, wip_limit, list_adrs, cards_json, write_adr, set_base_branch, ensure_worktree, project_pick, global_pick, effective_pick, LEASE, worker_prompt, setup_worktree, integrate_branch};

impl Moe {
    /// Moves a card from the UI or a tool, then reacts (gates, notes, plugins).
    pub fn move_card(&mut self, id: i64, lane: &str, epoch: Option<i64>, note: Option<&str>, cx: &mut Context<Self>) -> Result<Card, String> {
        let before = store::with("card", |db| db.card(id)).ok_or("no such card")?;
        let card = store::with("move card", |db| db.move_card(id, lane, epoch, note)).ok_or("move refused (stale lease epoch or bad lane)")?;
        let project = PathBuf::from(&card.project);
        if lane == "validating" {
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
            let mut text = format!("card #{id} \"{}\" moved {} → {}", card.title, before.lane, card.lane);
            if let Some(n) = note {
                text.push_str(&format!(": {}", short(n, 600)));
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
            s.title = format!("review #{} {}", card.id, card.title);
        }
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
            store::with("gate log", |db| db.log(id, "gate", "gates passed; clean-context review started"));
            self.spawn_reviewer(&card, cx);
            return;
        }
        let note = format!("gates failed:\n{}", short(out, 1500));
        let _ = self.move_card(id, "building", None, Some(&note), cx);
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
                let c = self.move_card(id, lane, epoch, a["note"].as_str(), cx)?;
                Ok(format!("card #{} is now in {}{}", c.id, c.lane, if c.lane == "validating" { "; Moe is running the gates" } else { "" }))
            }
            "adr" => {
                let (file, committed) = write_adr(&project, a)?;
                if let Some(c) = a["card"].as_i64() {
                    store::with("decision", |db| db.log(c, "decision", &format!("ADR {}", file.display())));
                }
                Ok(format!("ADR written: {}{}", file.display(), if committed { " (committed)" } else { " (not committed: the checkout is not on the base branch; commit it with the work)" }))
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
                if card.session_key.as_ref().is_some_and(|k| self.sessions.iter().any(|s| &s.key == k && (s.running || s.connecting))) {
                    return Err(format!("card #{id} already has a working worker"));
                }
                let base = base_branch(&project).ok_or("no base branch yet: ask the user which branch the work starts from and merges into (suggest develop or main), then call set_base_branch")?;
                let (dir, branch, created) = ensure_worktree(&project, id, &base)?;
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
                    s.worktree = Some(dir.clone());
                    s.title = format!("#{id} {}", card.title);
                }
                let card = store::with("card", |db| db.card(id)).unwrap_or(card);
                let prompt = worker_prompt(&card, &dir, &branch, epoch, &brief);
                // The brief goes out once the warm target is in place, so no cargo runs mid-clone.
                let (proj, wdir, br) = (project.clone(), dir.clone(), branch.clone());
                cx.spawn(async move |this, cx| {
                    let failed = cx.background_executor().spawn(async move { setup_worktree(&proj, &wdir, &br, id, created) }).await;
                    if let Some(e) = failed {
                        store::with("setup note", |db| db.log(id, "note", &e));
                    }
                    let _ = this.update(cx, |this, cx| this.send_system(sid, prompt, "worker", cx));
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
                if self.integrating {
                    return Err("another card is being integrated; merges are serial. Try again when it is done.".into());
                }
                let branch = card.branch.clone().ok_or("this card has no branch to merge")?;
                self.integrating = true;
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

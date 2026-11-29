//! Orchestrator mode: Moe as a work engine (docs/orchestrator-plan.md, after the harness
//! whiteboard and Orchestrator.inc). Each project has a kanban in SQLite (the source of
//! truth) and, when switched on, a coordinator session that triages every demand (urgent:
//! take it now; otherwise plan), decides whether to do it itself or spawn a worker, and
//! integrates finished cards one at a time.
//!
//! Moe enforces the rails, not the agents: at most `WIP_LIMIT` workers per project, spawn
//! depth 1, a lease per card renewed while the worker is active (a silent worker loses
//! its card and its old epoch is fenced off), gates run by Moe itself, serial merges.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::Context;
use moe_acp::AgentKind;
use moe_core::Item;
use moe_db::{Card, NewCard};
use serde_json::{Value, json};

use crate::app::Moe;
use crate::store;

/// Workers at once when the project has no limit of its own.
pub const WIP_LIMIT: i64 = 3;

/// The project's worker limit (right-click the Orquestrador row), from the database.
pub fn wip_limit(project: &Path) -> i64 {
    store::with("wip limit", |db| db.setting(&format!("wip:{}", project_key(project)))).flatten().and_then(|v| v.parse().ok()).filter(|n| (1..=10).contains(n)).unwrap_or(WIP_LIMIT)
}

pub fn set_wip_limit(project: &Path, n: i64) {
    tracing::info!(project = %project.display(), n, "worker limit set");
    store::with("wip limit", |db| db.set_setting(&format!("wip:{}", project_key(project)), &n.to_string()));
}
pub const LEASE: Duration = Duration::from_secs(30 * 60);

pub fn project_key(p: &Path) -> String {
    p.display().to_string()
}

fn short(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if t.len() < s.len() { format!("{t}…") } else { t }
}

/// Where a card's worker gets its own checkout, outside the repo.
fn worktree_dir(project: &Path, card: i64) -> PathBuf {
    let name = project.file_name().map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned());
    let h = project.display().to_string().bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    moe_db::data_dir().join("worktrees").join(format!("{name}-{h:08x}")).join(format!("card-{card}"))
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// A worktree on `moe/card-<id>` for the card (reused on a retry).
fn ensure_worktree(project: &Path, card: i64) -> Result<(PathBuf, String), String> {
    let dir = worktree_dir(project, card);
    let branch = format!("moe/card-{card}");
    if dir.join(".git").exists() {
        return Ok((dir, branch));
    }
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let d = dir.display().to_string();
    let made = if git(project, &["rev-parse", "--verify", "--quiet", &branch]).is_ok() {
        git(project, &["worktree", "add", &d, &branch])
    } else {
        git(project, &["worktree", "add", "-b", &branch, &d, "HEAD"])
    };
    made?;
    tracing::info!(card, dir = %dir.display(), %branch, "worker worktree created");
    Ok((dir, branch))
}

/// The project's own checks, guessed from what it is built with.
pub fn gates_cmd(dir: &Path) -> Option<String> {
    if dir.join("Cargo.toml").exists() {
        return Some("cargo build --workspace --quiet && cargo test --workspace --quiet".into());
    }
    if let Ok(pkg) = std::fs::read_to_string(dir.join("package.json"))
        && serde_json::from_str::<Value>(&pkg).is_ok_and(|v| v["scripts"]["test"].is_string())
    {
        let pm = if dir.join("bun.lockb").exists() || dir.join("bun.lock").exists() { "bun" } else if dir.join("pnpm-lock.yaml").exists() { "pnpm" } else { "npm" };
        return Some(format!("{pm} test"));
    }
    if dir.join("go.mod").exists() {
        return Some("go build ./... && go test ./...".into());
    }
    if dir.join("mix.exs").exists() {
        return Some("mix test".into());
    }
    None
}

/// Worktrees of one workspace must not share a target dir: cargo gives same-named path
/// crates the same artifact hash, so checkouts overwrite each other's builds. Each keeps
/// its own target and shares compiled crates through sccache when it is installed.
fn sccache() -> Option<PathBuf> {
    ["/opt/homebrew/bin/sccache", "/usr/local/bin/sccache"].iter().map(PathBuf::from).find(|p| p.is_file()).or_else(|| moe_acp::which("sccache"))
}

/// Runs the gates (blocking; call off the UI thread). (passed, last lines of output)
pub fn run_gates(dir: &Path) -> (bool, String) {
    let Some(cmd) = gates_cmd(dir) else { return (true, "no gates detected for this project (no Cargo.toml / package.json test / go.mod / mix.exs)".into()) };
    tracing::info!(dir = %dir.display(), %cmd, "gates running");
    let started = std::time::Instant::now();
    let mut command = std::process::Command::new("/bin/zsh");
    command.arg("-lc").arg(format!("{cmd} 2>&1")).current_dir(dir).stdout(std::process::Stdio::piped());
    if dir.join("Cargo.toml").exists()
        && let Some(s) = sccache()
    {
        command.env("RUSTC_WRAPPER", s);
    }
    let child = command.spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return (false, format!("could not run gates: {e}")),
    };
    let out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut o) = out {
            let _ = std::io::Read::read_to_string(&mut o, &mut s);
        }
        s
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if started.elapsed() > Duration::from_secs(20 * 60) => {
                let _ = child.kill();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(500)),
            Err(_) => break None,
        }
    };
    let text = reader.join().unwrap_or_default();
    let tail: String = text.lines().rev().take(40).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
    let ok = status.is_some_and(|s| s.success());
    tracing::info!(dir = %dir.display(), ok, secs = started.elapsed().as_secs(), "gates finished");
    (ok, if status.is_none() { format!("gates timed out or failed to run\n{tail}") } else { format!("$ {cmd}\n{tail}") })
}

pub fn cards_json(cards: &[Card], sessions: &[crate::session::Session]) -> Value {
    json!(cards
        .iter()
        .map(|c| {
            let worker = c.session_key.as_ref().and_then(|k| sessions.iter().find(|s| &s.key == k));
            json!({
                "card": c.id, "title": c.title, "lane": c.lane, "urgent": c.urgent, "spec": short(&c.spec, 400),
                "worker": worker.map(|w| json!({"session_id": w.id.to_string(), "status": w.status(), "agent": w.agent.code()})),
                "branch": c.branch, "attempts": c.attempts, "spent_tokens": c.spent_tokens, "budget_tokens": c.budget_tokens,
                "note": c.note, "external_id": c.external_id,
            })
        })
        .collect::<Vec<_>>())
}

pub fn coordinator_prompt(project: &Path, board: &Value) -> String {
    let wip = wip_limit(project);
    format!(
        "You are Moe's orchestrator for the project at {path}. Your job is to get the demands on this project's kanban to done, with the fewest wasted moves. \
Moe's kanban lives in SQLite and is the source of truth: what a worker says counts only once the board shows it.

For every demand:
1. Triage. Urgent (something is down, clients are affected, data is at risk) means you take it NOW, ahead of everything else; if it is small, fix it yourself instead of waiting for a worker. Otherwise order by value and effort.
2. Understand: read before deciding (in parallel, read-only). Nothing writes yet.
3. Plan: write the contract and every non-obvious decision with board_decide (the decision log).
4. Impact: find who uses what will change before changing it.
5. Execute: do it yourself when it is small or touches files a worker already holds; otherwise spawn_worker (one worker per card, in its own git worktree and branch). A worker sees nothing of this conversation: its brief must say the goal, the files/area, what done looks like and how to check it.
6. Verify: workers move their card to validating; Moe runs the project's gates itself and moves the card to ready or back to building. Read a worker's diff before trusting its report.
7. Integrate: integrate(card) merges ready cards one at a time and runs the gates on the whole.

You own the board: the user never adds cards, they ask you, and you turn requests into cards with board_add (one card per separable piece; none for a question you can just answer). Keep each card's title a short imperative.

Rails Moe enforces: at most {wip} workers at once; workers cannot spawn workers; a worker that goes silent loses its card (lease) and it returns to the inbox; anything that needs a human goes to needs_you with one clear question.

Tools (Moe's sessions MCP): board_list, board_add, board_move, board_decide, spawn_worker, integrate, plus get_session/send_message to talk to workers.
Moe writes to you with lines starting with [moe] when a demand arrives, a card moves, a worker ends a turn, or gates pass or fail. Answer by acting with the tools, then end your turn with a one- or two-line status. When the board is empty, say so and stop.

The board now:
{board}",
        path = project.display(),
        board = serde_json::to_string_pretty(board).unwrap_or_default()
    )
}

fn worker_prompt(card: &Card, dir: &Path, branch: &str, epoch: i64, brief: &str) -> String {
    let cargo = if dir.join("Cargo.toml").exists() && let Some(s) = sccache() {
        format!("\n- Run cargo with RUSTC_WRAPPER={} so compiled crates are shared with the other checkouts. Never point CARGO_TARGET_DIR at another checkout's target: same-named crates overwrite each other there.", s.display())
    } else {
        String::new()
    };
    format!(
        "You are a Moe worker on card #{id} \"{title}\". You work only in your own git worktree {dir} on branch {branch}; do not touch other checkouts.

Brief from the orchestrator:
{brief}

Rules:
- Only this card. Never call spawn_worker or start_session.
- Commit your work on your branch with clear messages.
- When it is done and your own checks pass, call board_move with card={id}, lane=\"validating\", epoch={epoch}, and a note saying what changed and what you verified. Moe then runs the project's gates itself.
- If you need a human decision, call board_move with lane=\"needs_you\", epoch={epoch} and the question as the note, and stop.
- Your lease epoch is {epoch}; Moe refuses moves with an older one (you lost the card).{cargo}",
        id = card.id,
        title = card.title,
        dir = dir.display(),
    )
}

impl Moe {
    /// The project's coordinator session, if the orchestrator is on.
    pub fn coordinator(&self, project: &Path) -> Option<u64> {
        self.sessions.iter().find(|s| s.role == "coordinator" && s.cwd == project && !s.archived).map(|s| s.id)
    }

    /// The project a session works for: its card's, or its folder.
    fn project_of(&self, sid: u64) -> Option<PathBuf> {
        let s = self.sessions.iter().find(|s| s.id == sid)?;
        match s.card_id.and_then(|c| store::with("card", |db| db.card(c))) {
            Some(c) => Some(PathBuf::from(c.project)),
            None => Some(s.cwd.clone()),
        }
    }

    pub fn board_cards(project: &Path) -> Vec<Card> {
        store::with("cards", |db| db.cards(Some(&project_key(project)))).unwrap_or_default()
    }

    /// Switches the orchestrator on for a project (or opens its coordinator).
    pub fn start_orchestrator(&mut self, project: PathBuf, cx: &mut Context<Self>) -> u64 {
        if let Some(id) = self.coordinator(&project) {
            self.select(id, cx);
            return id;
        }
        let id = self.spawn_coordinator(project, None, cx);
        self.select(id, cx);
        id
    }

    /// Creates the project's coordinator without leaving the current view.
    fn spawn_coordinator(&mut self, project: PathBuf, request: Option<&str>, cx: &mut Context<Self>) -> u64 {
        let (current, board) = (self.current, self.board.clone());
        let board_now = cards_json(&Self::board_cards(&project), &self.sessions);
        let id = self.create_session(self.agent, project.clone(), None, cx);
        let name = project.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let title = self.i18n.ta("orch-session", &[("name", name.into())]);
        if let Some(s) = self.session_mut(id) {
            s.role = "coordinator".into();
            s.title = title;
            s.level = moe_core::Level::Off;
        }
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
            None => self.send_system(id, instructions, "orchestrator", cx),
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
            if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
                c.cancel(a);
            }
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

    /// What the user asks on the board goes to the orchestrator, never straight onto the
    /// board: it knows the project better and decides the cards (board_add). A leading "!"
    /// marks it urgent; a busy orchestrator gets it as soon as its turn ends, urgent first.
    pub fn ask_orchestrator(&mut self, project: &Path, text: &str, cx: &mut Context<Self>) {
        let urgent = text.starts_with('!');
        let ask = text.trim_start_matches('!').trim();
        if ask.is_empty() {
            return;
        }
        let msg = if urgent { format!("URGENT: {ask}") } else { ask.to_string() };
        tracing::info!(project = %project.display(), urgent, "request for the orchestrator");
        match self.coordinator(project) {
            None => {
                self.spawn_coordinator(project.to_path_buf(), Some(&msg), cx);
            }
            Some(cid) if self.sessions.iter().any(|s| s.id == cid && !s.running && !s.connecting) => self.send_user(cid, msg, vec![], cx),
            Some(_) => self.notify_coordinator(project, format!("the user asks: {ask}"), urgent, cx),
        }
        self.board_changed(cx);
    }

    /// After any card change: repaint and let plugins (Backboard) sync.
    pub fn board_changed(&mut self, cx: &mut Context<Self>) {
        self.board_version += 1;
        cx.notify();
    }

    /// Moves a card from the UI or a tool, then reacts (gates, notes, plugins).
    pub fn move_card(&mut self, id: i64, lane: &str, epoch: Option<i64>, note: Option<&str>, cx: &mut Context<Self>) -> Result<Card, String> {
        let before = store::with("card", |db| db.card(id)).ok_or("no such card")?;
        let card = store::with("move card", |db| db.move_card(id, lane, epoch, note)).ok_or("move refused (stale lease epoch or bad lane)")?;
        let project = PathBuf::from(&card.project);
        if lane == "validating" {
            self.run_card_gates(card.clone(), cx);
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

    fn gates_done(&mut self, id: i64, ok: bool, out: &str, cx: &mut Context<Self>) {
        store::with("gate log", |db| db.log(id, "gate", &format!("{} {}", if ok { "pass" } else { "FAIL" }, short(out, 2000))));
        let Some(card) = store::with("card", |db| db.card(id)) else { return };
        if card.lane != "validating" {
            return;
        }
        let lane = if ok { "ready" } else { "building" };
        let note = if ok { "gates passed".to_string() } else { format!("gates failed:\n{}", short(out, 1500)) };
        let _ = self.move_card(id, lane, None, Some(&note), cx);
        // CI failed: the worker that owns the branch fixes it.
        if !ok
            && let Some(wid) = card.session_key.as_ref().and_then(|k| self.sessions.iter().find(|s| &s.key == k)).filter(|s| !s.running).map(|s| s.id)
        {
            self.send_system(wid, format!("[moe] The gates failed on your branch. Fix it, then move the card to validating again (epoch {}).\n{}", card.lease_epoch, short(out, 3000)), "note", cx);
        }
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
                Ok(serde_json::to_string_pretty(&json!({"project": project, "wip": wip, "wip_limit": wip_limit(&project), "cards": cards_json(&cards, &self.sessions)})).unwrap_or_default())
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
                if caller_role == "worker" {
                    if caller_card != Some(id) {
                        return Err(format!("you are the worker of card #{}; you can only move your own card", caller_card.unwrap_or_default()));
                    }
                    if epoch.is_none() {
                        return Err("workers must pass their lease epoch".into());
                    }
                }
                let c = self.move_card(id, lane, epoch, a["note"].as_str(), cx)?;
                Ok(format!("card #{} is now in {}{}", c.id, c.lane, if c.lane == "validating" { "; Moe is running the gates" } else { "" }))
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
                let (dir, branch) = ensure_worktree(&project, id)?;
                let agent = a["agent"].as_str().and_then(AgentKind::from_code).or(caller.map(|c| c.agent)).unwrap_or(self.agent);
                let sid = self.create_session(agent, dir.clone(), from, cx);
                let skey = self.session_mut(sid).map(|s| s.key.clone()).unwrap_or_default();
                let epoch = store::with("lease", |db| db.lease(id, &skey, Some(&branch), Some(&dir.display().to_string()), LEASE)).ok_or("could not lease the card")?;
                if let Some(s) = self.session_mut(sid) {
                    s.role = "worker".into();
                    s.level = moe_core::Level::Off;
                    s.card_id = Some(id);
                    s.worktree = Some(dir.clone());
                    s.title = format!("#{id} {}", card.title);
                }
                let card = store::with("card", |db| db.card(id)).unwrap_or(card);
                self.send_system(sid, worker_prompt(&card, &dir, &branch, epoch, &brief), "worker", cx);
                self.board_changed(cx);
                tracing::info!(card = id, sid, %branch, epoch, "worker spawned");
                Ok(json!({"session_id": sid.to_string(), "card": id, "branch": branch, "worktree": dir, "epoch": epoch}).to_string())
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

    fn integrated(&mut self, id: i64, project: &Path, r: Result<String, String>, cx: &mut Context<Self>) {
        self.integrating = false;
        match r {
            Ok(out) => {
                store::with("gate log", |db| db.log(id, "gate", &format!("integrated: {}", short(&out, 1500))));
                let _ = self.move_card(id, "done", None, Some("merged and gates pass on the whole"), cx);
                if let Some(c) = store::with("card", |db| db.card(id)) {
                    store::with("release", |db| db.release(id));
                    if let Some(w) = c.worktree {
                        let _ = git(project, &["worktree", "remove", &w]);
                    }
                }
            }
            Err(e) => {
                store::with("gate log", |db| db.log(id, "gate", &format!("integration failed: {}", short(&e, 1500))));
                let _ = self.move_card(id, "building", None, Some(&format!("integration failed: {}", short(&e, 800))), cx);
            }
        }
        cx.notify();
    }

    /// Every minute: renew leases of workers that are active, expire silent ones.
    pub fn leases_tick(&mut self, cx: &mut Context<Self>) {
        for s in self.sessions.iter().filter(|s| s.role == "worker" && (s.running || s.connecting)) {
            if let Some(c) = s.card_id.and_then(|c| store::with("card", |db| db.card(c)))
                && c.session_key.as_deref() == Some(&s.key)
            {
                store::with("heartbeat", |db| db.heartbeat(c.id, c.lease_epoch, LEASE));
            }
        }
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

    /// Turn-end bookkeeping for workers and coordinators.
    pub fn orchestra_turn_end(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter().find(|s| s.id == sid) else { return };
        match s.role.as_str() {
            "coordinator" => self.flush_coordinator(sid, cx),
            "worker" => {
                let (key, tokens, last) = (s.key.clone(), s.t.usage.tokens, s.t.last_agent_text().unwrap_or_default());
                let Some(c) = s.card_id.and_then(|c| store::with("card", |db| db.card(c))) else { return };
                if c.session_key.as_deref() == Some(key.as_str()) {
                    store::with("heartbeat", |db| db.heartbeat(c.id, c.lease_epoch, LEASE));
                    store::with("spent", |db| db.add_spent(c.id, tokens as i64 - c.spent_tokens));
                }
                self.notify_coordinator(&PathBuf::from(&c.project), format!("worker of card #{} \"{}\" ended a turn (card in {}): {}", c.id, c.title, c.lane, short(&last, 500)), false, cx);
                self.board_changed(cx);
            }
            _ => {}
        }
    }
}

/// Merges `branch` into the project's checked-out branch and runs the gates on the
/// result. Refuses on a dirty checkout; undoes the merge when it conflicts or fails.
fn integrate_branch(project: &Path, branch: &str) -> Result<String, String> {
    if !git(project, &["status", "--porcelain"])?.is_empty() {
        return Err("the project checkout has uncommitted changes; commit or stash them first, Moe will not merge over them".into());
    }
    let head = git(project, &["rev-parse", "HEAD"])?;
    if let Err(e) = git(project, &["merge", "--no-ff", "--no-edit", branch]) {
        let _ = git(project, &["merge", "--abort"]);
        return Err(format!("merge conflict: {e}"));
    }
    let (ok, out) = run_gates(project);
    if !ok {
        // The checkout was clean before the merge, so this only drops the merge commit.
        let _ = git(project, &["reset", "--hard", &head]);
        return Err(format!("gates failed after the merge (merge undone):\n{out}"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gates_follow_the_build_tool() {
        let d = std::env::temp_dir().join(format!("moe-gates-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(gates_cmd(&d), None);
        std::fs::write(d.join("package.json"), r#"{"scripts":{"test":"vitest"}}"#).unwrap();
        assert_eq!(gates_cmd(&d).as_deref(), Some("npm test"));
        std::fs::write(d.join("Cargo.toml"), "").unwrap();
        assert!(gates_cmd(&d).unwrap().starts_with("cargo build"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn worktrees_live_outside_the_repo_per_card() {
        let a = worktree_dir(Path::new("/x/moe"), 3);
        assert!(a.ends_with("card-3"));
        assert!(!a.starts_with("/x/moe"));
        assert_ne!(a, worktree_dir(Path::new("/y/moe"), 3));
    }
}

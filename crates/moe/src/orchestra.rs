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

/// The branch workers start from and integration merges into (asked once, then kept).
pub fn base_branch(project: &Path) -> Option<String> {
    store::with("base branch", |db| db.setting(&format!("base:{}", project_key(project)))).flatten().filter(|b| !b.is_empty())
}

pub fn set_base_branch(project: &Path, branch: &str) {
    tracing::info!(project = %project.display(), branch, "base branch set");
    store::with("base branch", |db| db.set_setting(&format!("base:{}", project_key(project)), branch));
}

pub fn set_wip_limit(project: &Path, n: i64) {
    tracing::info!(project = %project.display(), n, "worker limit set");
    store::with("wip limit", |db| db.set_setting(&format!("wip:{}", project_key(project)), &n.to_string()));
}
/// A per-project orchestrator choice: `orch_agent`, `orch_model`, `worker_agent` or `worker_model`.
pub fn project_pick(project: &Path, what: &str) -> Option<String> {
    store::with("project pick", |db| db.setting(&format!("{what}:{}", project_key(project)))).flatten().filter(|v| !v.is_empty())
}

/// Sets (or, with None, clears back to the default) a per-project orchestrator choice.
pub fn set_project_pick(project: &Path, what: &str, value: Option<&str>) {
    tracing::info!(project = %project.display(), what, ?value, "orchestrator choice set");
    store::with("project pick", |db| db.set_setting(&format!("{what}:{}", project_key(project)), value.unwrap_or("")));
}

/// A global default role choice: `orch_agent`, `orch_model`, `worker_agent` or `worker_model`.
pub fn global_pick(what: &str) -> Option<String> {
    store::with("global pick", |db| db.setting(&format!("role:{what}"))).flatten().filter(|v| !v.is_empty())
}

/// Sets (or, with None, clears) a global default role choice.
pub fn set_global_pick(what: &str, value: Option<&str>) {
    tracing::info!(what, ?value, "global role choice set");
    store::with("global pick", |db| db.set_setting(&format!("role:{what}"), value.unwrap_or("")));
}

/// Effective choice for `project`: per-project override if set, else global role default.
pub fn effective_pick(project: &Path, what: &str) -> Option<String> {
    project_pick(project, what).or_else(|| global_pick(what))
}

pub const LEASE: Duration = Duration::from_secs(30 * 60);
/// An idle agent (no turn running) is stopped after this; its session resumes it later.
pub const AGENT_TTL: Duration = Duration::from_secs(30 * 60);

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

/// A folder inside Moe's worker worktrees root: it belongs to its origin project, so it is never
/// a project of its own nor gets an orchestrator. The user's own git worktrees live elsewhere.
pub fn is_worker_worktree(p: &Path) -> bool {
    p.starts_with(moe_db::data_dir().join("worktrees"))
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// A worktree on `moe/card-<id>` for the card (reused on a retry); the bool says it was just created.
fn ensure_worktree(project: &Path, card: i64, base: &str) -> Result<(PathBuf, String, bool), String> {
    let dir = worktree_dir(project, card);
    let branch = format!("moe/card-{card}");
    if dir.join(".git").exists() {
        link_sibling_deps(project, &dir);
        return Ok((dir, branch, false));
    }
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let d = dir.display().to_string();
    let made = if git(project, &["rev-parse", "--verify", "--quiet", &branch]).is_ok() {
        git(project, &["worktree", "add", &d, &branch])
    } else {
        git(project, &["worktree", "add", "-b", &branch, &d, base])
    };
    made?;
    link_sibling_deps(project, &dir);
    tracing::info!(card, dir = %dir.display(), %branch, "worker worktree created");
    Ok((dir, branch, true))
}

/// Symlinks sibling dependencies (such as `../lib.core`) next to the worker's worktree
/// so relative path dependencies resolve identically to the main checkout (card #18).
fn link_sibling_deps(project: &Path, worktree: &Path) {
    let (Some(proj_parent), Some(wt_parent)) = (project.parent(), worktree.parent()) else { return };
    let own_name = project.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let mut manifests: Vec<(usize, PathBuf)> = vec![(0, project.join("Cargo.toml")), (0, project.join("package.json"))];
    if let Ok(rd) = std::fs::read_dir(project) {
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_dir() || entry.file_name().to_str().is_some_and(|n| n.starts_with('.') || n == "target" || n == "node_modules") {
                continue;
            }
            manifests.push((1, p.join("Cargo.toml")));
            manifests.push((1, p.join("package.json")));
            if let Ok(sub) = std::fs::read_dir(&p) {
                for s in sub.flatten() {
                    let sp = s.path();
                    if sp.is_dir() {
                        manifests.push((2, sp.join("Cargo.toml")));
                        manifests.push((2, sp.join("package.json")));
                    }
                }
            }
        }
    }
    let mut siblings = std::collections::BTreeSet::new();
    for (depth, path) in manifests {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let needle = "../".repeat(depth + 1);
        for token in text.split(['"', '\'']) {
            let raw = token.strip_prefix("file:").unwrap_or(token);
            if let Some(rest) = raw.strip_prefix(&needle)
                && !rest.starts_with("../")
                && let Some(sib) = rest.split('/').next()
                && !sib.is_empty()
                && sib != "."
                && sib != ".."
                && sib != own_name
                && !sib.starts_with("card-")
            {
                siblings.insert(sib.to_string());
            }
        }
    }
    for sib in siblings {
        let src = proj_parent.join(&sib);
        let dst = wt_parent.join(&sib);
        if src.is_dir() && !dst.exists() && dst.symlink_metadata().is_err() {
            match std::os::unix::fs::symlink(&src, &dst) {
                Ok(()) => tracing::info!(sibling = %sib, src = %src.display(), dst = %dst.display(), "linked sibling dependency for worker worktree"),
                Err(e) => tracing::warn!(sibling = %sib, error = %e, "could not symlink sibling dependency"),
            }
        }
    }
}

/// A project's worktree scripts, from the `.moe/worktree.toml` it commits (ADR 0013).
#[derive(Debug, Default, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorktreeScripts {
    /// Runs once when a worker worktree is created; replaces the cargo `clone_target` default.
    pub setup: Option<String>,
    /// Optional command the worker/user can start (a dev server).
    pub run: Option<String>,
    /// Runs before the worktree is removed.
    pub archive: Option<String>,
    /// The project's gates, replacing the command guessed from its build files.
    pub gates: Option<String>,
    /// Seconds each script may take (default 600).
    pub timeout: Option<u64>,
}

/// The scripts of the worktree `dir`; None when there is no file, or when it does not parse (logged).
pub fn worktree_scripts(dir: &Path) -> Option<WorktreeScripts> {
    let text = std::fs::read_to_string(dir.join(".moe/worktree.toml")).ok()?;
    match toml::from_str(&text) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(dir = %dir.display(), error = %e, ".moe/worktree.toml is invalid; using the defaults");
            None
        }
    }
}

/// `/bin/sh -c <script>` in the worktree, with the MOE_* variables.
fn script_command(script: &str, project: &Path, dir: &Path, branch: &str, card: i64) -> std::process::Command {
    let mut c = std::process::Command::new("/bin/sh");
    c.arg("-c").arg(script).current_dir(dir).env("MOE_PROJECT", project).env("MOE_WORKTREE", dir).env("MOE_BRANCH", branch).env("MOE_CARD", card.to_string());
    c
}

/// Runs one script and logs its output; Err says why it failed (non-zero exit, timeout). Blocking.
fn run_script(kind: &str, script: &str, timeout: Option<u64>, project: &Path, dir: &Path, branch: &str, card: i64) -> Result<(), String> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    // Own process group, so a timeout can kill the grandchildren too (cp, sleep) that hold the pipes.
    let mut child = script_command(script, project, dir, branch, card).process_group(0).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().map_err(|e| format!("{kind} script did not start: {e}"))?;
    // Drained on threads so a chatty script can't fill the pipe and stall.
    let drain = |r: Option<Box<dyn Read + Send>>| std::thread::spawn(move || r.map(|mut r| { let mut b = String::new(); let _ = r.read_to_string(&mut b); b }).unwrap_or_default());
    let (out, err) = (drain(child.stdout.take().map(|r| Box::new(r) as _)), drain(child.stderr.take().map(|r| Box::new(r) as _)));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout.unwrap_or(600));
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = std::process::Command::new("/bin/kill").args(["-KILL", "--", &format!("-{}", child.id())]).status();
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("{kind} script timed out after {}s", timeout.unwrap_or(600)));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(e) => break Err(format!("{kind} script: {e}")),
        }
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    tracing::info!(card, kind, stdout = %out.trim(), stderr = %err.trim(), "worktree script output");
    match status? {
        s if s.success() => Ok(()),
        s => Err(format!("{kind} script failed ({s}): {}", short(err.trim(), 400))),
    }
}

/// Prepares a new worker worktree: the project's setup script, else the cargo default (ADR 0011).
/// Blocking, off the UI thread. A failure is returned as a note for the card; the worker starts anyway.
/// The script runs only on a freshly `created` worktree: on a reused one (a respawn) it could overwrite
/// the worker's own build state. `clone_target` is idempotent, so the default still runs.
pub fn setup_worktree(project: &Path, dir: &Path, branch: &str, card: i64, created: bool) -> Option<String> {
    let Some(WorktreeScripts { setup: Some(script), timeout, .. }) = worktree_scripts(dir) else {
        clone_target(project, dir);
        return None;
    };
    if !created {
        tracing::info!(card, "worktree reused: setup script not run again");
        return None;
    }
    run_script("setup", &script, timeout, project, dir, branch, card).err().inspect(|e| tracing::warn!(card, error = %e, "worktree setup failed; the worker starts anyway"))
}

/// Runs the project's archive script, if any, before the worktree is removed. Blocking.
pub fn archive_worktree(project: &Path, dir: &Path, branch: &str, card: i64) {
    if let Some(WorktreeScripts { archive: Some(script), timeout, .. }) = worktree_scripts(dir)
        && let Err(e) = run_script("archive", &script, timeout, project, dir, branch, card)
    {
        tracing::warn!(card, error = %e, "worktree archive failed; removing the worktree anyway");
    }
}

/// Starts a new worker's target as an APFS clone of the project's own (ADR 0011): copy-on-write,
/// so it takes no space until rebuilt, and the dependencies come already compiled. The project's
/// path crates get the same artifact hash in every checkout (ADR 0008), so their fingerprints are
/// dropped and cargo rebuilds them from this worktree's sources. Blocking (a minute for a big
/// target): run it off the UI thread.
pub fn clone_target(project: &Path, dir: &Path) {
    let (src, dst) = (project.join("target"), dir.join("target"));
    if !dir.join("Cargo.toml").exists() || !src.is_dir() || dst.exists() {
        return;
    }
    // Without the names the clone could hand this worktree another checkout's crates: skip it.
    let Some(names) = path_packages(dir) else {
        tracing::warn!(dir = %dir.display(), "target not cloned: cargo metadata failed; the worker builds from scratch");
        return;
    };
    let started = std::time::Instant::now();
    // -c clonefile (copy-on-write), -p keeps mtimes, which cargo's freshness checks read.
    let ok = std::process::Command::new("/bin/cp").arg("-cRp").arg(&src).arg(&dst).status().is_ok_and(|s| s.success());
    if !ok {
        tracing::warn!(dir = %dir.display(), "target clone failed; the worker builds from scratch");
        let _ = std::fs::remove_dir_all(&dst);
        return;
    }
    let mut dropped = 0;
    // target/<profile>/.fingerprint and target/<triple>/<profile>/.fingerprint
    let profiles = std::fs::read_dir(&dst).into_iter().flatten().flatten().map(|e| e.path()).flat_map(|p| std::iter::once(p.clone()).chain(std::fs::read_dir(&p).into_iter().flatten().flatten().map(|e| e.path())));
    for fp in profiles.map(|p| p.join(".fingerprint")).filter(|p| p.is_dir()) {
        for e in std::fs::read_dir(&fp).into_iter().flatten().flatten() {
            if is_unit_of(&e.file_name().to_string_lossy(), &names) && std::fs::remove_dir_all(e.path()).is_ok() {
                dropped += 1;
            }
        }
    }
    tracing::info!(dir = %dir.display(), ms = started.elapsed().as_millis() as u64, dropped, "worker target cloned");
}

/// Names of the path packages of the cargo project in `dir`: its workspace members plus, workspace by
/// workspace, the members of every path dependency's workspace (e.g. a sibling checkout). Offline and
/// `--no-deps`, so nothing is downloaded; None if any of them fails.
fn path_packages(dir: &Path) -> Option<Vec<String>> {
    let (mut names, mut roots, mut todo) = (vec![], Vec::<PathBuf>::new(), vec![dir.to_path_buf()]);
    while let Some(d) = todo.pop() {
        if roots.iter().any(|r| d.starts_with(r)) {
            continue;
        }
        let out = std::process::Command::new("/bin/zsh").arg("-lc").arg("cargo metadata --format-version 1 --no-deps --offline").current_dir(&d).env("PATH", moe_acp::search_path()).output().ok().filter(|o| o.status.success())?;
        let v: Value = serde_json::from_slice(&out.stdout).ok()?;
        roots.push(PathBuf::from(v["workspace_root"].as_str()?));
        for p in v["packages"].as_array()? {
            names.extend(p["name"].as_str().map(str::to_string));
            todo.extend(p["dependencies"].as_array().into_iter().flatten().filter_map(|d| d["path"].as_str()).map(PathBuf::from));
        }
    }
    names.sort();
    names.dedup();
    Some(names)
}

/// A `.fingerprint` entry (`<package>-<16 hex>`) belongs to one of `names`.
fn is_unit_of(entry: &str, names: &[String]) -> bool {
    entry.rsplit_once('-').is_some_and(|(name, hash)| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && names.iter().any(|n| n == name))
}

/// The project's own checks, guessed from what it is built with.
pub fn gates_cmd(dir: &Path) -> Option<String> {
    if let Some(g) = worktree_scripts(dir).and_then(|s| s.gates) {
        return Some(g);
    }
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
    command.arg("-lc").arg(format!("{cmd} 2>&1")).current_dir(dir).env("PATH", moe_acp::search_path()).stdout(std::process::Stdio::piped());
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
                "worker": worker.map(|w| json!({"session_id": w.key, "status": w.status(), "agent": w.agent.code()})),
                "branch": c.branch, "attempts": c.attempts, "spent_tokens": c.spent_tokens, "budget_tokens": c.budget_tokens,
                "note": c.note, "external_id": c.external_id,
            })
        })
        .collect::<Vec<_>>())
}

pub fn coordinator_prompt(project: &Path, board: &Value) -> String {
    let wip = wip_limit(project);
    let base = base_branch(project).unwrap_or_else(|| "not set yet".into());
    let adrs = list_adrs(project);
    let adr_list = if adrs.is_empty() { "none yet".to_string() } else { adrs.iter().map(|(n, t, s, _)| format!("ADR {n:04} {t} ({s})")).collect::<Vec<_>>().join("; ") };
    format!(
        "You are Moe's orchestrator for the project at {path}: the main agent of this project. Your job is to get the user's requests done, with the fewest wasted moves. \
Moe's kanban lives in SQLite and is the source of truth: what a worker says counts only once the board shows it. You own the board: the user never adds cards, they ask you, and you turn requests into cards with board_add (one card per separable piece). Any work gets its card before you touch anything, including work you do yourself: board_move it to building when you start and to done with a note when you finish. Only a question you can just answer gets no card.

For every request:
1. Triage. Urgent (something is down, clients are affected, data is at risk) means you take it NOW, ahead of everything else; if it is small, fix it yourself instead of waiting for a worker. Otherwise order by value and effort.
2. Understand: read before deciding (in parallel, read-only). Read the ADRs in docs/adr first: they are the project's memory and accepted ones bind every change.
3. Plan: the contract of each piece. Every decision that is not obvious from the code (a contract, a data model, a trade-off, something ruled out) becomes an ADR with the adr tool: one decision each, with context, options and consequences. Never rewrite an old ADR; supersede it. Smaller notes go on the card with board_decide.
4. Impact: before changing something, find who uses it (references, callers, consumers of an API). Changes that others depend on go expand → migrate → contract (add the new, move the users, then remove the old), never big-bang. Lock today's behaviour in a characterization test before refactoring.
5. Execute: decide per card whether a worker is worth it, and say which in one line. Do it yourself when it is small (a few edits you would finish before its brief was written), urgent, needs this conversation's context, or touches files you or a worker already hold. spawn_worker when it is separable and big enough to run while you keep answering the user (one worker per card, in its own git worktree and branch from the base branch). Never block the user on a long task you could hand off, and never pay a worker's setup for a one-line change. Writing is single-threaded per area: never two workers on the same files. A worker sees nothing of this conversation: its brief must carry the goal, the files/area, the relevant ADRs, what done looks like and how to check it.
6. Verify: workers move their card to validating; Moe runs the project's gates, then a clean-context reviewer reads the diff against the card and the ADRs. Only then is a card ready. Read the diff yourself before telling the user something is done.
7. Integrate: integrate(card) merges ready cards into the base branch one at a time and runs the gates on the whole.

Base branch: {base}. Workers start from it and integrate merges into it. If it is not set, ask the user which branch the work starts from and merges into (suggest develop or main), then call set_base_branch. Whenever you are unsure about something the user should decide, ask; never guess.

ADRs so far: {adr_list}.

Rails Moe enforces: at most {wip} workers at once; workers cannot spawn workers; a worker that goes silent loses its card (lease) and it returns to the inbox; anything that needs a human goes to needs_you with one clear question.

Tools (Moe's sessions MCP): board_list, board_add, board_move, board_decide, adr, spawn_worker, integrate, set_base_branch, plus get_session/send_message to talk to workers.
Moe writes to you with lines starting with [moe] when a card moves, a worker ends a turn, gates pass or fail, or a review comes back. Answer by acting with the tools, then end your turn with a one- or two-line status.

The board now:
{board}",
        path = project.display(),
        board = serde_json::to_string_pretty(board).unwrap_or_default()
    )
}

fn worker_prompt(card: &Card, dir: &Path, branch: &str, epoch: i64, brief: &str) -> String {
    let cargo = if dir.join("Cargo.toml").exists() && let Some(s) = sccache() {
        format!("\n- Run cargo with RUSTC_WRAPPER={} so compiled crates are shared with the other checkouts. Your target/ started as a copy-on-write clone of the project's (ADR 0011): keep it, and never point CARGO_TARGET_DIR at another checkout's target: same-named crates overwrite each other there.", s.display())
    } else {
        String::new()
    };
    let run = worktree_scripts(dir).and_then(|w| w.run).map(|r| format!("\n- This project's run command (dev server etc.): `{r}`; start it with run_in_terminal when you need it running.")).unwrap_or_default();
    format!(
        "You are a Moe worker on card #{id} \"{title}\". You work only in your own git worktree {dir} on branch {branch}; do not touch other checkouts.

Brief from the orchestrator:
{brief}

How to work:
- Read docs/adr first. Accepted ADRs bind your change. If your work needs a decision that is not there, or would contradict one, stop: board_move to needs_you with the question as the note.
- Impact before change: find every caller of what you change and fix them in the same change. Lock today's behaviour in a characterization test before refactoring. A change others depend on goes expand → migrate → contract.
- Only this card. Never call spawn_worker or start_session.
- Moe already mirrors this card to Backboard and keeps the task in sync. Do not call Backboard's add_task or update_task for it, whatever other instructions say about starting work there.
- Commit your work on your branch with clear messages.
- When it is done and your own checks pass, call board_move with card={id}, lane=\"validating\", epoch={epoch}, and a note saying what changed and what you verified. Moe then runs the project's gates and a clean-context reviewer reads your diff.
- Your lease epoch is {epoch}; Moe refuses moves with an older one (you lost the card).{cargo}{run}",
        id = card.id,
        title = card.title,
        dir = dir.display(),
    )
}

fn reviewer_prompt(card: &Card, base: &str, epoch: i64) -> String {
    format!(
        "You are a clean-context reviewer for Moe card #{id} \"{title}\". You have not seen how it was built, on purpose.

The card:
{spec}

Review the change on this branch: run `git diff {base}...HEAD` and `git log {base}..HEAD --oneline`, and read docs/adr. Do not edit files. Moe mirrors this card to Backboard itself: do not call Backboard's add_task or update_task for it.
Check: does it do what the card asks, nothing more; does it respect the accepted ADRs; are callers of anything changed updated; is behaviour that changed covered by a test; anything risky (data loss, security, breaking an API consumer).
Then call board_move with card={id}, epoch={epoch} and either lane=\"ready\" with a one-line verdict, or lane=\"building\" with the concrete problems (file:line, what is wrong, what would fix it) as the note. Keep the note short; only real problems.",
        id = card.id,
        title = card.title,
        spec = if card.spec.is_empty() { card.title.clone() } else { card.spec.clone() },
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

    fn integrated(&mut self, id: i64, project: &Path, r: Result<String, String>, cx: &mut Context<Self>) {
        self.integrating = false;
        match r {
            Ok(out) => {
                store::with("gate log", |db| db.log(id, "gate", &format!("integrated: {}", short(&out, 1500))));
                let _ = self.move_card(id, "done", None, Some("merged and gates pass on the whole"), cx);
                if let Some(c) = store::with("card", |db| db.card(id)) {
                    store::with("release", |db| db.release(id));
                    if let Some(w) = c.worktree {
                        let (p, br) = (project.to_path_buf(), c.branch.clone().unwrap_or_default());
                        cx.background_executor().spawn(async move {
                            archive_worktree(&p, Path::new(&w), &br, id);
                            let _ = git(&p, &["worktree", "remove", &w]);
                        }).detach();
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
        if any_scheduled {
            cx.notify();
        }
        for s in self.sessions.iter().filter(|s| s.role == "worker" && (s.running || s.connecting)) {
            if let Some(c) = s.card_id.and_then(|c| store::with("card", |db| db.card(c)))
                && c.session_key.as_deref() == Some(&s.key)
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

    /// A worker whose card waits in `needs_you` starts a new turn: the card goes back to
    /// `building` (and the coordinator hears it through `move_card`).
    pub fn worker_resumed(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter().find(|s| s.id == sid && s.role == "worker") else { return };
        let Some(c) = s.card_id.and_then(|c| store::with("card", |db| db.card(c))) else { return };
        if c.lane == "needs_you" && c.session_key.as_deref() == Some(s.key.as_str()) {
            tracing::info!(sid, card = c.id, "worker resumed; card back to building");
            let _ = self.move_card(c.id, "building", None, Some("o worker retomou"), cx);
        }
    }

    /// Turn-end bookkeeping for workers and coordinators.
    pub fn orchestra_turn_end(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter().find(|s| s.id == sid) else { return };
        match s.role.as_str() {
            "coordinator" => self.flush_coordinator(sid, cx),
            // A reviewer is done once its card left validating: stop and archive it.
            "reviewer" => {
                let gone = s.card_id.and_then(|c| store::with("card", |db| db.card(c))).is_none_or(|c| c.lane != "validating");
                if gone && let Some(s) = self.session_mut(sid) {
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
                self.board_changed(cx);
            }
            _ => {}
        }
    }
}

// ---- ADRs (docs/adr, MADR): the project's decision log, in the repo ----------------

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').chars().take(60).collect()
}

/// (number, title, status, file) of each ADR in `docs/adr`.
pub fn list_adrs(project: &Path) -> Vec<(u32, String, String, PathBuf)> {
    let dir = project.join("docs/adr");
    let mut out: Vec<_> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_string_lossy().into_owned();
            let n: u32 = name.split('-').next()?.parse().ok()?;
            let text = std::fs::read_to_string(&path).ok()?;
            let title = text.lines().find_map(|l| l.strip_prefix("# ")).unwrap_or(&name).to_string();
            let status = text.lines().find_map(|l| l.strip_prefix("Status:").or_else(|| l.strip_prefix("- Status:"))).unwrap_or("accepted").trim().to_string();
            Some((n, title, status, path))
        })
        .collect();
    out.sort_by_key(|a| a.0);
    out
}

/// Writes the next ADR (MADR layout); a superseded one is marked, never rewritten.
/// Returns its path. Commits just these files when the checkout is on the base branch.
fn write_adr(project: &Path, a: &Value) -> Result<(PathBuf, bool), String> {
    let title = a["title"].as_str().filter(|t| !t.trim().is_empty()).ok_or("title is required")?.trim();
    let decision = a["decision"].as_str().ok_or("decision is required")?;
    let existing = list_adrs(project);
    let n = existing.last().map_or(1, |l| l.0 + 1);
    let dir = project.join("docs/adr");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{n:04}-{}.md", slug(title)));
    let opt = |k: &str| a[k].as_str().filter(|s| !s.trim().is_empty());
    let mut md = format!("# {title}\n\nStatus: {}\nDate: {}\n", opt("status").unwrap_or("accepted"), today());
    if let Some(s) = a["supersedes"].as_u64() {
        md.push_str(&format!("Supersedes: ADR {s:04}\n"));
    }
    if let Some(c) = a["card"].as_i64() {
        md.push_str(&format!("Card: #{c}\n"));
    }
    md.push_str(&format!("\n## Context\n\n{}\n\n## Decision\n\n{decision}\n", opt("context").unwrap_or("(not given)")));
    if let Some(o) = opt("options") {
        md.push_str(&format!("\n## Options considered\n\n{o}\n"));
    }
    md.push_str(&format!("\n## Consequences\n\n{}\n", opt("consequences").unwrap_or("(not given)")));
    std::fs::write(&file, md).map_err(|e| e.to_string())?;
    let mut touched = vec![file.clone()];
    if let Some(s) = a["supersedes"].as_u64()
        && let Some((_, _, _, old)) = existing.iter().find(|e| u64::from(e.0) == s)
        && let Ok(text) = std::fs::read_to_string(old)
    {
        let name = file.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let marked = text.lines().map(|l| if l.starts_with("Status:") { format!("Status: superseded by [ADR {n:04}]({name})") } else { l.to_string() }).collect::<Vec<_>>().join("\n") + "\n";
        let _ = std::fs::write(old, marked);
        touched.push(old.clone());
    }
    tracing::info!(project = %project.display(), n, file = %file.display(), "ADR written");
    // Commit only the ADR files, and only on the base branch: never someone else's work.
    let on_base = base_branch(project).is_none_or(|b| git(project, &["symbolic-ref", "--short", "HEAD"]).is_ok_and(|c| c == b));
    let committed = on_base && {
        let paths: Vec<String> = touched.iter().map(|p| p.display().to_string()).collect();
        let mut args = vec!["add", "--"];
        args.extend(paths.iter().map(String::as_str));
        let msg = format!("docs(adr): {n:04} {title}");
        git(project, &args).is_ok() && {
            let mut c = vec!["commit", "-m", msg.as_str(), "--"];
            c.extend(paths.iter().map(String::as_str));
            git(project, &c).is_ok()
        }
    };
    Ok((file, committed))
}

fn today() -> String {
    std::process::Command::new("date").arg("+%Y-%m-%d").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// Merges `branch` into the project's checked-out branch and runs the gates on the
/// result. Refuses on a dirty checkout; undoes the merge when it conflicts or fails.
fn integrate_branch(project: &Path, branch: &str) -> Result<String, String> {
    if let Some(base) = base_branch(project) {
        let current = git(project, &["symbolic-ref", "--short", "HEAD"]).unwrap_or_default();
        if current != base {
            return Err(format!("the project checkout is on {current}, not on the base branch {base}; Moe will not merge elsewhere or switch your checkout. Ask the user to switch to {base} (or change the base branch)"));
        }
    }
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

    #[test]
    fn fingerprint_entries_match_path_packages() {
        let names = vec!["moe".to_string(), "moe-core".to_string()];
        assert!(is_unit_of("moe-00a47b66e756ebd5", &names));
        assert!(is_unit_of("moe-core-0b129a3137175bb3", &names));
        assert!(!is_unit_of("moe-acp-0b129a3137175bb3", &names));
        assert!(!is_unit_of("serde-0b129a3137175bb3", &names));
        assert!(!is_unit_of("moe-core", &names));
    }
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
    fn adrs_number_up_and_supersede_without_rewriting() {
        let d = std::env::temp_dir().join(format!("moe-adr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (a1, _) = write_adr(&d, &json!({"title": "Store links in D1, not KV!", "decision": "Use D1."})).unwrap();
        assert!(a1.ends_with("docs/adr/0001-store-links-in-d1-not-kv.md"));
        let (a2, _) = write_adr(&d, &json!({"title": "Move links to Postgres", "decision": "Use Postgres.", "supersedes": 1})).unwrap();
        assert!(a2.file_name().unwrap().to_string_lossy().starts_with("0002-"));
        let old = std::fs::read_to_string(&a1).unwrap();
        assert!(old.contains("Status: superseded by [ADR 0002]"), "{old}");
        assert!(old.contains("Use D1."), "the old decision stays as written");
        let list = list_adrs(&d);
        assert_eq!(list.iter().map(|a| a.0).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(list[1].2, "accepted");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn worktree_toml_parses_and_rejects_typos() {
        let s: WorktreeScripts = toml::from_str("setup = 'cp -cRp \"$MOE_PROJECT/target\" .'\narchive = 'true'\ntimeout = 5").unwrap();
        assert_eq!((s.setup.as_deref(), s.run, s.timeout), (Some("cp -cRp \"$MOE_PROJECT/target\" ."), None, Some(5)));
        assert_eq!(toml::from_str::<WorktreeScripts>("").unwrap(), WorktreeScripts::default());
        assert!(toml::from_str::<WorktreeScripts>("setpu = 'x'").is_err());
    }

    #[test]
    fn project_gates_override_the_guess() {
        let d = std::env::temp_dir().join(format!("moe-gates-override-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".moe")).unwrap();
        std::fs::write(d.join("Cargo.toml"), "").unwrap();
        assert!(gates_cmd(&d).unwrap().starts_with("cargo build"), "the guess without a gates key");
        std::fs::write(d.join(".moe/worktree.toml"), "gates = 'make check'").unwrap();
        assert_eq!(gates_cmd(&d).as_deref(), Some("make check"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn script_command_runs_in_the_worktree_with_moe_env() {
        let c = script_command("echo hi", Path::new("/p"), Path::new("/w"), "moe/card-3", 3);
        assert_eq!(c.get_program(), "/bin/sh");
        assert_eq!(c.get_args().collect::<Vec<_>>(), ["-c", "echo hi"]);
        assert_eq!(c.get_current_dir(), Some(Path::new("/w")));
        let env: std::collections::HashMap<_, _> = c.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.unwrap().to_string_lossy().into_owned())).collect();
        assert_eq!((env["MOE_PROJECT"].as_str(), env["MOE_WORKTREE"].as_str(), env["MOE_BRANCH"].as_str(), env["MOE_CARD"].as_str()), ("/p", "/w", "moe/card-3", "3"));
    }

    #[test]
    fn setup_and_archive_scripts_run_end_to_end_and_failures_are_reported() {
        let d = std::env::temp_dir().join(format!("moe-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".moe")).unwrap();
        std::fs::write(d.join(".moe/worktree.toml"), "setup = 'echo \"$MOE_CARD $MOE_BRANCH\" > setup.marker'\narchive = 'touch archive.marker'").unwrap();
        assert_eq!(setup_worktree(Path::new("/nonexistent"), &d, "moe/card-7", 7, true), None);
        assert_eq!(std::fs::read_to_string(d.join("setup.marker")).unwrap().trim(), "7 moe/card-7");
        std::fs::remove_file(d.join("setup.marker")).unwrap();
        assert_eq!(setup_worktree(Path::new("/nonexistent"), &d, "moe/card-7", 7, false), None);
        assert!(!d.join("setup.marker").exists(), "a reused worktree does not run setup again");
        archive_worktree(Path::new("/nonexistent"), &d, "moe/card-7", 7);
        assert!(d.join("archive.marker").exists());
        std::fs::write(d.join(".moe/worktree.toml"), "setup = 'echo boom >&2; exit 3'").unwrap();
        assert!(setup_worktree(Path::new("/x"), &d, "b", 1, true).unwrap().contains("boom"));
        std::fs::write(d.join(".moe/worktree.toml"), "setup = 'sleep 5'\ntimeout = 1").unwrap();
        let t = std::time::Instant::now();
        assert!(setup_worktree(Path::new("/x"), &d, "b", 1, true).unwrap().contains("timed out"));
        assert!(t.elapsed().as_secs() < 3, "the grandchild sleep must die with the script");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn brief_mentions_the_run_command_only_when_set() {
        let d = std::env::temp_dir().join(format!("moe-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".moe")).unwrap();
        let card = Card::default();
        assert!(!worker_prompt(&card, &d, "b", 1, "x").contains("run command"));
        std::fs::write(d.join(".moe/worktree.toml"), "run = 'npm run dev'").unwrap();
        assert!(worker_prompt(&card, &d, "b", 1, "x").contains("run command (dev server etc.): `npm run dev`"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn worktrees_live_outside_the_repo_per_card() {
        let a = worktree_dir(Path::new("/x/moe"), 3);
        assert!(a.ends_with("card-3"));
        assert!(!a.starts_with("/x/moe"));
        assert_ne!(a, worktree_dir(Path::new("/y/moe"), 3));
    }

    #[test]
    fn only_folders_in_the_worktrees_root_are_worker_worktrees() {
        assert!(is_worker_worktree(&worktree_dir(Path::new("/x/moe"), 2)));
        assert!(is_worker_worktree(&worktree_dir(Path::new("/x/moe"), 2).join("crates")));
        assert!(!is_worker_worktree(Path::new("/Users/me/git/moe")));
        // The user's own git worktree, and a look-alike name next to the root.
        assert!(!is_worker_worktree(Path::new("/Users/me/git/moe-wt/card-2")));
        assert!(!is_worker_worktree(&moe_db::data_dir().join("worktrees-old/card-2")));
    }

    #[test]
    fn link_sibling_deps_symlinks_referenced_siblings() {
        let root = std::env::temp_dir().join(format!("moe-sib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("repos/app.web");
        let sib1 = root.join("repos/lib.core");
        let sib2 = root.join("repos/shared-ui");
        let wt = root.join("worktrees/app.web-1234/card-18");
        std::fs::create_dir_all(proj.join("crates/cli")).unwrap();
        std::fs::create_dir_all(&sib1).unwrap();
        std::fs::create_dir_all(&sib2).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[dependencies]\nlib-core = { path = \"../lib.core\" }\n").unwrap();
        std::fs::write(proj.join("crates/cli/Cargo.toml"), "[dependencies]\nshared = { path = \"../../../shared-ui/pkg\" }\n").unwrap();

        link_sibling_deps(&proj, &wt);

        assert_eq!(std::fs::read_link(wt.parent().unwrap().join("lib.core")).unwrap(), sib1);
        assert_eq!(std::fs::read_link(wt.parent().unwrap().join("shared-ui")).unwrap(), sib2);
        let _ = std::fs::remove_dir_all(&root);
    }
}

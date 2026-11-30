//! Competitive multi-worktree Arena mode: spawns 2+ independent agent sessions in
//! parallel worktrees for the same task, runs project gates on each finished solution,
//! compares diffs/metrics side-by-side, integrates the winning branch cleanly, and
//! deletes all losing worktrees and temporary branches.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::Context;
use moe_acp::AgentKind;

use crate::app::Moe;
use crate::store;
use super::{
    base_branch, ensure_named_worktree, git, integrate_branch, named_worktree_dir, project_key,
    remove_worktree_and_branch, run_gates, setup_worktree, short,
};

static DIFF_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArenaContestant {
    pub label: String,
    pub agent: AgentKind,
    pub model: Option<String>,
}

/// Default pair of distinct agents for a 1-click Arena launch.
pub fn default_contestants(primary: AgentKind) -> Vec<ArenaContestant> {
    let secondary = if primary == AgentKind::Claude { AgentKind::Codex } else { AgentKind::Claude };
    vec![
        ArenaContestant { label: primary.name().to_string(), agent: primary, model: None },
        ArenaContestant { label: secondary.name().to_string(), agent: secondary, model: None },
    ]
}

fn read_project_memory_block(dir: &Path) -> String {
    let Ok(raw) = std::fs::read_to_string(dir.join(".moe").join("memory.md")) else {
        return String::new();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let body: String = trimmed.chars().take(4_000).collect();
    format!("\n\nProject memory (.moe/memory.md):\n{body}")
}

/// Builds the prompt sent to an Arena contestant inside its isolated worktree.
pub fn arena_prompt(prompt: &str, dir: &Path, branch: &str, label: &str) -> String {
    let mem = read_project_memory_block(dir);
    format!(
        "You are Arena contestant \"{label}\", competing in an isolated git worktree.\n\
         Worktree folder: {dir}\n\
         Branch: {branch}\n\
         Rules:\n\
         - Edit files inside THIS worktree folder only.\n\
         - Run relevant builds/tests to verify your solution.\n\
         - Commit your changes cleanly on branch `{branch}` when finished (never push).\n\n\
         Task:\n{prompt}{mem}",
        dir = dir.display()
    )
}

fn run_git_with_index(cwd: &Path, args: &[&str], idx: &Path) -> Result<String, String> {
    let mut cmd = Command::new("git");
    crate::platform::configure_background_command(&mut cmd);
    let out = cmd
        .arg("-C")
        .arg(cwd)
        .args(args)
        .env("GIT_INDEX_FILE", idx)
        .env("PATH", moe_acp::search_path())
        .output()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Unified diff between `base` and the contestant's `worktree`/`branch` (including
/// uncommitted and untracked non-ignored files without mutating `.git/index`).
pub fn branch_diff(project: &Path, base: &str, worktree: &Path, branch: &str) -> Result<String, String> {
    if worktree.is_dir() && worktree.join(".git").exists() {
        let seq = DIFF_SEQ.fetch_add(1, Ordering::Relaxed);
        let idx = std::env::temp_dir().join(format!("moe-arena-idx-{}-{seq}.idx", std::process::id()));
        let _ = std::fs::remove_file(&idx);
        let res = (|| -> Result<String, String> {
            run_git_with_index(worktree, &["-c", "core.autocrlf=false", "add", "-A"], &idx)?;
            let tree = run_git_with_index(worktree, &["write-tree"], &idx)?;
            git(worktree, &["diff", "--no-color", base, &tree])
        })();
        let _ = std::fs::remove_file(&idx);
        return res;
    }
    git(project, &["diff", "--no-color", &format!("{base}..{branch}")])
}

fn commit_dirty_worktree(dir: &Path, msg: &str) -> Result<(), String> {
    if !dir.is_dir() || git(dir, &["status", "--porcelain"])?.is_empty() {
        return Ok(());
    }
    git(dir, &["add", "-A"])?;
    git(
        dir,
        &["-c", "user.name=Moe", "-c", "user.email=moe@local", "-c", "commit.gpgsign=false", "commit", "-m", msg],
    )?;
    Ok(())
}

impl Moe {
    /// Launches an Arena run with 2+ contestants in separate git worktrees for `project`.
    pub fn start_arena(
        &mut self,
        project: PathBuf,
        prompt: String,
        contestants: Vec<ArenaContestant>,
        card_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> Result<i64, String> {
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() {
            return Err("arena prompt is required".into());
        }
        if contestants.len() < 2 {
            return Err("select at least 2 contestants for Arena".into());
        }
        if git(&project, &["rev-parse", "--is-inside-work-tree"]).is_err() {
            return Err("Arena requires a Git repository".into());
        }
        let base = base_branch(&project)
            .or_else(|| git(&project, &["symbolic-ref", "--short", "HEAD"]).ok())
            .filter(|b| !b.is_empty())
            .ok_or("could not determine a base branch (HEAD detached or unborn)")?;

        let key = project_key(&project);
        let run_id = store::with("create arena run", |db| db.create_arena_run(&key, &prompt, &base, card_id))
            .ok_or("could not persist arena run")?;

        let prev_cur = self.current;
        let prev_board = self.board.clone();

        for (idx, contestant) in contestants.into_iter().enumerate() {
            let n = idx + 1;
            let slug = format!("arena-{run_id}-{n}");
            let branch = format!("moe/arena-{run_id}-{n}");
            let dir = named_worktree_dir(&project, &slug);
            let sid = self.create_session(contestant.agent, dir.clone(), None, cx);
            let skey = self.session_mut(sid).map(|s| s.key.clone()).unwrap_or_default();
            if let Some(s) = self.session_mut(sid) {
                s.role = "arena".into();
                s.level = moe_core::Level::Off;
                s.card_id = card_id;
                s.branch_name = Some(branch.clone());
                s.worktree = Some(dir.clone());
                s.title = format!("Arena #{run_id} · {}", contestant.label);
                if contestant.model.is_some() {
                    s.model.clone_from(&contestant.model);
                }
            }
            self.save(sid);

            let entry_id = store::with("add arena entry", |db| {
                db.add_arena_entry(
                    run_id,
                    &contestant.label,
                    contestant.agent.code(),
                    contestant.model.as_deref(),
                    &skey,
                    &branch,
                    &dir.display().to_string(),
                )
            });

            let sys_prompt = arena_prompt(&prompt, &dir, &branch, &contestant.label);
            let (proj, wdir, br, b_branch) = (project.clone(), dir, branch, base.clone());
            let setup_card = card_id.unwrap_or(run_id);
            cx.spawn(async move |this, cx| {
                let r = cx
                    .background_executor()
                    .spawn(async move {
                        ensure_named_worktree(&proj, &slug, &br, &b_branch).map(|(_, _, created)| {
                            let warn = setup_worktree(&proj, &wdir, &br, setup_card, created);
                            (created, warn)
                        })
                    })
                    .await;
                let _ = this.update(cx, |this, cx| match r {
                    Ok((_, _)) => this.send_system(sid, sys_prompt, "worker", cx),
                    Err(e) => {
                        if let Some(eid) = entry_id {
                            store::with("arena fail", |db| db.update_arena_entry(eid, "failed", Some(false), Some(&e), 0, None, 0));
                        }
                        if let Some(s) = this.session_mut(sid) {
                            s.failed = true;
                            s.archived = true;
                            this.save(sid);
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        self.current = prev_cur;
        self.board = prev_board;
        tracing::info!(run_id, %base, "arena run launched");
        cx.notify();
        Ok(run_id)
    }

    /// Collects metrics and triggers project gates after an Arena contestant finishes a turn.
    pub fn arena_turn_end(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some((skey, wt, tokens, cost, elapsed, failed, last_err)) = self.sessions.iter().find(|s| s.id == sid && s.role == "arena").map(|s| {
            let err = s
                .t
                .items
                .iter()
                .rev()
                .find_map(|it| match it {
                    moe_core::Item::Error { text } => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            (
                s.key.clone(),
                s.worktree.clone().unwrap_or_else(|| s.cwd.clone()),
                s.t.usage.tokens as i64,
                s.t.usage.cost.as_ref().map(|(v, _)| *v),
                s.t.usage.agent_secs as i64,
                s.failed,
                err,
            )
        }) else {
            return;
        };
        let Some(entry) = store::with("arena entry", |db| db.arena_entry_by_session(&skey)).flatten() else {
            return;
        };
        if !matches!(entry.status.as_str(), "running" | "validating") {
            return;
        }
        if let Some(s) = self.session_mut(sid) {
            crate::app::stop_agent(s);
            s.client = None;
            s.acp_id = None;
            s.archived = true;
            self.save(sid);
        }
        if failed {
            let msg = if last_err.is_empty() { "turn failed".into() } else { short(&last_err, 2_000) };
            store::with("arena update", |db| db.update_arena_entry(entry.id, "failed", Some(false), Some(&msg), tokens, cost, elapsed));
            cx.notify();
            return;
        }
        store::with("arena validating", |db| db.update_arena_entry(entry.id, "validating", None, None, tokens, cost, elapsed));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (ok, out) = cx.background_executor().spawn(async move { run_gates(&wt) }).await;
            let status = if ok { "done" } else { "failed" };
            let trimmed = short(&out, 4_000);
            store::with("arena gated", |db| db.update_arena_entry(entry.id, status, Some(ok), Some(&trimmed), tokens, cost, elapsed));
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn stop_arena_sessions(&mut self, entries: &[moe_db::ArenaEntry]) {
        let keys: std::collections::HashSet<&str> = entries.iter().map(|e| e.session_key.as_str()).collect();
        let mut to_save = vec![];
        for s in &mut self.sessions {
            if keys.contains(s.key.as_str()) {
                if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
                    c.cancel(a);
                }
                crate::app::stop_agent(s);
                s.client = None;
                s.acp_id = None;
                s.running = false;
                s.archived = true;
                to_save.push(s.id);
            }
        }
        for sid in to_save {
            self.save(sid);
        }
    }

    /// Merges the winning Arena contestant's branch into the project checkout (verifying gates)
    /// and cleans up all Arena worktrees and temporary branches.
    pub fn accept_arena_winner(&mut self, run_id: i64, winner_id: i64, cx: &mut Context<Self>) {
        let Some(run) = store::with("arena run", |db| db.arena_run(run_id)).flatten() else { return };
        let entries = store::with("arena entries", |db| db.arena_entries(run_id)).unwrap_or_default();
        let Some(winner) = entries.iter().find(|e| e.id == winner_id).cloned() else { return };
        self.stop_arena_sessions(&entries);

        let project = PathBuf::from(&run.project);
        let (ok_title, err_title) = (self.i18n.t("arena-accepted"), self.i18n.t("arena-accept-failed"));
        let note_msg = format!("arena: {}", short(&run.prompt, 72));
        let entries_bg = entries.clone();
        let winner_bg = winner.clone();
        let proj_bg = project.clone();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    commit_dirty_worktree(Path::new(&winner_bg.worktree), &note_msg)?;
                    integrate_branch(&proj_bg, &winner_bg.branch)?;
                    for e in &entries_bg {
                        remove_worktree_and_branch(&proj_bg, Path::new(&e.worktree), &e.branch);
                    }
                    Ok::<(), String>(())
                })
                .await;
            let _ = this.update(cx, |this, cx| match res {
                Ok(()) => {
                    for e in &entries {
                        let st = if e.id == winner_id { "accepted" } else { "discarded" };
                        store::with("arena entry", |db| db.update_arena_entry(e.id, st, e.gate_passed, None, e.tokens, e.cost, e.elapsed_secs));
                    }
                    store::with("arena finish", |db| db.finish_arena_run(run_id, Some(winner_id), "completed"));
                    if let Some(cid) = run.card_id {
                        let _ = this.move_card(cid, "done", None, Some(&format!("Arena winner integrated: {}", winner.label)), cx);
                    }
                    this.panels.changes = None;
                    this.git_changes.remove(&project);
                    this.notify_arena("arena-ok", ok_title, Some(winner.label), moe_plugins::wit_ui::Color::Green, cx);
                    cx.notify();
                }
                Err(err) => {
                    this.notify_arena("arena-err", err_title, Some(err), moe_plugins::wit_ui::Color::Red, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn notify_arena(&mut self, id: &str, title: String, body: Option<String>, color: moe_plugins::wit_ui::Color, cx: &mut Context<Self>) {
        self.notify(
            id,
            moe_plugins::wit_ui::Notification {
                title,
                body,
                color,
                progress: moe_plugins::wit_ui::Progress::None,
                sticky: false,
                buttons: vec![],
            },
        );
        cx.notify();
    }

    /// Cancels/discards an Arena run and deletes all temporary worktrees and branches.
    pub fn discard_arena_run(&mut self, run_id: i64, cx: &mut Context<Self>) {
        let Some(run) = store::with("arena run", |db| db.arena_run(run_id)).flatten() else { return };
        let entries = store::with("arena entries", |db| db.arena_entries(run_id)).unwrap_or_default();
        self.stop_arena_sessions(&entries);

        for e in &entries {
            store::with("arena discard", |db| db.update_arena_entry(e.id, "discarded", e.gate_passed, None, e.tokens, e.cost, e.elapsed_secs));
        }
        store::with("arena finish", |db| db.finish_arena_run(run_id, None, "discarded"));

        let project = PathBuf::from(&run.project);
        cx.background_executor()
            .spawn(async move {
                for e in &entries {
                    remove_worktree_and_branch(&project, Path::new(&e.worktree), &e.branch);
                }
            })
            .detach();
        let title = self.i18n.t("arena-discarded");
        self.notify_arena("arena-disc", title, None, moe_plugins::wit_ui::Color::Muted, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_contestants_picks_two_distinct_agents() {
        let c1 = default_contestants(AgentKind::Claude);
        assert_eq!(c1.len(), 2);
        assert_ne!(c1[0].agent, c1[1].agent);
        let c2 = default_contestants(AgentKind::Codex);
        assert_eq!(c2.len(), 2);
        assert_ne!(c2[0].agent, c2[1].agent);
    }

    #[test]
    fn worktree_diff_and_cleanup_work_end_to_end() {
        let root = std::env::temp_dir().join(format!("moe-arena-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let sh = |d: &Path, args: &[&str]| {
            git(d, &[&["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"], args].concat()).unwrap()
        };
        sh(&proj, &["init", "-q", "-b", "main"]);
        std::fs::write(proj.join("lib.rs"), "pub fn a() -> i32 { 1 }\n").unwrap();
        sh(&proj, &["add", "."]);
        sh(&proj, &["commit", "-qm", "init"]);

        let slug = format!("arena-test-{}", std::process::id());
        let branch = format!("moe/{slug}");
        let (wt, _, created) = ensure_named_worktree(&proj, &slug, &branch, "main").unwrap();
        assert!(created);
        std::fs::write(wt.join("lib.rs"), "pub fn a() -> i32 { 2 }\n").unwrap();
        std::fs::write(wt.join("extra.txt"), "new file\n").unwrap();

        let diff = branch_diff(&proj, "main", &wt, &branch).unwrap();
        assert!(diff.contains("+pub fn a() -> i32 { 2 }"), "{diff}");
        assert!(diff.contains("extra.txt"), "{diff}");

        remove_worktree_and_branch(&proj, &wt, &branch);
        assert!(!wt.exists());
        assert!(git(&proj, &["rev-parse", "--verify", "--quiet", &branch]).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}

use std::path::Path;

use gpui::Context;

use crate::app::Moe;
use crate::store;
use super::{base_branch, git, run_gates, short, archive_worktree};

/// Merges `branch` into the project's checked-out branch and runs the gates on the
/// result. Refuses on a dirty checkout; undoes the merge when it conflicts, or when the gates
/// fail and nothing else has touched the checkout since.
pub(super) fn integrate_branch(project: &Path, branch: &str) -> Result<String, String> {
    integrate_with(project, branch, base_branch(project), run_gates)
}

fn integrate_with(project: &Path, branch: &str, base: Option<String>, gates: impl FnOnce(&Path) -> (bool, String)) -> Result<String, String> {
    let current = git(project, &["symbolic-ref", "--short", "HEAD"]).unwrap_or_default();
    if let Some(base) = base
        && current != base
    {
        return Err(format!("the project checkout is on {current}, not on the base branch {base}; Moe will not merge elsewhere or switch your checkout. Ask the user to switch to {base} (or change the base branch)"));
    }
    if !git(project, &["status", "--porcelain"])?.is_empty() {
        return Err("the project checkout has uncommitted changes; commit or stash them first, Moe will not merge over them".into());
    }
    // A restart mid-integrate leaves the merge in without its gates having been checked.
    if git(project, &["merge-base", "--is-ancestor", branch, "HEAD"]).is_ok() {
        return Err(format!("{branch} is already merged into {current}; gates not verified, check by hand"));
    }
    let head = git(project, &["rev-parse", "HEAD"])?;
    if let Err(e) = git(project, &["merge", "--no-ff", "--no-edit", branch]) {
        let _ = git(project, &["merge", "--abort"]);
        return Err(format!("merge conflict: {e}"));
    }
    let merged = git(project, &["rev-parse", "HEAD"])?;
    let (ok, out) = gates(project);
    if !ok {
        // Gates run for minutes: undo only if the checkout is still exactly as the merge left
        // it, and with --keep, which refuses to overwrite local edits.
        let untouched = git(project, &["symbolic-ref", "--short", "HEAD"]).is_ok_and(|c| c == current) && git(project, &["rev-parse", "HEAD"]).is_ok_and(|h| h == merged);
        return Err(match untouched.then(|| git(project, &["reset", "--keep", &head])) {
            Some(Ok(_)) => format!("gates failed after the merge (merge undone):\n{out}"),
            _ => format!("gates failed after the merge, but the checkout changed meanwhile so the merge {merged} was left in; undo it by hand (git reset --keep {head}):\n{out}"),
        });
    }
    Ok(out)
}

impl Moe {
    pub(super) fn integrated(&mut self, id: i64, project: &Path, r: Result<String, String>, cx: &mut Context<Self>) {
        self.integrating = None;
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(d: &Path, args: &[&str]) -> String {
        git(d, &[&["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"], args].concat()).unwrap()
    }

    /// main with a file, and a `feat` branch with one more commit.
    fn repo(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("moe-integrate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q", "-b", "main"]);
        sh(&d, &["config", "user.name", "Test"]);
        sh(&d, &["config", "user.email", "test@example.invalid"]);
        sh(&d, &["config", "commit.gpgsign", "false"]);
        std::fs::write(d.join("a"), "a").unwrap();
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-qm", "a"]);
        sh(&d, &["checkout", "-qb", "feat"]);
        std::fs::write(d.join("b"), "b").unwrap();
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-qm", "b"]);
        sh(&d, &["checkout", "-q", "main"]);
        d
    }

    #[test]
    fn failed_gates_undo_the_merge_when_nothing_else_happened() {
        let d = repo("undo");
        let before = sh(&d, &["rev-parse", "HEAD"]);
        let e = integrate_with(&d, "feat", Some("main".into()), |_| (false, "red".into())).unwrap_err();
        assert!(e.contains("merge undone"), "{e}");
        assert_eq!(sh(&d, &["rev-parse", "HEAD"]), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn failed_gates_keep_a_commit_made_after_the_merge() {
        let d = repo("keep");
        let e = integrate_with(&d, "feat", Some("main".into()), |p| {
            std::fs::write(p.join("adr"), "adr").unwrap();
            sh(p, &["add", "."]);
            sh(p, &["commit", "-qm", "adr"]);
            (false, "red".into())
        })
        .unwrap_err();
        assert!(e.contains("by hand"), "{e}");
        assert_eq!(sh(&d, &["log", "-1", "--format=%s"]), "adr", "the commit survives");
        assert!(d.join("b").exists(), "the merge was left in");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn failed_gates_never_overwrite_local_edits() {
        let d = repo("edits");
        let e = integrate_with(&d, "feat", Some("main".into()), |p| {
            std::fs::write(p.join("a"), "edited").unwrap();
            (false, "red".into())
        })
        .unwrap_err();
        assert!(e.contains("by hand") || e.contains("merge undone"), "{e}");
        assert_eq!(std::fs::read_to_string(d.join("a")).unwrap(), "edited", "--keep leaves the edit");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_already_merged_branch_is_refused() {
        let d = repo("merged");
        sh(&d, &["merge", "-q", "--no-ff", "--no-edit", "feat"]);
        let e = integrate_with(&d, "feat", Some("main".into()), |_| panic!("gates must not run")).unwrap_err();
        assert!(e.contains("already merged"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }
}

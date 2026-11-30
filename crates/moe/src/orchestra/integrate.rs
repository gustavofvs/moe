use std::path::Path;

use gpui::Context;

use crate::app::Moe;
use crate::store;
use super::{base_branch, git, run_gates, short, archive_worktree};

/// Merges `branch` into the project's checked-out branch and runs the gates on the
/// result. Refuses on a dirty checkout; undoes the merge when it conflicts or fails.
pub(super) fn integrate_branch(project: &Path, branch: &str) -> Result<String, String> {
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

impl Moe {
    pub(super) fn integrated(&mut self, id: i64, project: &Path, r: Result<String, String>, cx: &mut Context<Self>) {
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
}

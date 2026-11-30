use std::path::{Path, PathBuf};

use super::short;

/// Where a named worktree (`card-<id>` or `arena-<run>-<i>`) gets its own checkout outside the repo.
pub(super) fn named_worktree_dir(project: &Path, slug: &str) -> PathBuf {
    let name = project.file_name().map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned());
    let h = project.display().to_string().bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    moe_db::data_dir().join("worktrees").join(format!("{name}-{h:08x}")).join(slug)
}

/// Where a card's worker gets its own checkout, outside the repo.
pub(super) fn worktree_dir(project: &Path, card: i64) -> PathBuf {
    named_worktree_dir(project, &format!("card-{card}"))
}

/// A folder inside Moe's worker worktrees root: it belongs to its origin project, so it is never
/// a project of its own nor gets an orchestrator. The user's own git worktrees live elsewhere.
pub fn is_worker_worktree(p: &Path) -> bool {
    p.starts_with(moe_db::data_dir().join("worktrees"))
}

pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = std::process::Command::new("git");
    crate::platform::configure_background_command(&mut cmd);
    let out = cmd.arg("-C").arg(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Creates or reuses a worktree at `named_worktree_dir(project, slug)` on `branch` from `base`.
/// The bool indicates whether it was freshly created.
pub(super) fn ensure_named_worktree(project: &Path, slug: &str, branch: &str, base: &str) -> Result<(PathBuf, String, bool), String> {
    let dir = named_worktree_dir(project, slug);
    if dir.join(".git").exists() {
        link_sibling_deps(project, &dir);
        return Ok((dir, branch.to_string(), false));
    }
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let d = dir.display().to_string();
    let made = if git(project, &["rev-parse", "--verify", "--quiet", branch]).is_ok() {
        git(project, &["worktree", "add", &d, branch])
    } else {
        git(project, &["worktree", "add", "-b", branch, &d, base])
    };
    made?;
    link_sibling_deps(project, &dir);
    tracing::info!(%slug, dir = %dir.display(), branch, "worktree created");
    Ok((dir, branch.to_string(), true))
}

/// A worktree on `moe/card-<id>` for the card (reused on a retry); the bool says it was just created.
pub(super) fn ensure_worktree(project: &Path, card: i64, base: &str) -> Result<(PathBuf, String, bool), String> {
    let slug = format!("card-{card}");
    let branch = format!("moe/card-{card}");
    ensure_named_worktree(project, &slug, &branch, base)
}

/// A saved worker can outlive its checkout after integration. Recreate that exact checkout on reconnect.
pub(crate) fn restore_session_worktree(project: &Path, card: i64, cwd: &Path) -> Result<(), String> {
    if cwd.is_dir() {
        return Ok(());
    }
    if cwd != worktree_dir(project, card) {
        return Err(format!("working directory is unavailable: {}", cwd.display()));
    }
    let base = super::base_branch(project).ok_or("project base branch is not set")?;
    ensure_worktree(project, card, &base).map(|_| ())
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
                && let Some(sib) = rest.split(['/', '\\']).next()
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
            match crate::platform::link_dir(&src, &dst) {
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
    /// Runs once when a worker worktree is created.
    pub setup: Option<String>,
    /// Optional command the worker/user can start (a dev server).
    pub run: Option<String>,
    /// Runs before the worktree is removed.
    pub archive: Option<String>,
    /// The project's gates, replacing the command guessed from its build files.
    pub gates: Option<String>,
    /// Seconds each script may take (default 600).
    pub timeout: Option<u64>,
    /// Seconds the gates command may take (default 1200).
    pub gates_timeout: Option<u64>,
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

/// Shell command in the worktree, with the `MOE_*` variables.
fn script_command(script: &str, project: &Path, dir: &Path, branch: &str, card: i64) -> std::process::Command {
    let mut c = crate::platform::shell_command(script, false);
    c.current_dir(dir).env("MOE_PROJECT", project).env("MOE_WORKTREE", dir).env("MOE_BRANCH", branch).env("MOE_CARD", card.to_string());
    c
}

/// Spawns `command` in its own process group, drains stdout/stderr, and kills the whole group at
/// `timeout` (grandchildren such as cargo or cp would otherwise keep the pipes open forever).
/// Err says why it did not finish; Ok is (exit status, stdout, stderr). Blocking.
pub(super) fn run_process(command: std::process::Command, label: &str, timeout: std::time::Duration) -> Result<(std::process::ExitStatus, String, String), String> {
    crate::platform::run_in_process_group(command, label, timeout)
}

/// Runs one script and logs its output; Err says why it failed (non-zero exit, timeout). Blocking.
fn run_script(kind: &str, script: &str, timeout: Option<u64>, project: &Path, dir: &Path, branch: &str, card: i64) -> Result<(), String> {
    let (status, out, err) = run_process(script_command(script, project, dir, branch, card), &format!("{kind} script"), std::time::Duration::from_secs(timeout.unwrap_or(600)))?;
    tracing::info!(card, kind, stdout = %out.trim(), stderr = %err.trim(), "worktree script output");
    if status.success() { Ok(()) } else { Err(format!("{kind} script failed ({status}): {}", short(err.trim(), 400))) }
}

/// Prepares a new worker worktree by running the project's `setup` script from `.moe/worktree.toml`
/// (ADR 0013). Blocking, off the UI thread. A failure is returned as a note for the card; the worker
/// starts anyway. The script runs only on a freshly `created` worktree: on a reused one (a respawn)
/// it could overwrite the worker's own build state.
pub fn setup_worktree(project: &Path, dir: &Path, branch: &str, card: i64, created: bool) -> Option<String> {
    let Some(WorktreeScripts { setup: Some(script), timeout, .. }) = worktree_scripts(dir) else {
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

/// Archives, forcefully removes a temporary worktree checkout, and deletes its branch.
pub(super) fn remove_worktree_and_branch(project: &Path, dir: &Path, branch: &str) {
    if dir.exists() {
        archive_worktree(project, dir, branch, 0);
        let d = dir.display().to_string();
        if git(project, &["worktree", "remove", "--force", &d]).is_err() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    let _ = git(project, &["worktree", "prune"]);
    let _ = git(project, &["branch", "-D", branch]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_toml_parses_and_rejects_typos() {
        let s: WorktreeScripts = toml::from_str("setup = 'cp -cRp \"$MOE_PROJECT/target\" .'\narchive = 'true'\ntimeout = 5").unwrap();
        assert_eq!((s.setup.as_deref(), s.run, s.timeout), (Some("cp -cRp \"$MOE_PROJECT/target\" ."), None, Some(5)));
        assert_eq!(toml::from_str::<WorktreeScripts>("").unwrap(), WorktreeScripts::default());
        assert!(toml::from_str::<WorktreeScripts>("setpu = 'x'").is_err());
    }

    #[test]
    fn script_command_runs_in_the_worktree_with_moe_env() {
        let c = script_command("echo hi", Path::new("/p"), Path::new("/w"), "moe/card-3", 3);
        #[cfg(unix)]
        {
            assert_eq!(c.get_program(), "/bin/sh");
            assert_eq!(c.get_args().collect::<Vec<_>>(), ["-c", "echo hi"]);
        }
        #[cfg(windows)]
        {
            assert_eq!(c.get_program(), "cmd.exe");
            assert_eq!(c.get_args().collect::<Vec<_>>(), ["/D", "/S", "/C", "\"echo hi\""]);
        }
        assert_eq!(c.get_current_dir(), Some(Path::new("/w")));
        let env: std::collections::HashMap<_, _> = c.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.unwrap().to_string_lossy().into_owned())).collect();
        assert_eq!((env["MOE_PROJECT"].as_str(), env["MOE_WORKTREE"].as_str(), env["MOE_BRANCH"].as_str(), env["MOE_CARD"].as_str()), ("/p", "/w", "moe/card-3", "3"));
    }

    #[test]
    fn setup_and_archive_scripts_run_end_to_end_and_failures_are_reported() {
        let d = std::env::temp_dir().join(format!("moe-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".moe")).unwrap();
        #[cfg(unix)]
        let ok_toml = "setup = 'echo \"$MOE_CARD $MOE_BRANCH\" > setup.marker'\narchive = 'touch archive.marker'";
        #[cfg(windows)]
        let ok_toml = "setup = 'echo %MOE_CARD% %MOE_BRANCH%> setup.marker & if \"ok\"==\"ok\" echo quoted> quoted.marker'\narchive = 'type nul > archive.marker'";
        std::fs::write(d.join(".moe/worktree.toml"), ok_toml).unwrap();
        assert_eq!(setup_worktree(Path::new("/nonexistent"), &d, "moe/card-7", 7, true), None);
        assert_eq!(std::fs::read_to_string(d.join("setup.marker")).unwrap().trim(), "7 moe/card-7");
        #[cfg(windows)]
        assert_eq!(std::fs::read_to_string(d.join("quoted.marker")).unwrap().trim(), "quoted");
        std::fs::remove_file(d.join("setup.marker")).unwrap();
        assert_eq!(setup_worktree(Path::new("/nonexistent"), &d, "moe/card-7", 7, false), None);
        assert!(!d.join("setup.marker").exists(), "a reused worktree does not run setup again");
        archive_worktree(Path::new("/nonexistent"), &d, "moe/card-7", 7);
        assert!(d.join("archive.marker").exists());
        #[cfg(unix)]
        let fail_toml = "setup = 'echo boom >&2; exit 3'";
        #[cfg(windows)]
        let fail_toml = "setup = 'echo boom 1>&2 & exit /b 3'";
        std::fs::write(d.join(".moe/worktree.toml"), fail_toml).unwrap();
        assert!(setup_worktree(Path::new("/x"), &d, "b", 1, true).unwrap().contains("boom"));
        #[cfg(unix)]
        let slow_toml = "setup = 'sleep 5'\ntimeout = 1";
        #[cfg(windows)]
        let slow_toml = "setup = 'ping -n 6 127.0.0.1 >NUL'\ntimeout = 1";
        std::fs::write(d.join(".moe/worktree.toml"), slow_toml).unwrap();
        let t = std::time::Instant::now();
        assert!(setup_worktree(Path::new("/x"), &d, "b", 1, true).unwrap().contains("timed out"));
        assert!(t.elapsed().as_secs() < 3, "the grandchild sleep must die with the script");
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

        assert_eq!(std::fs::canonicalize(wt.parent().unwrap().join("lib.core")).unwrap(), std::fs::canonicalize(&sib1).unwrap());
        assert_eq!(std::fs::canonicalize(wt.parent().unwrap().join("shared-ui")).unwrap(), std::fs::canonicalize(&sib2).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }
}

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::short;

/// Where a card's worker gets its own checkout, outside the repo.
pub(super) fn worktree_dir(project: &Path, card: i64) -> PathBuf {
    let name = project.file_name().map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned());
    let h = project.display().to_string().bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    moe_db::data_dir().join("worktrees").join(format!("{name}-{h:08x}")).join(format!("card-{card}"))
}

/// A folder inside Moe's worker worktrees root: it belongs to its origin project, so it is never
/// a project of its own nor gets an orchestrator. The user's own git worktrees live elsewhere.
pub fn is_worker_worktree(p: &Path) -> bool {
    p.starts_with(moe_db::data_dir().join("worktrees"))
}

pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// A worktree on `moe/card-<id>` for the card (reused on a retry); the bool says it was just created.
pub(super) fn ensure_worktree(project: &Path, card: i64, base: &str) -> Result<(PathBuf, String, bool), String> {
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

/// Spawns `command` in its own process group, drains stdout/stderr, and kills the whole group at
/// `timeout` (grandchildren such as cargo or cp would otherwise keep the pipes open forever).
/// Err says why it did not finish; Ok is (exit status, stdout, stderr). Blocking.
pub(super) fn run_process(mut command: std::process::Command, label: &str, timeout: std::time::Duration) -> Result<(std::process::ExitStatus, String, String), String> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    let mut child = command.process_group(0).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().map_err(|e| format!("{label} did not start: {e}"))?;
    // Drained on threads so a chatty script can't fill the pipe and stall.
    let drain = |r: Option<Box<dyn Read + Send>>| std::thread::spawn(move || r.map(|mut r| { let mut b = String::new(); let _ = r.read_to_string(&mut b); b }).unwrap_or_default());
    let (out, err) = (drain(child.stdout.take().map(|r| Box::new(r) as _)), drain(child.stderr.take().map(|r| Box::new(r) as _)));
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = std::process::Command::new("/bin/kill").args(["-KILL", "--", &format!("-{}", child.id())]).status();
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("{label} timed out after {}s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(e) => break Err(format!("{label}: {e}")),
        }
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    status.map(|s| (s, out, err))
}

/// Runs one script and logs its output; Err says why it failed (non-zero exit, timeout). Blocking.
fn run_script(kind: &str, script: &str, timeout: Option<u64>, project: &Path, dir: &Path, branch: &str, card: i64) -> Result<(), String> {
    let (status, out, err) = run_process(script_command(script, project, dir, branch, card), &format!("{kind} script"), std::time::Duration::from_secs(timeout.unwrap_or(600)))?;
    tracing::info!(card, kind, stdout = %out.trim(), stderr = %err.trim(), "worktree script output");
    if status.success() { Ok(()) } else { Err(format!("{kind} script failed ({status}): {}", short(err.trim(), 400))) }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_entries_match_path_packages() {
        let names = vec!["moe".to_string(), "moe-core".to_string()];
        assert!(is_unit_of("moe-00a47b66e756ebd5", &names));
        assert!(is_unit_of("moe-core-0b129a3137175bb3", &names));
        assert!(!is_unit_of("moe-acp-0b129a3137175bb3", &names));
        assert!(!is_unit_of("serde-0b129a3137175bb3", &names));
        assert!(!is_unit_of("moe-core", &names));
    }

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

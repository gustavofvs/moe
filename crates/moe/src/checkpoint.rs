//! Hidden git checkpoints for time-travel rewind (ADR 0020, card #67).
//!
//! Captures the working tree into `refs/moe/checkpoints/<session>/<idx>` using a temporary
//! `GIT_INDEX_FILE` so neither `HEAD`, the active branch, nor `.git/index` is ever modified.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Result of restoring a checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindReport {
    pub backup_ref: String,
    pub removed_files: usize,
}

fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// Hidden ref name for a user turn checkpoint (`refs/moe/checkpoints/<key>/<idx>`).
pub fn ref_name(session_key: &str, item_idx: usize) -> String {
    format!("refs/moe/checkpoints/{}/{item_idx}", sanitize(session_key))
}

/// Hidden ref name for a pre-rewind safety backup.
pub fn backup_ref_name(session_key: &str, ts: u64) -> String {
    format!("refs/moe/checkpoints/{}/pre-rewind-{ts}", sanitize(session_key))
}

fn git_out(dir: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(dir);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = cmd.output().map_err(|e| format!("git {}: {e}", args.first().copied().unwrap_or_default()))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// True when `dir` is inside a git worktree.
pub fn is_git_worktree(dir: &Path) -> bool {
    git_out(dir, &["rev-parse", "--is-inside-work-tree"], &[]).is_ok_and(|s| s == "true")
}

/// True when `ref_name` already exists in `dir`'s repository.
pub fn exists(dir: &Path, ref_name: &str) -> bool {
    git_out(dir, &["rev-parse", "--verify", "--quiet", ref_name], &[]).is_ok()
}

/// Captures the current working tree (tracked + untracked non-ignored files) into `ref_name`
/// without touching `HEAD`, the active branch, or `.git/index`.
pub fn capture(dir: &Path, ref_name: &str) -> Result<String, String> {
    if !is_git_worktree(dir) {
        return Err("not a git worktree".into());
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_idx = std::env::temp_dir().join(format!("moe-ckpt-idx-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_file(&tmp_idx);
    let idx_str = tmp_idx.display().to_string();
    let env = [("GIT_INDEX_FILE", idx_str.as_str())];

    let res = (|| {
        // Seed temp index from HEAD if present, then stage all working-tree changes (respecting .gitignore).
        let head = git_out(dir, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).ok();
        if let Some(ref h) = head {
            let _ = git_out(dir, &["read-tree", h], &env);
        }
        git_out(dir, &["add", "-A"], &env)?;
        let tree = git_out(dir, &["write-tree"], &env)?;
        let mut commit_args = vec!["commit-tree", tree.as_str()];
        if let Some(ref h) = head {
            commit_args.push("-p");
            commit_args.push(h.as_str());
        }
        commit_args.push("-m");
        commit_args.push("moe checkpoint");
        let commit = git_out(dir, &commit_args, &[])?;
        git_out(dir, &["update-ref", ref_name, &commit], &[])?;
        Ok(commit)
    })();
    let _ = std::fs::remove_file(&tmp_idx);
    res
}

/// Restores `dir`'s working tree to `target_ref`, saving the current state to `backup_ref` first
/// so nothing is ever lost irreversibly. Ignored files (e.g. `target/`, `node_modules/`) are kept.
pub fn restore(dir: &Path, target_ref: &str, backup_ref: &str) -> Result<RewindReport, String> {
    if !exists(dir, target_ref) {
        return Err(format!("checkpoint {target_ref} not found"));
    }
    // 1. Always capture a safety backup before modifying any files.
    capture(dir, backup_ref)?;

    // 2. Find non-ignored files added after `target_ref` (present in `backup_ref` but not in `target_ref`).
    let added = git_out(dir, &["diff", "--name-only", "--diff-filter=A", target_ref, backup_ref], &[])?;
    let mut removed_files = 0usize;
    for rel in added.lines().filter(|l| !l.trim().is_empty()) {
        let path = dir.join(rel);
        if path.is_file() || path.is_symlink() {
            let _ = std::fs::remove_file(&path);
            removed_files += 1;
        }
    }

    // 3. Restore all files from `target_ref` into the working tree (without moving HEAD).
    git_out(dir, &["checkout", target_ref, "--", "."], &[])?;

    Ok(RewindReport { backup_ref: backup_ref.to_string(), removed_files })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let st = Command::new("git").args(args).current_dir(dir).status().unwrap();
        assert!(st.success(), "git {args:?} failed");
    }

    #[test]
    fn capture_and_restore_preserves_head_ignored_files_and_backup() {
        let dir = std::env::temp_dir().join(format!("moe-ckpt-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.email", "test@example.com"]);
        git(&dir, &["config", "user.name", "Test"]);
        git(&dir, &["config", "core.autocrlf", "false"]);
        git(&dir, &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.join(".gitignore"), "ignored.log\n").unwrap();
        std::fs::write(dir.join("a.txt"), "v1\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);

        let head_before = git_out(&dir, &["rev-parse", "HEAD"], &[]).unwrap();
        // Modify a.txt without committing, plus create an ignored file.
        std::fs::write(dir.join("a.txt"), "v2-uncommitted\n").unwrap();
        std::fs::write(dir.join("ignored.log"), "keep-me\n").unwrap();

        let ckpt = ref_name("sess-1", 0);
        capture(&dir, &ckpt).unwrap();
        assert_eq!(git_out(&dir, &["rev-parse", "HEAD"], &[]).unwrap(), head_before, "HEAD untouched");
        assert!(exists(&dir, &ckpt));

        // Agent makes bad edits and adds a new file.
        std::fs::write(dir.join("a.txt"), "v3-broken\n").unwrap();
        std::fs::write(dir.join("extra.txt"), "oops\n").unwrap();

        let backup = backup_ref_name("sess-1", 12345);
        let rep = restore(&dir, &ckpt, &backup).unwrap();
        assert_eq!(rep.removed_files, 1);
        assert!(exists(&dir, &backup), "safety backup ref created");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "v2-uncommitted\n");
        assert!(!dir.join("extra.txt").exists(), "post-checkpoint file removed");
        assert_eq!(std::fs::read_to_string(dir.join("ignored.log")).unwrap(), "keep-me\n", "ignored file kept");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::{run_process, worktree_scripts};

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
pub(super) fn sccache() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        ["/opt/homebrew/bin/sccache", "/usr/local/bin/sccache"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
            .or_else(|| moe_acp::which("sccache"))
    }
    #[cfg(windows)]
    {
        moe_acp::which("sccache")
    }
}

/// Timeout for the gates command (from `gates_timeout` in `.moe/worktree.toml`, default 20 min).
pub fn gates_timeout(dir: &Path) -> Duration {
    Duration::from_secs(worktree_scripts(dir).and_then(|s| s.gates_timeout).unwrap_or(20 * 60))
}

/// Runs the gates (blocking; call off the UI thread). (passed, last lines of output)
pub fn run_gates(dir: &Path) -> (bool, String) {
    run_gates_within(dir, gates_timeout(dir))
}

/// Lightweight Cargo env for disposable worker worktrees and gates: disables incremental
/// caches (saves GBs per worktree and allows sccache hits), uses line-tables-only debuginfo,
/// and caps sccache size when not overridden by the user.
pub(super) fn cargo_worker_env(dir: &Path) -> Vec<(&'static str, String)> {
    if !dir.join("Cargo.toml").exists() {
        return vec![];
    }
    let mut env = vec![
        ("CARGO_INCREMENTAL", "0".into()),
        ("CARGO_PROFILE_DEV_DEBUG", "line-tables-only".into()),
    ];
    if let Some(s) = sccache() {
        env.push(("RUSTC_WRAPPER", s.display().to_string()));
        if std::env::var_os("SCCACHE_CACHE_SIZE").is_none() {
            env.push(("SCCACHE_CACHE_SIZE", "4G".into()));
        }
    }
    env
}

fn run_gates_within(dir: &Path, timeout: Duration) -> (bool, String) {
    let Some(cmd) = gates_cmd(dir) else { return (true, "no gates detected for this project (no Cargo.toml / package.json test / go.mod / mix.exs)".into()) };
    tracing::info!(dir = %dir.display(), %cmd, "gates running");
    let started = std::time::Instant::now();
    let mut command = crate::platform::shell_command(&format!("{cmd} 2>&1"), true);
    command.current_dir(dir).env("PATH", moe_acp::search_path());
    for (k, v) in cargo_worker_env(dir) {
        command.env(k, v);
    }
    let r = run_process(command, "gates", timeout);
    let tail = |text: &str| text.lines().rev().take(40).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
    let ok = r.as_ref().is_ok_and(|(s, ..)| s.success());
    tracing::info!(dir = %dir.display(), ok, secs = started.elapsed().as_secs(), "gates finished");
    match r {
        Ok((_, out, _)) => (ok, format!("$ {cmd}\n{}", tail(&out))),
        Err(e) => (false, format!("gates timed out or failed to run: {e}")),
    }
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
    fn gates_timeout_kills_the_whole_process_group() {
        let d = std::env::temp_dir().join(format!("moe-gates-timeout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".moe")).unwrap();
        // A grandchild keeps the pipe open, like cargo does when only the shell is killed.
        #[cfg(unix)]
        let cfg = "gates = 'sleep 30 & sleep 30'";
        #[cfg(windows)]
        let cfg = "gates = 'start /B ping.exe -n 30 127.0.0.1 & ping.exe -n 30 127.0.0.1'";
        std::fs::write(d.join(".moe/worktree.toml"), cfg).unwrap();
        let t = std::time::Instant::now();
        let (ok, out) = run_gates_within(&d, Duration::from_secs(1));
        assert!(!ok && out.contains("timed out"), "{out}");
        assert!(t.elapsed() < Duration::from_secs(10), "the join must not wait for the grandchild");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn gates_timeout_is_independent_of_script_timeout() {
        let d = std::env::temp_dir().join(format!("moe-gates-to-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".moe")).unwrap();
        std::fs::write(d.join(".moe/worktree.toml"), "timeout = 5\n").unwrap();
        assert_eq!(gates_timeout(&d), Duration::from_secs(20 * 60), "script timeout must not shrink gates");
        std::fs::write(d.join(".moe/worktree.toml"), "timeout = 5\ngates_timeout = 90\n").unwrap();
        assert_eq!(gates_timeout(&d), Duration::from_secs(90));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cargo_worker_env_applies_only_to_cargo_dirs() {
        let d = std::env::temp_dir().join(format!("moe-cargo-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(cargo_worker_env(&d), vec![]);
        std::fs::write(d.join("Cargo.toml"), "").unwrap();
        let env = cargo_worker_env(&d);
        assert!(env.iter().any(|(k, v)| *k == "CARGO_INCREMENTAL" && v == "0"));
        assert!(env.iter().any(|(k, v)| *k == "CARGO_PROFILE_DEV_DEBUG" && v == "line-tables-only"));
        let _ = std::fs::remove_dir_all(&d);
    }
}

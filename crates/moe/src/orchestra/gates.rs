use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::worktree_scripts;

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
}

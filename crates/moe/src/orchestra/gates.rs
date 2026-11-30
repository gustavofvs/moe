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

/// Default maximum consecutive auto-heal attempts when gates fail.
pub const DEFAULT_MAX_HEAL_ATTEMPTS: u32 = 3;

/// Maximum consecutive auto-heal attempts allowed for `dir` (`.moe/worktree.toml`, clamped `0..=10`).
pub fn max_heal_attempts(dir: &Path) -> u32 {
    worktree_scripts(dir).and_then(|s| s.max_heal_attempts).unwrap_or(DEFAULT_MAX_HEAL_ATTEMPTS).min(10)
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            match it.peek().copied() {
                Some('[') => {
                    it.next();
                    for ch in it.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    it.next();
                    while let Some(ch) = it.next() {
                        if ch == '\x07' || (ch == '\x1b' && it.peek() == Some(&'\\')) {
                            if ch == '\x1b' {
                                it.next();
                            }
                            break;
                        }
                    }
                }
                Some(_) => {
                    it.next();
                }
                None => {}
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

fn is_signal_line(line: &str) -> bool {
    let l = line.trim();
    if l.is_empty() {
        return false;
    }
    let low = l.to_ascii_lowercase();
    l.starts_with("error[")
        || l.starts_with("error:")
        || l.contains("panicked at")
        || l.contains("assertion ")
        || l.contains("--- FAIL:")
        || l.starts_with("FAIL ")
        || l.starts_with("FAILED ")
        || l.contains(": error TS")
        || low.starts_with("typeerror:")
        || low.starts_with("syntaxerror:")
        || low.starts_with("referenceerror:")
        || low.starts_with("assertionerror")
        || low.starts_with("fatal:")
        || low.starts_with("caused by:")
        || low.contains("test failed")
        || low.starts_with("traceback (most recent call last)")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let keep: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{keep}…")
}

/// Strips ANSI escapes and extracts concise high-signal failure blocks from gate output,
/// falling back to the trailing 40 non-empty lines when no known failure markers appear.
pub fn extract_gate_failure(raw: &str, max_chars: usize) -> String {
    let clean = strip_ansi(raw);
    let lines: Vec<&str> = clean.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let mut ranges: Vec<(usize, usize)> = vec![];
    for (i, line) in lines.iter().enumerate() {
        if is_signal_line(line) {
            let start = i.saturating_sub(1);
            let end = (i + 3).min(lines.len() - 1);
            if let Some(last) = ranges.last_mut()
                && start <= last.1 + 1
            {
                last.1 = last.1.max(end);
            } else {
                ranges.push((start, end));
            }
        }
    }
    let body = if ranges.is_empty() {
        lines
            .iter()
            .copied()
            .filter(|l| !l.trim().is_empty())
            .rev()
            .take(40)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        let mut blocks: Vec<String> = vec![];
        for (start, end) in ranges {
            let block = lines[start..=end].join("\n").trim().to_string();
            if !block.is_empty() && blocks.last().is_none_or(|prev| prev != &block) {
                blocks.push(block);
            }
        }
        blocks.join("\n...\n")
    };
    truncate_chars(&body, max_chars)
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
        Ok((_, out, _)) => {
            let summary = if ok { tail(&out) } else { extract_gate_failure(&out, 4_000) };
            (ok, format!("$ {cmd}\n{summary}"))
        }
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

    #[test]
    fn extract_gate_failure_filters_ansi_and_cargo_noise() {
        let raw = "\x1b[32m   Compiling\x1b[0m foo v0.1.0\r\n   Compiling bar v0.1.0\r\n   Compiling baz v0.1.0\r\n\x1b[1;31merror[E0308]\x1b[0m: mismatched types\r\n  --> src/lib.rs:12:5\r\n   |\r\n12 |     42\r\n";
        let out = extract_gate_failure(raw, 2_000);
        assert!(!out.contains('\x1b'));
        assert!(!out.contains("Compiling foo"));
        assert!(out.contains("error[E0308]: mismatched types"), "{out}");
        assert!(out.contains("src/lib.rs:12:5"), "{out}");
    }

    #[test]
    fn extract_gate_failure_handles_ts_pytest_go_and_fallback() {
        let mixed = "src/app.ts(10,3): error TS2322: Type 'number' is not assignable to type 'string'.\nline after\nok line\n--- FAIL: TestAuth (0.02s)\n    auth_test.go:19: wrong status\nFAILED tests/test_api.py::test_login - assert 500 == 200\n";
        let out = extract_gate_failure(mixed, 2_000);
        assert!(out.contains("error TS2322"), "{out}");
        assert!(out.contains("--- FAIL: TestAuth"), "{out}");
        assert!(out.contains("FAILED tests/test_api.py::test_login"), "{out}");

        let noisy = (1..=60).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        let fb = extract_gate_failure(&noisy, 5_000);
        assert!(!fb.contains("line 10\n"));
        assert!(fb.contains("line 60"));

        let cut = extract_gate_failure("error: muito longo áéíóú", 12);
        assert_eq!(cut.chars().count(), 12);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn max_heal_attempts_defaults_and_clamps() {
        let d = std::env::temp_dir().join(format!("moe-heal-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".moe")).unwrap();
        assert_eq!(max_heal_attempts(&d), DEFAULT_MAX_HEAL_ATTEMPTS);
        std::fs::write(d.join(".moe/worktree.toml"), "max_heal_attempts = 99\n").unwrap();
        assert_eq!(max_heal_attempts(&d), 10);
        std::fs::write(d.join(".moe/worktree.toml"), "max_heal_attempts = 0\n").unwrap();
        assert_eq!(max_heal_attempts(&d), 0);
        let _ = std::fs::remove_dir_all(&d);
    }
}

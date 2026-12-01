//! Shadow Previews: runs isolated dev servers per git worktree on dynamically allocated
//! local ports so multiple cards/branches can be previewed side-by-side in Moe's browser
//! without `:3000` / `:5173` port collisions.

use std::collections::HashSet;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use gpui::{Context, Window};

use crate::app::Moe;
use crate::tiles::Pane;

#[derive(Clone)]
pub struct PreviewEntry {
    pub key: String,
    pub label: String,
    pub port: u16,
    pub url: String,
    child: Option<Arc<Mutex<Child>>>,
}

impl Drop for PreviewEntry {
    fn drop(&mut self) {
        if let Some(cell) = &self.child
            && Arc::strong_count(cell) == 1
            && let Ok(mut ch) = cell.lock()
        {
            #[cfg(windows)]
            {
                let mut tk = Command::new("taskkill");
                tk.args(["/F", "/T", "/PID", &ch.id().to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                crate::platform::configure_background_command(&mut tk);
                let _ = tk.status();
            }
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}

/// Finds an available loopback TCP port starting at `start`, skipping any port already claimed by
/// another active shadow preview in `used`.
pub fn allocate_free_port(start: u16, used: &HashSet<u16>) -> Option<u16> {
    let end = start.saturating_add(200);
    for port in start..=end {
        if used.contains(&port) {
            continue;
        }
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Some(port);
        }
    }
    None
}

fn package_runner(dir: &Path) -> &'static str {
    if dir.join("pnpm-lock.yaml").exists() {
        "pnpm"
    } else if dir.join("bun.lockb").exists() || dir.join("bun.lock").exists() {
        "bun"
    } else if dir.join("yarn.lock").exists() {
        "yarn"
    } else {
        "npm"
    }
}

/// Detects the dev server command for `dir`: `.moe/worktree.toml`'s `run` wins, otherwise
/// `scripts.dev` or `scripts.start` in `package.json`.
pub fn detect_dev_command(dir: &Path) -> Option<String> {
    if let Some(run) = super::worktree_scripts(dir).and_then(|w| w.run) {
        let trimmed = run.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let pkg_raw = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let pkg: serde_json::Value = serde_json::from_str(&pkg_raw).ok()?;
    let scripts = pkg.get("scripts")?.as_object()?;
    let runner = package_runner(dir);
    for script in ["dev", "start"] {
        if scripts.get(script).and_then(|v| v.as_str()).is_some_and(|s| !s.trim().is_empty()) {
            return Some(match runner {
                "npm" => format!("npm run {script}"),
                _ => format!("{runner} {script}"),
            });
        }
    }
    None
}

/// Builds the command and port-isolation environment variables for a shadow preview process.
pub fn preview_env_and_cmd(cmd: &str, port: u16) -> (String, Vec<(String, String)>) {
    let env = vec![
        ("PORT".into(), port.to_string()),
        ("VITE_PORT".into(), port.to_string()),
        ("HOST".into(), "127.0.0.1".into()),
        ("BROWSER".into(), "none".into()),
    ];
    (cmd.to_string(), env)
}

fn spawn_dev_server(dir: &Path, command: &str, port: u16) -> Result<Child, String> {
    let (resolved_cmd, env_vars) = preview_env_and_cmd(command, port);
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", &resolved_cmd]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-lc", &resolved_cmd]);
        c
    };
    cmd.current_dir(dir)
        .env("PATH", moe_acp::search_path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in env_vars {
        cmd.env(k, v);
    }
    crate::platform::configure_background_command(&mut cmd);
    cmd.spawn().map_err(|e| format!("{resolved_cmd}: {e}"))
}

impl Moe {
    /// Opens `url` inside Moe's embedded browser pane, switching out of board view if needed.
    pub fn open_preview_url(&mut self, url: &str, session_hint: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(sid) = session_hint.or(self.current).or_else(|| self.sessions.first().map(|s| s.id)) {
            if self.current != Some(sid) {
                self.select(sid, cx);
            }
            let flex = self.pane_flex;
            let layout = self.layout_mut(sid);
            if !layout.visible(Pane::Browser) {
                layout.toggle(Pane::Browser, flex);
                *self.panels.opened.entry(Pane::Browser).or_default() += 1;
                self.save_layout(sid, true);
            }
        }
        self.board = None;
        self.panels.web_url.update(cx, |s, cx| s.set_value(url.to_string(), window, cx));
        if let Some(w) = &self.panels.web {
            w.load(url);
        }
        cx.notify();
    }

    /// Launches (or focuses if already running) an isolated shadow preview server for `dir`.
    pub fn start_shadow_preview(
        &mut self,
        key: String,
        label: String,
        dir: PathBuf,
        session_hint: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        if let Some(existing) = self.shadow_previews.get(&key) {
            let url = existing.url.clone();
            self.open_preview_url(&url, session_hint, window, cx);
            return Ok(url);
        }
        if !dir.is_dir() {
            return Err(format!("worktree folder does not exist: {}", dir.display()));
        }
        let command = detect_dev_command(&dir).ok_or_else(|| self.i18n.t("preview-no-cmd"))?;
        let used: HashSet<u16> = self.shadow_previews.values().map(|e| e.port).collect();
        let port = allocate_free_port(4100, &used).ok_or_else(|| "no free preview port in 4100..=4300".to_string())?;
        let child = spawn_dev_server(&dir, &command, port)?;
        let url = format!("http://127.0.0.1:{port}");
        tracing::info!(%key, %label, port, %command, "shadow preview started");
        self.shadow_previews.insert(
            key.clone(),
            PreviewEntry {
                key,
                label,
                port,
                url: url.clone(),
                child: Some(Arc::new(Mutex::new(child))),
            },
        );
        self.open_preview_url(&url, session_hint, window, cx);
        Ok(url)
    }

    /// Stops a running shadow preview server by `key`.
    pub fn stop_shadow_preview(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.shadow_previews.remove(key).is_some() {
            tracing::info!(%key, "shadow preview stopped");
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_free_port_skips_used_and_bound_ports() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let busy = listener.local_addr().unwrap().port();
        let mut used = HashSet::new();
        used.insert(busy.saturating_add(1));

        let picked = allocate_free_port(busy, &used).expect("free port nearby");
        assert_ne!(picked, busy);
        assert!(!used.contains(&picked));
    }

    #[test]
    fn detect_dev_command_prefers_worktree_toml_then_package_json() {
        let dir = std::env::temp_dir().join(format!("moe-preview-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".moe")).unwrap();

        std::fs::write(dir.join("package.json"), r#"{"scripts":{"dev":"vite","start":"node server.js"}}"#).unwrap();
        assert_eq!(detect_dev_command(&dir).as_deref(), Some("npm run dev"));

        std::fs::write(dir.join("pnpm-lock.yaml"), "").unwrap();
        assert_eq!(detect_dev_command(&dir).as_deref(), Some("pnpm dev"));

        std::fs::write(dir.join(".moe").join("worktree.toml"), "run = \"cargo run -- --port $PORT\"\n").unwrap();
        assert_eq!(detect_dev_command(&dir).as_deref(), Some("cargo run -- --port $PORT"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_env_and_cmd_injects_port_isolation_vars() {
        let (cmd, env) = preview_env_and_cmd("npm run dev", 4123);
        assert_eq!(cmd, "npm run dev");
        assert!(env.contains(&("PORT".into(), "4123".into())));
        assert!(env.contains(&("VITE_PORT".into(), "4123".into())));
        assert!(env.contains(&("HOST".into(), "127.0.0.1".into())));
    }
}

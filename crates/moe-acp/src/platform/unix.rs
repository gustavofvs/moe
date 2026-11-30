use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

pub use std::os::unix::net::{UnixListener, UnixStream};

use super::home_dir;

pub type SocketId = u64;

pub fn run_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home_dir().join("Library/Application Support/Moe/run")
    }
    #[cfg(not(target_os = "macos"))]
    {
        dirs::data_dir().unwrap_or_else(|| home_dir().join(".local/share")).join("moe/run")
    }
}

pub fn logs_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home_dir().join("Library/Logs/Moe")
    }
    #[cfg(not(target_os = "macos"))]
    {
        dirs::state_dir().or_else(dirs::data_dir).unwrap_or_else(|| home_dir().join(".local/state")).join("moe/logs")
    }
}

pub fn configure_background_command(_cmd: &mut Command) {}

pub fn configure_child(cmd: &mut Command, own_group: bool) {
    if own_group {
        cmd.process_group(0);
    }
}

pub fn configure_detached(cmd: &mut Command) {
    cmd.process_group(0);
}

pub struct ProcessGroup;

impl ProcessGroup {
    pub fn attach(_child: &Child) -> Self {
        Self
    }

    pub fn kill_tree(&self, child: &mut Child) {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        kill_group(child.id());
        let _ = child.kill();
    }

    pub fn kill_descendants_after_exit(&self, pid: u32) {
        kill_group(pid);
    }
}

/// SIGKILL to the agent's own process group (it leads it; never the holder's group).
#[allow(unsafe_code)]
fn kill_group(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        // SAFETY: a plain libc call with no pointers.
        unsafe { libc::killpg(pid, libc::SIGKILL) };
    }
}

pub fn restrict_dir_permissions(dir: &Path) -> std::io::Result<()> {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

pub fn socket_id(path: &Path) -> Option<SocketId> {
    std::fs::symlink_metadata(path).ok().map(|m| m.ino())
}

pub fn remove_if_same_id(path: &Path, id: SocketId) {
    if socket_id(path) == Some(id) {
        let _ = std::fs::remove_file(path);
    }
}

/// The user's login-shell PATH (fish, zsh, bash…), read once. Apps opened from Finder or the
/// Dock get a minimal PATH, and tools set up only in the user's shell (e.g. `fish_user_paths` with
/// Homebrew's rustup) would be missing for agents and gates.
pub fn login_path() -> &'static str {
    static PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        // fish, zsh and bash all print a quoted "$PATH" joined by ':'.
        let child = Command::new(&shell)
            .args(["-l", "-c", "printf %s \"$PATH\""])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut child) = child else { return String::new() };
        let started = std::time::Instant::now();
        // A login shell that hangs (a prompt in its rc) must not hang Moe.
        while child.try_wait().ok().flatten().is_none() {
            if started.elapsed() > std::time::Duration::from_secs(3) {
                let _ = child.kill();
                tracing::warn!(%shell, "login shell PATH timed out; using the built-in list");
                return String::new();
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut out = String::new();
        if let Some(mut o) = child.stdout.take() {
            let _ = std::io::Read::read_to_string(&mut o, &mut out);
        }
        tracing::info!(%shell, entries = out.split(':').count(), "login shell PATH read");
        out.trim().to_string()
    })
}

/// Apps opened from Finder get a minimal PATH: add the user's login-shell PATH and the usual
/// install places so `cargo`, `npx`, `node`, `agy` and `claude` resolve.
pub fn search_path() -> String {
    let home = home_dir();
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(std::env::split_paths(login_path()).filter(|d| d.is_absolute()));
    dirs.extend([
        home.join(".local/bin"),
        home.join(".local/share/mise/shims"),
        home.join(".bun/bin"),
        home.join(".cargo/bin"),
        home.join(".volta/bin"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/usr/bin".into(),
        "/bin".into(),
    ]);
    // mise without shims: newest installed node.
    if let Ok(rd) = std::fs::read_dir(home.join(".local/share/mise/installs/node")) {
        let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("bin")).collect();
        v.sort();
        dirs.extend(v.into_iter().rev());
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    std::env::join_paths(dirs).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Full path of `bin` on [`search_path`], if it exists.
pub fn which(bin: &str) -> Option<PathBuf> {
    if bin.contains('/') {
        return Some(PathBuf::from(bin)).filter(|p| p.is_file());
    }
    std::env::split_paths(&search_path()).map(|d| d.join(bin)).find(|p| p.is_file())
}

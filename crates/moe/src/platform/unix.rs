use std::ffi::OsStr;
use std::io::{self, Read};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub fn configure_background_command(_cmd: &mut Command) {}

pub fn open_path(target: &OsStr) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let bin = "open";
    #[cfg(not(target_os = "macos"))]
    let bin = "xdg-open";
    Command::new(bin).arg(target).spawn().map(|_| ())
}

pub fn open_in_app(dir: &Path, app: Option<&str>) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let mut c = Command::new("open");
        if let Some(a) = app {
            c.args(["-a", a]);
        }
        c.arg(dir).spawn().map(|_| ())
    }
    #[cfg(not(target_os = "macos"))]
    {
        match app {
            None => open_path(dir.as_os_str()),
            Some("Terminal") => {
                let term = std::env::var("TERMINAL").unwrap_or_else(|_| "x-terminal-emulator".into());
                Command::new(term).current_dir(dir).spawn().map(|_| ())
            }
            Some(name) => {
                let bin = match name {
                    "Visual Studio Code" => "code",
                    "Cursor" => "cursor",
                    "Zed" => "zed",
                    other => other,
                };
                Command::new(bin).arg(dir).spawn().map(|_| ())
            }
        }
    }
}

pub fn installed_editors() -> Vec<&'static str> {
    #[cfg(target_os = "macos")]
    {
        ["Zed", "Visual Studio Code", "Cursor", "Xcode"]
            .into_iter()
            .filter(|a| Path::new(&format!("/Applications/{a}.app")).exists())
            .collect()
    }
    #[cfg(not(target_os = "macos"))]
    {
        [("Zed", "zed"), ("Visual Studio Code", "code"), ("Cursor", "cursor")]
            .into_iter()
            .filter(|(_, bin)| moe_acp::which(bin).is_some())
            .map(|(label, _)| label)
            .collect()
    }
}

pub fn relaunch(exe: &Path) -> io::Result<()> {
    // …/Moe.app/Contents/MacOS/moe → …/Moe.app; outside a bundle, run the binary again.
    let bundle = exe.ancestors().nth(3).filter(|b| b.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf);
    let cmd = match &bundle {
        Some(b) => format!("sleep 1; /usr/bin/open -n {}", shell_quote(&b.display().to_string())),
        None => format!("sleep 1; {} >/dev/null 2>&1 &", shell_quote(&exe.display().to_string())),
    };
    tracing::info!(%cmd, "restarting Moe");
    Command::new("/bin/sh")
        .arg("-c")
        .arg(&cmd)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

pub fn shutdown_tray() {}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub struct KeepAwake(#[allow(dead_code)] Option<Child>);

impl KeepAwake {
    pub fn start() -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        {
            Command::new("caffeinate")
                .args(["-i", "-w", &std::process::id().to_string()])
                .spawn()
                .map(|c| Self(Some(c)))
                .map_err(|e| format!("caffeinate failed: {e}"))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(Self(None))
        }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
        }
    }
}

pub fn link_dir(src: &Path, dst: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}

pub fn shell_command(script: &str, login: bool) -> Command {
    if login {
        let mut c = Command::new("/bin/zsh");
        c.args(["-lc", script]);
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", script]);
        c
    }
}

pub fn run_in_process_group(mut command: Command, label: &str, timeout: Duration) -> Result<(ExitStatus, String, String), String> {
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{label} did not start: {e}"))?;
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            r.map(|mut r| {
                let mut b = String::new();
                let _ = r.read_to_string(&mut b);
                b
            })
            .unwrap_or_default()
        })
    };
    let (out, err) = (drain(child.stdout.take().map(|r| Box::new(r) as _)), drain(child.stderr.take().map(|r| Box::new(r) as _)));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if Instant::now() >= deadline => {
                let _ = Command::new("/bin/kill").args(["-KILL", "--", &format!("-{}", child.id())]).status();
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("{label} timed out after {}s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => break Err(format!("{label}: {e}")),
        }
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    status.map(|s| (s, out, err))
}

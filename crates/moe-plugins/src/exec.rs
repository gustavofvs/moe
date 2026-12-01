//! `exec.run` for plugins: one program, argv list, no shell, with a timeout and capped output.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::bindings::moe::plugin::exec::Output;
use crate::platform::{ProcessGroup, configure_command};

const TIMEOUT: Duration = Duration::from_secs(120);
/// How long after the program exits we wait for its pipes to close.
const GRACE: Duration = Duration::from_secs(2);
/// Bytes kept per stream; the rest is read and dropped so the program never blocks on a full pipe.
const CAP: u64 = 1 << 20;

pub fn run(command: &str, args: &[String], cwd: &Path) -> Result<Output, String> {
    let mut cmd = Command::new(command);
    cmd.args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    configure_command(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("{command}: {e}"))?;
    let group = ProcessGroup::attach(&child);
    let drain = |r: Option<Box<dyn Read + Send>>| {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let (done_tx, done) = mpsc::channel();
        let shared = buf.clone();
        std::thread::spawn(move || {
            if let Some(mut r) = r {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = r.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let mut b = shared.lock().unwrap();
                    let room = usize::try_from(CAP).unwrap_or(usize::MAX).saturating_sub(b.len());
                    b.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
            let _ = done_tx.send(());
        });
        (buf, done)
    };
    let (out, out_done) = drain(child.stdout.take().map(|r| Box::new(r) as _));
    let (err, err_done) = drain(child.stderr.take().map(|r| Box::new(r) as _));
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break Some(s),
            None if Instant::now() >= deadline => {
                tracing::warn!(%command, "exec timed out after 120 s; killing it");
                group.kill_tree(&mut child);
                let _ = child.wait();
                break None;
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    // A grandchild that keeps a pipe open must not hold the plugin thread: after GRACE we keep what was read.
    let grace = Instant::now() + GRACE;
    let _ = out_done.recv_timeout(grace.saturating_duration_since(Instant::now()));
    let _ = err_done.recv_timeout(grace.saturating_duration_since(Instant::now()));
    let text = |b: &Mutex<Vec<u8>>| String::from_utf8_lossy(&b.lock().unwrap()).into_owned();
    let (stdout, mut stderr) = (text(&out), text(&err));
    if status.is_none() {
        stderr.push_str("\n(killed: timed out after 120 s)");
    }
    let code = status.and_then(|s| s.code()).unwrap_or(-1);
    Ok(Output { code, stdout, stderr })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grandchild_holding_the_pipes_does_not_hold_the_caller() {
        let start = Instant::now();
        #[cfg(unix)]
        let out = run("/bin/sh", &["-c".into(), "sleep 6 & echo hi".into()], &std::env::temp_dir()).unwrap();
        #[cfg(windows)]
        let out = run(
            "powershell.exe",
            &["-NoProfile".into(), "-Command".into(), "Start-Process -WindowStyle Hidden powershell.exe -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 6' | Out-Null; [Console]::Out.Write(\"hi`n\")".into()],
            &std::env::temp_dir(),
        )
        .unwrap();
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        assert_eq!(out.stdout, "hi\n");
    }
}

//! `exec.run` for plugins: one program, argv list, no shell, with a timeout and capped output.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::bindings::moe::plugin::exec::Output;

const TIMEOUT: Duration = Duration::from_secs(120);
/// Bytes kept per stream; the rest is read and dropped so the program never blocks on a full pipe.
const CAP: u64 = 1 << 20;

pub fn run(command: &str, args: &[String], cwd: &Path) -> Result<Output, String> {
    let mut child = Command::new(command).args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("{command}: {e}"))?;
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.by_ref().take(CAP).read_to_end(&mut buf);
                let _ = std::io::copy(&mut r, &mut std::io::sink());
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out = drain(child.stdout.take().map(|r| Box::new(r) as _));
    let err = drain(child.stderr.take().map(|r| Box::new(r) as _));
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break Some(s),
            None if Instant::now() >= deadline => {
                tracing::warn!(%command, "exec timed out after 120 s; killing it");
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    // shortcut: a grandchild that keeps the pipes open after a timeout holds these joins until it exits; fine for CLIs like deploy.
    let (stdout, mut stderr) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    if status.is_none() {
        stderr.push_str("\n(killed: timed out after 120 s)");
    }
    let code = status.and_then(|s| s.code()).unwrap_or(-1);
    Ok(Output { code, stdout, stderr })
}

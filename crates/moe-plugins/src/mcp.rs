//! One-shot stdio MCP client for `moe.mcp_call`: initialize, call one tool, exit.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::platform::{ProcessGroup, configure_command};

const TIMEOUT: Duration = Duration::from_secs(30);

pub fn call(command: &str, args: &[String], tool: &str, arguments: &Value) -> Result<String, String> {
    call_within(command, args, tool, arguments, TIMEOUT)
}

fn call_within(command: &str, args: &[String], tool: &str, arguments: &Value, timeout: Duration) -> Result<String, String> {
    let mut cmd = Command::new(command);
    cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    configure_command(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("{command}: {e}"))?;
    let group = ProcessGroup::attach(&child);
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let msgs = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "moe", "version": env!("CARGO_PKG_VERSION")}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}),
    ];
    for m in msgs {
        writeln!(stdin, "{m}").map_err(|e| e.to_string())?;
    }
    drop(stdin);
    let out = child.stdout.take().ok_or("no stdout")?;
    // Read in a thread: a hung server must not block the plugin thread forever.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["id"] == 2
            {
                let _ = tx.send(v);
                break;
            }
        }
    });
    let reply = rx.recv_timeout(timeout);
    group.kill_tree(&mut child);
    let _ = child.wait();
    if matches!(reply, Err(mpsc::RecvTimeoutError::Timeout)) {
        tracing::warn!(%command, tool, "MCP server timed out; killed");
        return Err(format!("MCP server timed out after {} s", timeout.as_secs()));
    }
    let v = reply.map_err(|_| "MCP server closed before answering")?;
    if let Some(e) = v.get("error") {
        return Err(e["message"].as_str().unwrap_or("error").to_string());
    }
    let text = v["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();
    if v["result"]["isError"] == true {
        tracing::warn!(%command, tool, %text, "MCP tool failed");
        return Err(text);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hung_server_times_out() {
        let start = std::time::Instant::now();
        #[cfg(unix)]
        let e = call_within("/bin/sh", &["-c".into(), "exec sleep 30".into()], "t", &json!({}), Duration::from_secs(1)).unwrap_err();
        #[cfg(windows)]
        let e = call_within("powershell.exe", &["-NoProfile".into(), "-Command".into(), "Start-Sleep -Seconds 30".into()], "t", &json!({}), Duration::from_secs(1)).unwrap_err();
        assert!(e.contains("timed out"), "{e}");
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}

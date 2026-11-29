//! One-shot stdio MCP client for `moe.mcp_call`: initialize, call one tool, exit.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

pub fn call(command: &str, args: &[String], tool: &str, arguments: &Value) -> Result<String, String> {
    let mut child = Command::new(command).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("{command}: {e}"))?;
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
    let mut reply = None;
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        if let Ok(v) = serde_json::from_str::<Value>(&line)
            && v["id"] == 2
        {
            reply = Some(v);
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let v = reply.ok_or("MCP server closed before answering")?;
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

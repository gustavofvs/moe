//! Moe's own ACP adapters: `moe acp claude` and `moe acp codex` speak ACP on stdio
//! and drive the installed CLIs through their native protocols, the same ones their
//! desktop apps use:
//! - Claude Code: `claude -p` with stream-json in/out and `--permission-prompt-tool stdio`
//!   (Claude Desktop / Agent SDK control protocol).
//! - Codex: `codex app-server` (JSON-RPC, threads/turns/items).
//!
//! No Node, no third-party adapter packages.

mod claude;
mod codex;

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("unknown adapter {0} (expected claude or codex)")]
    Unknown(String),
    #[error("{0} not found on PATH")]
    NotFound(&'static str),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Backend(String),
}

pub type Result<T, E = AdapterError> = std::result::Result<T, E>;

/// Called once when a prompt's turn ends: the ACP `session/prompt` result, or an error message.
pub type Done = Box<dyn FnOnce(std::result::Result<Value, String>) + Send>;

/// One running agent conversation behind an ACP session.
pub trait Backend: Send + Sync {
    /// `choice` is Moe's model/effort pick for this turn (`_meta.moe`), when it changed.
    fn prompt(&self, blocks: &[Value], choice: &Choice, done: Done);
    fn cancel(&self);
    /// Models this agent offers, as ACP `SessionModelState`-like JSON.
    fn models(&self) -> Value;
    /// A press on a plugin UI button (Claude Code mods' `press` handle).
    fn ui_press(&self, _plugin: &str, _handle: u64) {}
    /// A user message that joins the running turn (Moe's `_moe/steer`); `reply` gets an
    /// error when there is no turn to join or the agent can't steer, and the client queues it.
    fn steer(&self, _blocks: &[Value], _message: Option<u64>, _now: bool, reply: Done) {
        reply(Err("this agent can't steer a running turn".into()));
    }
    fn change_steer(&self, _message: u64, _now: bool, reply: Done) {
        reply(Err("this agent can't change a pending steer".into()));
    }
}

/// Model and effort picked in Moe's composer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Claude's --thinking-display: summarized, highlights or omitted.
    pub thinking: Option<String>,
    /// Resume this agent session (Claude session id, Codex thread id).
    pub resume: Option<String>,
    /// Claude permission mode: default, acceptEdits, plan, bypassPermissions.
    pub permission_mode: Option<String>,
}

impl Choice {
    /// From `params._meta.moe`.
    pub fn from_meta(params: &Value) -> Self {
        let m = &params["_meta"]["moe"];
        let s = |k: &str| m[k].as_str().filter(|s| !s.is_empty() && *s != "default").map(str::to_string);
        Choice { model: s("model"), effort: s("effort"), thinking: s("thinking"), resume: s("resume"), permission_mode: s("permission_mode") }
    }
}

type Callback = Box<dyn FnOnce(Value) + Send>;

/// The ACP side: writes to the client and routes its answers to our requests.
#[derive(Clone)]
pub struct Acp {
    out: Arc<Mutex<std::io::Stdout>>,
    next: Arc<AtomicU64>,
    waiting: Arc<Mutex<HashMap<u64, Callback>>>,
}

impl Acp {
    fn new() -> Self {
        Acp { out: Arc::new(Mutex::new(std::io::stdout())), next: Arc::new(AtomicU64::new(1)), waiting: Arc::new(Mutex::new(HashMap::new())) }
    }

    fn send(&self, v: &Value) {
        let mut o = self.out.lock().unwrap();
        let _ = writeln!(o, "{v}");
        let _ = o.flush();
    }

    /// Tells Moe how to resume this session after a restart.
    pub fn resume_token(&self, session: &str, token: &str) {
        self.update(session, json!({"sessionUpdate": "session_info_update", "_meta": {"moe": {"resume": token}}}));
    }

    /// `session/update` for `session`.
    pub fn update(&self, session: &str, update: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": update}}));
    }

    /// Asks the client to pick a permission option; `cb` gets the chosen option id (None if
    /// cancelled) and the whole result (`AskUserQuestion` answers ride in its `_meta.moe.answers`).
    pub fn ask_permission(&self, session: &str, tool_call: Value, options: Value, cb: impl FnOnce(Option<String>, &Value) + Send + 'static) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.waiting.lock().unwrap().insert(
            id,
            Box::new(move |result: Value| {
                let chosen = (result["outcome"]["outcome"] == "selected").then(|| result["outcome"]["optionId"].as_str().unwrap_or_default().to_string());
                cb(chosen, &result);
            }),
        );
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {"sessionId": session, "toolCall": tool_call, "options": options}}));
    }

    fn reply(&self, id: &Value, r: std::result::Result<Value, String>) {
        match r {
            Ok(v) => self.send(&json!({"jsonrpc": "2.0", "id": id, "result": v})),
            Err(e) => self.send(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": e}})),
        }
    }
}

/// Standard allow/always/reject options.
pub fn permission_options() -> Value {
    json!([
        {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
        {"optionId": "always", "name": "Always allow", "kind": "allow_always"},
        {"optionId": "reject", "name": "Reject", "kind": "reject_once"}
    ])
}

/// ACP `McpServer` stdio entries → `(name, command, args, env)`.
pub fn mcp_entries(servers: &Value) -> Vec<(String, String, Vec<String>, Vec<(String, String)>)> {
    servers
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|s| s["command"].is_string())
                .map(|s| {
                    let strs = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                    let env = s["env"].as_array().map(|a| a.iter().map(|e| (e["name"].as_str().unwrap_or_default().to_string(), e["value"].as_str().unwrap_or_default().to_string())).collect()).unwrap_or_default();
                    (s["name"].as_str().unwrap_or("mcp").to_string(), s["command"].as_str().unwrap_or_default().to_string(), strs(&s["args"]), env)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Runs an adapter until stdin closes.
pub fn serve(kind: &str) -> Result<()> {
    if !matches!(kind, "claude" | "codex") {
        return Err(AdapterError::Unknown(kind.into()));
    }
    tracing::info!(kind, "adapter starting");
    let acp = Acp::new();
    let mut sessions: HashMap<String, Arc<dyn Backend>> = HashMap::new();
    let mut n = 0u64;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else { continue };
        let method = msg["method"].as_str().unwrap_or_default();
        let id = msg.get("id").cloned();
        let p = &msg["params"];
        match (method, id) {
            ("initialize", Some(id)) => acp.reply(&id, Ok(json!({
                "protocolVersion": 1,
                "agentCapabilities": {"loadSession": false, "promptCapabilities": {"image": true, "audio": false, "embeddedContext": true}},
                "agentInfo": {"name": format!("moe-{kind}"), "version": env!("CARGO_PKG_VERSION")},
                "authMethods": []
            }))),
            ("session/new", Some(id)) => {
                n += 1;
                let sid = format!("{kind}-{n}");
                let cwd = PathBuf::from(p["cwd"].as_str().unwrap_or("."));
                let mcp = mcp_entries(&p["mcpServers"]);
                let choice = Choice::from_meta(p);
                tracing::info!(?choice, "session/new");
                let made: Result<Arc<dyn Backend>> = match kind {
                    "claude" => claude::Claude::start(acp.clone(), sid.clone(), &cwd, &mcp, &choice).map(|b| b as Arc<dyn Backend>),
                    _ => codex::Codex::start(acp.clone(), sid.clone(), &cwd, &mcp, &choice).map(|b| b as Arc<dyn Backend>),
                };
                match made {
                    Ok(b) => {
                        let models = b.models();
                        sessions.insert(sid.clone(), b);
                        acp.reply(&id, Ok(json!({"sessionId": sid, "models": models})));
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "backend failed to start");
                        acp.reply(&id, Err(e.to_string()));
                    }
                }
            }
            ("session/prompt", Some(id)) => {
                let sid = p["sessionId"].as_str().unwrap_or_default();
                match sessions.get(sid) {
                    Some(b) => {
                        let acp2 = acp.clone();
                        let blocks = p["prompt"].as_array().cloned().unwrap_or_default();
                        b.prompt(&blocks, &Choice::from_meta(p), Box::new(move |r| acp2.reply(&id, r)));
                    }
                    None => acp.reply(&id, Err(format!("unknown session {sid}"))),
                }
            }
            // Moe extension: a message for the turn in progress.
            ("_moe/steer", Some(id)) => {
                let sid = p["sessionId"].as_str().unwrap_or_default();
                match sessions.get(sid) {
                    Some(b) => {
                        let acp2 = acp.clone();
                        let blocks = p["prompt"].as_array().cloned().unwrap_or_default();
                        b.steer(&blocks, p["messageId"].as_u64(), p["now"] == true, Box::new(move |r| acp2.reply(&id, r)));
                    }
                    None => acp.reply(&id, Err(format!("unknown session {sid}"))),
                }
            }
            ("_moe/change_steer", Some(id)) => {
                match (sessions.get(p["sessionId"].as_str().unwrap_or_default()), p["messageId"].as_u64()) {
                    (Some(b), Some(message)) => {
                        let acp2 = acp.clone();
                        b.change_steer(message, p["now"] == true, Box::new(move |r| acp2.reply(&id, r)));
                    }
                    _ => acp.reply(&id, Err("unknown session or missing messageId".into())),
                }
            }
            // Moe extension: a plugin band's button was pressed.
            ("_moe/ui_press", None) => {
                if let Some(b) = sessions.get(p["sessionId"].as_str().unwrap_or_default()) {
                    b.ui_press(p["plugin"].as_str().unwrap_or_default(), p["handle"].as_u64().unwrap_or_default());
                }
            }
            ("session/cancel", None) => {
                if let Some(b) = sessions.get(p["sessionId"].as_str().unwrap_or_default()) {
                    b.cancel();
                }
            }
            // Answers to our permission requests.
            ("", Some(id)) => {
                if let Some(cb) = id.as_u64().and_then(|i| acp.waiting.lock().unwrap().remove(&i)) {
                    cb(msg.get("result").cloned().unwrap_or(json!({"outcome": {"outcome": "cancelled"}})));
                }
            }
            (m, Some(id)) => acp.reply(&id, Err(format!("method not supported: {m}"))),
            (m, None) => tracing::debug!(method = m, "notification ignored"),
        }
    }
    tracing::info!(kind, "client closed stdin; adapter exiting");
    Ok(())
}

/// `/bin/zsh -lc 'cargo test'` or `/bin/zsh -c 'ls'` → `cargo test` / `ls`: the shell wrapper is noise in the UI.
pub fn display_command(c: &str) -> String {
    let Some((exe, args)) = c.split_once(char::is_whitespace) else { return c.to_string() };
    let shell = exe.trim_matches(['\'', '"']).rsplit(['/', '\\']).next().unwrap_or(exe);
    let prefixes: &[&str] = match shell {
        "sh" | "bash" | "zsh" | "fish" | "dash" => &["-lc ", "-c ", "-l -c "],
        "cmd" | "cmd.exe" => &["/D /S /C ", "/d /s /c ", "/C ", "/c "],
        "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe" => &["-Command ", "-NoProfile -Command ", "-NoProfile -NonInteractive -Command "],
        _ => return c.to_string(),
    };
    for prefix in prefixes {
        if let Some(rest) = args.trim_start().strip_prefix(prefix) {
            let r = rest.trim();
            return r.strip_prefix('\'').and_then(|x| x.strip_suffix('\''))
                .or_else(|| r.strip_prefix('"').and_then(|x| x.strip_suffix('"')))
                .unwrap_or(r).to_string();
        }
    }
    c.to_string()
}

/// Text of an ACP prompt block, for backends without rich input.
pub fn block_text(b: &Value) -> Option<String> {
    match b["type"].as_str()? {
        "text" => b["text"].as_str().map(str::to_string),
        "resource_link" => b["uri"].as_str().map(|u| format!("@{u}")),
        "resource" => b["resource"]["text"].as_str().map(str::to_string),
        _ => None,
    }
}

/// "server: tool" for an MCP call, as Claude Desktop labels it: the server's own title for the tool
/// when it says more than the wire name, else the wire name made readable (`list_tasks` → "list tasks").
pub(crate) fn mcp_label(server: &str, tool: &str, display: Option<&str>) -> String {
    let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let display = display.map(|d| d.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|d| !d.is_empty() && squash(d) != squash(tool));
    let name = display.unwrap_or_else(|| humanize(tool));
    let prefix = format!("{}: ", server.split('_').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "));
    // A title that already starts with the server does not repeat it.
    let name = match name.get(prefix.len()..) {
        Some(rest) if !rest.is_empty() && name[..prefix.len()].eq_ignore_ascii_case(&prefix) => rest.to_string(),
        _ => name,
    };
    prefix + &name
}

/// Desktop's humanizer: split on `_ . - : space` (or camelCase when there are none), lower-case
/// every word but those with inner capitals ("GitHub").
fn humanize(tool: &str) -> String {
    let seps = ['_', '.', '-', ':', ' '];
    let t = if tool.chars().any(char::is_lowercase) { tool.to_string() } else { tool.to_lowercase() };
    let t = if t.contains(seps) {
        t
    } else {
        let mut out = String::new();
        let mut prev_low = false;
        for c in t.chars() {
            if c.is_uppercase() && prev_low {
                out.push(' ');
            }
            prev_low = c.is_lowercase() || c.is_ascii_digit();
            out.push(c);
        }
        out
    };
    let words: Vec<String> = t.split(seps).filter(|w| !w.is_empty()).map(|w| if w.chars().skip(1).any(char::is_uppercase) { w.to_string() } else { w.to_lowercase() }).collect();
    if words.is_empty() { tool.to_string() } else { words.join(" ") }
}

/// Reads JSON lines from a child's stdout until it closes.
pub(crate) fn read_lines(r: impl std::io::Read + Send + 'static, mut f: impl FnMut(Value) + Send + 'static, on_end: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(r).lines() {
            let Ok(line) = line else { break };
            if let Ok(v) = serde_json::from_str::<Value>(line.trim()) { f(v) } else { tracing::debug!(%line, "non-JSON backend line") }
        }
        on_end();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_entries_flatten_env() {
        let v = json!([{"name": "backboard", "command": "/bin/bb", "args": ["mcp"], "env": [{"name": "A", "value": "1"}]}, {"name": "http", "type": "http", "url": "x"}]);
        let e = mcp_entries(&v);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0], ("backboard".into(), "/bin/bb".into(), vec!["mcp".into()], vec![("A".into(), "1".into())]));
    }

    #[test]
    fn mcp_labels() {
        assert_eq!(mcp_label("backboard", "list_tasks", None), "backboard: list tasks");
        assert_eq!(mcp_label("acme-orders", "get_order_by_id", None), "acme-orders: get order by id");
        assert_eq!(mcp_label("claude_ai_Linear", "list_issues", None), "claude ai Linear: list issues");
        assert_eq!(mcp_label("gh", "search_GitHub_repos", None), "gh: search GitHub repos");
        assert_eq!(mcp_label("x", "getIssue", None), "x: get issue");
        assert_eq!(mcp_label("x", "LIST_ALL", None), "x: list all");
        // The server's title wins only when it says more than the wire name.
        assert_eq!(mcp_label("backboard", "list_tasks", Some("List tasks")), "backboard: list tasks");
        assert_eq!(mcp_label("backboard", "add_task", Some("Add a  task\n")), "backboard: Add a task");
        assert_eq!(mcp_label("backboard", "add_task", Some("Backboard: Create task")), "backboard: Create task");
        assert_eq!(mcp_label("backboard", "add_task", Some("  ")), "backboard: add task");
    }
}

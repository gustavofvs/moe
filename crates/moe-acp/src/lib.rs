//! Agent Client Protocol (v1) client: newline-delimited JSON-RPC over an agent's stdio.
//!
//! Plain threads and channels, no async runtime, so the GPUI app can await the
//! oneshots on its own executor. Updates are handed over as raw JSON; parsing them
//! into chat items is moe-core's job.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use futures::channel::{mpsc, oneshot};
use serde_json::{Value, json};

#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    #[error("{0} not found (looked in PATH, ~/.local/bin, Homebrew, mise)")]
    NotFound(String),
    #[error("could not start {bin}: {source}")]
    Spawn { bin: String, source: std::io::Error },
    #[error("the agent process has no {0} pipe")]
    Pipe(&'static str),
    #[error("agent exited")]
    Exited,
    #[error("{message}")]
    Rpc { code: i64, message: String },
    #[error("unexpected reply: {0}")]
    Protocol(&'static str),
}

pub type Result<T, E = AcpError> = std::result::Result<T, E>;

/// The agents Moe can drive on day 1.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum AgentKind {
    Agy,
    Claude,
    Codex,
}

impl AgentKind {
    pub const ALL: [AgentKind; 3] = [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy];

    pub fn name(self) -> &'static str {
        match self {
            AgentKind::Agy => "Antigravity",
            AgentKind::Claude => "Claude Code",
            AgentKind::Codex => "Codex",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            AgentKind::Agy => "agy",
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.code() == s)
    }

    /// Program and arguments that start the agent's ACP server on stdio.
    /// `MOE_ACP_<CODE>` (e.g. `MOE_ACP_CLAUDE="my-acp --flag"`) overrides it.
    pub fn command(self) -> (String, Vec<String>) {
        if let Ok(custom) = std::env::var(format!("MOE_ACP_{}", self.code().to_uppercase())) {
            let mut parts = custom.split_whitespace().map(str::to_string);
            if let Some(bin) = parts.next() {
                return (bin, parts.collect());
            }
        }
        match self {
            AgentKind::Agy => ("agy".into(), vec!["acp".into()]),
            // Moe's own adapters (crate moe-adapters), run as `moe acp <agent>`.
            AgentKind::Claude | AgentKind::Codex => {
                let exe = std::env::current_exe().map_or_else(|_| "moe".into(), |p| p.display().to_string());
                (exe, vec!["acp".into(), self.code().into()])
            }
        }
    }
}

/// What the agent sends without being asked.
#[derive(Debug)]
pub enum Event {
    /// `session/update` params: `{sessionId, update: {sessionUpdate, ...}}`.
    Update(Value),
    /// `session/request_permission`; answer with [`Client::respond`] using `id`.
    Permission { id: Value, params: Value },
    /// The process ended; the text is the tail of its stderr.
    Exited(String),
    /// `session/load` finished: updates before this were history being replayed.
    Loaded,
}

type Reply = oneshot::Receiver<Result<Value>>;
type Pending = Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>;

pub struct Client {
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    next: AtomicU64,
    pending: Pending,
}

/// Apps opened from Finder get a minimal PATH; add the usual install places so
/// `npx`, `node`, `agy` and `claude` resolve.
pub fn search_path() -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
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

impl Client {
    /// Starts the agent in `cwd`; updates and permission requests go to `events`.
    pub fn spawn(kind: AgentKind, cwd: &Path, events: mpsc::UnboundedSender<Event>) -> Result<Arc<Self>> {
        let (bin, args) = kind.command();
        tracing::info!(agent = kind.code(), "spawning agent");
        Self::spawn_command(&bin, &args, cwd, events)
    }

    /// Starts any ACP agent program.
    pub fn spawn_command(bin: &str, args: &[String], cwd: &Path, events: mpsc::UnboundedSender<Event>) -> Result<Arc<Self>> {
        let path = search_path();
        let exe = which(bin).ok_or_else(|| AcpError::NotFound(bin.to_string()))?;
        let mut child = Command::new(exe)
            .args(args)
            .current_dir(cwd)
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| AcpError::Spawn { bin: bin.to_string(), source })?;
        tracing::info!(bin = %bin, ?args, cwd = %cwd.display(), "agent process started");
        let stdin = child.stdin.take().ok_or(AcpError::Pipe("stdin"))?;
        let stdout = child.stdout.take().ok_or(AcpError::Pipe("stdout"))?;
        let mut stderr = child.stderr.take().ok_or(AcpError::Pipe("stderr"))?;
        let client = Arc::new(Client { stdin: Mutex::new(stdin), child: Mutex::new(child), next: AtomicU64::new(1), pending: Mutex::new(HashMap::new()) });

        let tail = Arc::new(Mutex::new(String::new()));
        let tail_w = tail.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut t = tail_w.lock().unwrap();
                t.push_str(&String::from_utf8_lossy(&buf[..n]));
                let len = t.len();
                if len > 4000 {
                    let cut = t.char_indices().map(|(i, _)| i).find(|&i| i >= len - 4000).unwrap_or(0);
                    t.drain(..cut);
                }
            }
        });

        let weak = Arc::downgrade(&client);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
                    tracing::debug!(%line, "non-JSON line from agent");
                    continue;
                };
                if !dispatch(&weak, &events, msg) {
                    break;
                }
            }
            if let Some(c) = weak.upgrade() {
                for (_, tx) in c.pending.lock().unwrap().drain() {
                    let _ = tx.send(Err(AcpError::Exited));
                }
            }
            let tail = tail.lock().unwrap().trim().to_string();
            tracing::info!(stderr_tail = %tail.lines().last().unwrap_or_default(), "agent exited");
            let _ = events.unbounded_send(Event::Exited(tail));
        });
        Ok(client)
    }

    fn send(&self, v: &Value) {
        let mut w = self.stdin.lock().unwrap();
        let _ = writeln!(w, "{v}");
        let _ = w.flush();
    }

    /// Sends a request; the receiver resolves with `result` or the error message.
    pub fn request(&self, method: &str, params: Value) -> Reply {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        rx
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Answers a request the agent made (permission prompts).
    pub fn respond(&self, id: Value, result: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    /// `initialize` then `session/new` (or `session/load` to resume an agent that
    /// supports it); returns the agent's session id and the result (models, modes).
    /// `meta` goes in `_meta.moe` (model, effort, resume token).
    pub async fn open_session(&self, cwd: &Path, mcp_servers: Vec<Value>, meta: Value) -> Result<(String, Value)> {
        let caps = json!({"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false});
        let init = flat(self.request("initialize", json!({"protocolVersion": 1, "clientCapabilities": caps, "clientInfo": {"name": "moe", "title": "Moe", "version": env!("CARGO_PKG_VERSION")}})).await)?;
        let can_load = init["agentCapabilities"]["loadSession"] == true;
        if let (true, Some(id)) = (can_load, meta["resume"].as_str()) {
            tracing::info!(session = id, "session/load");
            let r = flat(self.request("session/load", json!({"sessionId": id, "cwd": cwd, "mcpServers": mcp_servers})).await)?;
            return Ok((id.to_string(), r));
        }
        let s = flat(self.request("session/new", json!({"cwd": cwd, "mcpServers": mcp_servers, "_meta": {"moe": meta}})).await)?;
        let id = s["sessionId"].as_str().map(str::to_string).ok_or(AcpError::Protocol("session/new returned no sessionId"))?;
        Ok((id, s))
    }

    /// `session/prompt`; resolves when the turn ends with `{stopReason, usage?}`.
    pub fn prompt(&self, session_id: &str, blocks: Vec<Value>, meta: Value) -> Reply {
        self.request("session/prompt", json!({"sessionId": session_id, "prompt": blocks, "_meta": {"moe": meta}}))
    }

    pub fn cancel(&self, session_id: &str) {
        self.notify("session/cancel", json!({"sessionId": session_id}));
    }
}

/// Flattens a cancelled oneshot into the same error type.
pub fn flat(r: std::result::Result<Result<Value>, oneshot::Canceled>) -> Result<Value> {
    r.map_err(|_| AcpError::Exited)?
}

/// Routes one message from the agent. Returns false when nobody listens anymore.
fn dispatch(weak: &Weak<Client>, events: &mpsc::UnboundedSender<Event>, msg: Value) -> bool {
    let Some(client) = weak.upgrade() else { return false };
    let method = msg.get("method").and_then(Value::as_str);
    match (method, msg.get("id")) {
        (Some("session/update"), None) => events.unbounded_send(Event::Update(msg["params"].clone())).is_ok(),
        (Some("session/request_permission"), Some(id)) => events.unbounded_send(Event::Permission { id: id.clone(), params: msg["params"].clone() }).is_ok(),
        // We advertise no fs/terminal capabilities, so anything else is unexpected.
        (Some(m), Some(id)) => {
            tracing::warn!(method = m, "agent made a request moe does not handle");
            client.send(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("moe does not handle {m}")}}));
            true
        }
        (Some(_), None) => true,
        (None, Some(id)) => {
            if let Some(tx) = id.as_u64().and_then(|id| client.pending.lock().unwrap().remove(&id)) {
                let r = match msg.get("error") {
                    Some(e) => Err(AcpError::Rpc { code: e["code"].as_i64().unwrap_or(0), message: error_text(e) }),
                    None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = tx.send(r);
            }
            true
        }
        (None, None) => true,
    }
}

fn error_text(e: &Value) -> String {
    let msg = e["message"].as_str().unwrap_or("error");
    match e.get("data") {
        Some(Value::String(d)) => format!("{msg}: {d}"),
        Some(d) if !d.is_null() => format!("{msg}: {d}"),
        _ => msg.to_string(),
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.lock().unwrap().kill();
    }
}

/// Permission answer for the option the user picked.
pub fn permission_selected(option_id: &str) -> Value {
    json!({"outcome": {"outcome": "selected", "optionId": option_id}})
}

pub fn permission_cancelled() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_have_commands_and_codes_round_trip() {
        for a in AgentKind::ALL {
            assert!(!a.command().0.is_empty());
            assert_eq!(AgentKind::from_code(a.code()), Some(a));
        }
    }

    #[test]
    fn errors_keep_their_data() {
        assert_eq!(error_text(&json!({"code": -32000, "message": "Authentication required"})), "Authentication required");
        assert_eq!(error_text(&json!({"message": "bad", "data": "why"})), "bad: why");
    }

    /// A fake agent written in sh: answers initialize, session/new and one prompt,
    /// streaming an update in between.
    #[test]
    fn talks_to_a_stdio_agent() {
        let script = r#"read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read l; echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'
read l; echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'"#;
        let (tx, mut rx) = mpsc::unbounded();
        let dir = std::env::temp_dir().join(format!("moe-acp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("agent.sh");
        std::fs::write(&file, script).unwrap();
        let c = Client::spawn_command("/bin/sh", &[file.display().to_string()], &dir, tx).unwrap();
        let (sid, _) = futures::executor::block_on(c.open_session(&dir, vec![], json!({}))).unwrap();
        assert_eq!(sid, "s1");
        let done = futures::executor::block_on(c.prompt(&sid, vec![json!({"type": "text", "text": "hello"})], json!({}))).unwrap().unwrap();
        assert_eq!(done["stopReason"], "end_turn");
        let first = futures::executor::block_on(futures::StreamExt::next(&mut rx)).unwrap();
        assert!(matches!(first, Event::Update(v) if v["update"]["content"]["text"] == "hi"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

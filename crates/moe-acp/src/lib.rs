//! Agent Client Protocol (v1) client: newline-delimited JSON-RPC over an agent's stdio.
//!
//! Plain threads and channels, no async runtime, so the GPUI app can await the
//! oneshots on its own executor. Updates are handed over as raw JSON; parsing them
//! into chat items is moe-core's job.

pub mod hold;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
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
    #[error("agent holder: {0}")]
    Hold(String),
    #[error("holder socket: {0}")]
    Socket(#[from] std::io::Error),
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
    /// A response to a request id this client never sent (e.g. the `session/prompt`
    /// result of a turn that ended while Moe was away).
    Orphan(Value),
    /// Holder sequence of the last line handled: sent after the event(s) that line produced, so
    /// whoever applies events can persist the replay point only once they are really applied.
    Seq(u64),
}

type Reply = oneshot::Receiver<Result<Value>>;
type Pending = Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>;

pub struct Client {
    writer: Mutex<Box<dyn Write + Send>>,
    /// The agent process when this client owns it; None when attached to a holder.
    child: Mutex<Option<Child>>,
    sock: Option<UnixStream>,
    next: AtomicU64,
    seq: AtomicU64,
    pending: Pending,
}

/// First request id of a client attached to a holder: microseconds since the epoch
/// (stays below 2^53, so JS agents keep it exact), so ids never repeat across restarts of Moe.
fn id_base() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_micros() as u64)
}

/// Collects the tail (last ~4 KB) of a pipe on its own thread.
pub(crate) fn tail_collector(mut stderr: impl Read + Send + 'static) -> Arc<Mutex<String>> {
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
    tail
}

/// Starts the agent process with piped stdio and the usual PATH.
/// `own_group`: the agent leads its own process group, so its descendants can be killed with it.
pub(crate) fn start_child(bin: &str, args: &[String], cwd: &Path, own_group: bool) -> Result<Child> {
    start_child_with_env(bin, args, cwd, own_group, &[])
}

pub(crate) fn start_child_with_env(bin: &str, args: &[String], cwd: &Path, own_group: bool, extra_env: &[(String, String)]) -> Result<Child> {
    let exe = which(bin).ok_or_else(|| AcpError::NotFound(bin.to_string()))?;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .current_dir(cwd)
        .env("PATH", search_path())
        .envs(extra_env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if own_group {
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    }
    let child = cmd
        .spawn()
        .map_err(|source| AcpError::Spawn { bin: bin.to_string(), source })?;
    tracing::info!(bin = %bin, ?args, cwd = %cwd.display(), "agent process started");
    Ok(child)
}

/// The user's login-shell PATH (fish, zsh, bash…), read once. Apps opened from Finder or the
/// Dock get a minimal PATH, and tools set up only in the user's shell (e.g. `fish_user_paths` with
/// Homebrew's rustup) would be missing for agents and gates.
fn login_path() -> &'static str {
    static PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        // fish, zsh and bash all print a quoted "$PATH" joined by ':'.
        let child = std::process::Command::new(&shell).args(["-l", "-c", "printf %s \"$PATH\""]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn();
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
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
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

impl Client {
    /// Starts the agent in `cwd`; updates and permission requests go to `events`.
    pub fn spawn(kind: AgentKind, cwd: &Path, events: mpsc::UnboundedSender<Event>) -> Result<Arc<Self>> {
        Self::spawn_with_env(kind, cwd, events, &[])
    }

    /// Starts the agent in `cwd` with extra environment variables (e.g. profile config dirs).
    pub fn spawn_with_env(kind: AgentKind, cwd: &Path, events: mpsc::UnboundedSender<Event>, extra_env: &[(String, String)]) -> Result<Arc<Self>> {
        let (bin, args) = kind.command();
        tracing::info!(agent = kind.code(), "spawning agent");
        Self::spawn_command_with_env(&bin, &args, cwd, events, extra_env)
    }

    fn new(writer: Box<dyn Write + Send>, child: Option<Child>, sock: Option<UnixStream>, first_id: u64, seq: u64) -> Arc<Self> {
        Arc::new(Client { writer: Mutex::new(writer), child: Mutex::new(child), sock, next: AtomicU64::new(first_id), seq: AtomicU64::new(seq), pending: Mutex::new(HashMap::new()) })
    }

    /// Starts any ACP agent program.
    pub fn spawn_command(bin: &str, args: &[String], cwd: &Path, events: mpsc::UnboundedSender<Event>) -> Result<Arc<Self>> {
        Self::spawn_command_with_env(bin, args, cwd, events, &[])
    }

    /// Starts any ACP agent program with extra environment variables.
    pub fn spawn_command_with_env(bin: &str, args: &[String], cwd: &Path, events: mpsc::UnboundedSender<Event>, extra_env: &[(String, String)]) -> Result<Arc<Self>> {
        let mut child = start_child_with_env(bin, args, cwd, false, extra_env)?;
        let stdin = child.stdin.take().ok_or(AcpError::Pipe("stdin"))?;
        let stdout = child.stdout.take().ok_or(AcpError::Pipe("stdout"))?;
        let stderr = child.stderr.take().ok_or(AcpError::Pipe("stderr"))?;
        let client = Self::new(Box::new(stdin), Some(child), None, 1, 0);
        let tail = tail_collector(stderr);
        let weak = Arc::downgrade(&client);
        std::thread::spawn(move || {
            pump(&weak, &events, BufReader::new(stdout), false);
            let tail = tail.lock().unwrap().trim().to_string();
            finish(&weak, &events, tail);
        });
        Ok(client)
    }

    /// Connects to a holder (see [`hold`]) and gets every agent line after `from_seq`
    /// replayed, then the live ones. Pass the last [`Client::seq`] you persisted (0 for all).
    pub fn attach(sock: &Path, from_seq: u64) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Event>)> {
        let stream = UnixStream::connect(sock)?;
        let mut writer = stream.try_clone()?;
        writeln!(writer, "{}", json!({"moe_hold": "attach", "from": from_seq}))?;
        let client = Self::new(Box::new(writer), None, Some(stream.try_clone()?), id_base(), from_seq);
        let (tx, rx) = mpsc::unbounded();
        let weak = Arc::downgrade(&client);
        tracing::info!(sock = %sock.display(), from_seq, "attached to holder");
        std::thread::spawn(move || {
            let tail = pump(&weak, &tx, BufReader::new(stream), true).unwrap_or_default();
            finish(&weak, &tx, tail);
        });
        Ok((client, rx))
    }

    /// Sequence of the last agent line delivered as an [`Event`]; persist it and pass it to [`Client::attach`].
    pub fn seq(&self) -> u64 {
        self.seq.load(Ordering::Relaxed)
    }

    /// Ends the agent process (dropping an attached client leaves it running).
    pub fn terminate(&self) {
        if self.sock.is_some() {
            self.send(&json!({"moe_hold": "kill"}));
        } else if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }

    fn send(&self, v: &Value) {
        let mut w = self.writer.lock().unwrap();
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

    /// Moe's `_moe/steer`: `blocks` join the running turn. Errors when there is
    /// no turn to join or the agent can't steer (agy, which speaks plain ACP).
    pub fn steer(&self, session_id: &str, blocks: &[Value], message: u64, now: bool) -> Reply {
        self.request("_moe/steer", json!({"sessionId": session_id, "prompt": blocks, "messageId": message, "now": now}))
    }

    pub fn change_steer(&self, session_id: &str, message: u64, now: bool) -> Reply {
        self.request("_moe/change_steer", json!({"sessionId": session_id, "messageId": message, "now": now}))
    }

    pub fn cancel(&self, session_id: &str) {
        self.notify("session/cancel", json!({"sessionId": session_id}));
    }
}

/// Flattens a cancelled oneshot into the same error type.
pub fn flat(r: std::result::Result<Result<Value>, oneshot::Canceled>) -> Result<Value> {
    r.map_err(|_| AcpError::Exited)?
}

/// Reads agent lines until the stream ends, dispatching each. `framed` lines come from a
/// holder (`{"seq", "line"}` or `{"exit"}`); returns the exit notice text if one arrived.
fn pump(weak: &Weak<Client>, events: &mpsc::UnboundedSender<Event>, reader: impl BufRead, framed: bool) -> Option<String> {
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let (seq, raw) = if framed {
            let Ok(env) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(t) = env["exit"].as_str() {
                return Some(t.to_string());
            }
            (env["seq"].as_u64(), env["line"].as_str().unwrap_or_default().to_string())
        } else {
            (None, line)
        };
        let Some(client) = weak.upgrade() else { break };
        let open = if let Ok(msg) = serde_json::from_str::<Value>(raw.trim()) { dispatch(weak, events, msg) } else {
            tracing::debug!(line = %raw, "non-JSON line from agent");
            true
        };
        match seq {
            Some(s) => {
                client.seq.store(s, Ordering::Relaxed);
                let _ = events.unbounded_send(Event::Seq(s));
            }
            None => {
                client.seq.fetch_add(1, Ordering::Relaxed);
            }
        }
        if !open {
            break;
        }
    }
    None
}

/// The agent is gone: fail what is pending and tell the app.
fn finish(weak: &Weak<Client>, events: &mpsc::UnboundedSender<Event>, tail: String) {
    if let Some(c) = weak.upgrade() {
        for (_, tx) in c.pending.lock().unwrap().drain() {
            let _ = tx.send(Err(AcpError::Exited));
        }
    }
    tracing::info!(stderr_tail = %tail.lines().last().unwrap_or_default(), "agent exited");
    let _ = events.unbounded_send(Event::Exited(tail));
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
            let Some(tx) = id.as_u64().and_then(|id| client.pending.lock().unwrap().remove(&id)) else {
                return events.unbounded_send(Event::Orphan(msg)).is_ok();
            };
            let r = match msg.get("error") {
                Some(e) => Err(AcpError::Rpc { code: e["code"].as_i64().unwrap_or(0), message: error_text(e) }),
                None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = tx.send(r);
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
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
        if let Some(s) = &self.sock {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Permission answer for the option the user picked.
pub fn permission_selected(option_id: &str) -> Value {
    json!({"outcome": {"outcome": "selected", "optionId": option_id}})
}

/// Answer to an `AskUserQuestion` prompt: allowed, with `{question: label}` answers.
pub fn permission_answered(answers: &Value) -> Value {
    json!({"outcome": {"outcome": "selected", "optionId": "allow"}, "_meta": {"moe": {"answers": answers}}})
}

#[cfg(test)]
mod tests {

    #[test]
    fn search_path_includes_the_login_shell_path() {
        let all: Vec<PathBuf> = std::env::split_paths(&search_path()).collect();
        assert!(std::env::split_paths(login_path()).filter(|d| d.is_absolute()).all(|d| all.contains(&d)));
    }
    use super::*;

    #[test]
    fn agents_have_commands_and_codes_round_trip() {
        for a in AgentKind::ALL {
            assert_ne!(a.command().0, "");
            assert_eq!(AgentKind::from_code(a.code()), Some(a));
        }
    }

    #[test]
    fn id_base_is_time_based_and_js_safe() {
        let (a, b) = (id_base(), id_base());
        assert!(a > 1_000_000_000_000_000 && a < (1 << 53) && b >= a);
    }

    #[test]
    fn unknown_response_ids_become_orphans() {
        let c = Client::new(Box::new(std::io::sink()), None, None, 5, 0);
        let (tx, mut rx) = mpsc::unbounded();
        let mut mine = c.request("ping", json!({}));
        let weak = Arc::downgrade(&c);
        assert!(dispatch(&weak, &tx, json!({"id": 5, "result": {"ok": 1}})));
        assert_eq!(futures::executor::block_on(&mut mine).unwrap().unwrap()["ok"], 1);
        assert!(rx.try_recv().is_err(), "a known id is not an orphan");
        assert!(dispatch(&weak, &tx, json!({"id": 99, "result": {"stopReason": "end_turn"}})));
        assert!(matches!(rx.try_recv(), Ok(Event::Orphan(v)) if v["id"] == 99));
    }

    /// The replay point follows its event: a holder line produces the event, then `Seq`.
    #[test]
    fn framed_lines_report_their_seq_after_the_event() {
        let c = Client::new(Box::new(std::io::sink()), None, None, 1, 0);
        let (tx, mut rx) = mpsc::unbounded();
        let frame = json!({"seq": 7, "line": json!({"jsonrpc": "2.0", "method": "session/update", "params": {"n": 1}}).to_string()});
        pump(&Arc::downgrade(&c), &tx, std::io::Cursor::new(format!("{frame}\n")), true);
        assert!(matches!(rx.try_recv(), Ok(Event::Update(v)) if v["n"] == 1));
        assert!(matches!(rx.try_recv(), Ok(Event::Seq(7))));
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

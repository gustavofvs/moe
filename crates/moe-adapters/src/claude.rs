//! Claude Code through its stream-json protocol (what Claude Desktop and the Agent SDK use).

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::{Acp, AdapterError, Backend, Choice, Done, Result, permission_options};

struct Turn {
    done: Option<Done>,
    cancelled: bool,
    /// Steers written but not yet echoed (`--replay-user-messages`): one still pending at
    /// `result` reached the CLI after the turn ended and runs as a turn of its own.
    steers: HashMap<String, Steer>,
    changes: HashMap<String, (String, bool, Done)>,
    result: Option<Value>,
}

struct Steer {
    message: Option<u64>,
    blocks: Vec<Value>,
}

impl Turn {
    /// `claude` is gone: fail the prompt, and answer what waits on it (a `change_steer` would
    /// otherwise block Stop forever).
    fn ended(&mut self) {
        if let Some(done) = self.done.take() {
            done(Err("claude exited".into()));
        }
        self.steers.clear();
        for (_, (_, _, reply)) in self.changes.drain() {
            reply(Ok(json!({"applied": false})));
        }
    }

    /// A late steer can start its own turn. If it is withdrawn instead, finish the
    /// original prompt with the result we already received.
    fn finish(&mut self) -> bool {
        if !self.steers.is_empty() || self.result.is_none() {
            return false;
        }
        let result = self.result.take().unwrap();
        self.done.take().is_some_and(|done| {
            done(Ok(result));
            true
        })
    }
}

pub struct Claude {
    model: Mutex<Option<String>>,
    mode: Mutex<Option<String>>,
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    turn: Arc<Mutex<Turn>>,
}

/// What Claude Desktop asks the engine for: the plugin band above the prompt.
fn ui_target() -> Value {
    json!({"component": "AbovePrompt", "instance_id": "moe-above", "surface": "desktop", "props": {"maxRows": 12}})
}

/// Asks Claude Code's plugin engine to draw the band (answered as a `control_response`).
fn ask_ui(w: &Mutex<ChildStdin>) {
    let mut req = ui_target();
    req["subtype"] = json!("ui_render");
    write_line(w, &json!({"type": "control_request", "request_id": format!("moe-ui-render-{}", next_id()), "request": req}));
}

/// Asks Claude Code for its MCP servers' state and what fills the context window
/// (Claude Desktop's `mcp_status` and `get_context_usage`); answered as `control_responses`.
fn ask_status(w: &Mutex<ChildStdin>) {
    let n = next_id();
    write_line(w, &json!({"type": "control_request", "request_id": format!("moe-st-mcp-{n}"), "request": {"subtype": "mcp_status"}}));
    write_line(w, &json!({"type": "control_request", "request_id": format!("moe-st-ctx-{n}"), "request": {"subtype": "get_context_usage"}}));
}

/// Asks for the slash commands and skills with their descriptions (the init message lists bare names).
fn ask_commands(w: &Mutex<ChildStdin>) {
    write_line(w, &json!({"type": "control_request", "request_id": format!("moe-cmds-{}", next_id()), "request": {"subtype": "initialize"}}));
}

/// The ACP update for the `initialize` `control_response` (None when it failed).
fn commands_update(r: &Value) -> Option<Value> {
    (r["subtype"] == "success").then(|| json!({"sessionUpdate": "available_commands_update", "availableCommands": r["response"]["commands"]}))
}

/// A random v4-shaped uuid, for the steer's echo (no uuid crate for one id).
fn uuid4() -> String {
    use std::hash::{BuildHasher, Hasher};
    let half = || {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(next_id());
        h.finish()
    };
    let (a, b) = (half(), half());
    format!("{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}", a >> 32, (a >> 16) & 0xffff, a & 0xfff, ((b >> 48) & 0x3fff) | 0x8000, b & 0xffff_ffff_ffff)
}

/// ACP prompt blocks → Claude message content.
fn content(blocks: &[Value]) -> Vec<Value> {
    blocks
        .iter()
        .filter_map(|b| match b["type"].as_str() {
            Some("image") => Some(json!({"type": "image", "source": {"type": "base64", "media_type": b["mimeType"], "data": b["data"]}})),
            _ => crate::block_text(b).map(|t| json!({"type": "text", "text": t})),
        })
        .collect()
}

/// A user message that joins the running turn: Claude Desktop's steer, a plain `stream-json`
/// user message with `priority: "next"` (no `control_request` exists for it).
fn steer_line(uuid: &str, blocks: &[Value], now: bool) -> Value {
    json!({"type": "user", "uuid": uuid, "priority": if now { "now" } else { "next" }, "parent_tool_use_id": null, "message": {"role": "user", "content": content(blocks)}})
}

fn next_id() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn write_line(w: &Mutex<ChildStdin>, v: &Value) {
    if let Err(e) = try_write_line(w, v) {
        tracing::warn!(error = %e, "write to claude failed");
    }
}

fn try_write_line(w: &Mutex<ChildStdin>, v: &Value) -> std::io::Result<()> {
    let mut w = w.lock().unwrap();
    writeln!(w, "{v}").and_then(|()| w.flush())
}

impl Claude {
    pub fn start(acp: Acp, sid: String, cwd: &Path, mcp: &[(String, String, Vec<String>, Vec<(String, String)>)], choice: &Choice) -> Result<Arc<Self>> {
        let bin = moe_acp::which("claude").ok_or(AdapterError::NotFound("claude"))?;
        let servers: serde_json::Map<String, Value> = mcp
            .iter()
            .map(|(name, cmd, args, env)| {
                // env arrives as (name, value) pairs; the CLI wants an object of strings.
                let env: serde_json::Map<String, Value> = env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                (name.clone(), json!({"command": cmd, "args": args, "env": env}))
            })
            .collect();
        let mut cmd = Command::new(&bin);
        cmd.args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            // Claude Code predicts the next user prompt after each turn (a `prompt_suggestion` message).
            "--prompt-suggestions",
            "true",
            "--permission-prompt-tool",
            "stdio",
            // Lets a later set_permission_mode bypassPermissions through (Claude Desktop passes it too).
            "--allow-dangerously-skip-permissions",
            // Echoes each user message (with our uuid) when the CLI takes it in: how a steer is known to have joined.
            "--replay-user-messages",
        ]);
        if !servers.is_empty() {
            cmd.args(["--mcp-config", &json!({"mcpServers": servers}).to_string()]);
        }
        if let Some(m) = &choice.model {
            cmd.args(["--model", m]);
        }
        if let Some(e) = &choice.effort {
            cmd.args(["--effort", e]);
        }
        if let Some(m) = &choice.permission_mode {
            cmd.args(["--permission-mode", m]);
        }
        if let Some(r) = &choice.resume {
            tracing::info!(session = %r, "resuming claude session");
            cmd.args(["--resume", r]);
        }
        // Without this, -p sends no thinking text at all (Claude Desktop passes it too).
        let thinking = choice.thinking.as_deref().filter(|t| matches!(*t, "summarized" | "highlights" | "omitted")).unwrap_or("summarized");
        cmd.args(["--thinking-display", thinking]).current_dir(cwd).env("PATH", moe_acp::search_path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        moe_acp::configure_background_command(&mut cmd);
        let mut child = cmd.spawn()?;
        tracing::info!(bin = %bin.display(), cwd = %cwd.display(), mcp = servers.len(), "claude started");
        let stdin = child.stdin.take().ok_or(AdapterError::Backend("claude has no stdin".into()))?;
        let stdout = child.stdout.take().ok_or(AdapterError::Backend("claude has no stdout".into()))?;
        let me = Arc::new(Claude { mode: Mutex::new(choice.permission_mode.clone()), model: Mutex::new(choice.model.clone()), stdin: Mutex::new(stdin), child: Mutex::new(child), turn: Arc::new(Mutex::new(Turn { done: None, cancelled: false, steers: HashMap::new(), changes: HashMap::new(), result: None })) });

        let weak = Arc::downgrade(&me);
        let turn_end = me.turn.clone();
        let mut st = Translate { acp, sid, always: Arc::new(Mutex::new(HashSet::new())), streamed_text: false, streamed_thinking: false, subagents: HashMap::new(), last_ctx_used: 0, cache_ttl_secs: None };
        crate::read_lines(
            stdout,
            move |v| {
                let Some(me) = weak.upgrade() else { return };
                st.on(&me, &v);
            },
            move || {
                tracing::warn!("claude exited");
                turn_end.lock().unwrap().ended();
            },
        );
        ask_ui(&me.stdin);
        ask_status(&me.stdin);
        ask_commands(&me.stdin);
        Ok(me)
    }
}

impl Backend for Claude {
    fn prompt(&self, blocks: &[Value], choice: &Choice, done: Done) {
        // Switching model mid-session goes through the SDK control protocol.
        if let Some(m) = &choice.model
            && self.model.lock().unwrap().as_ref() != Some(m)
        {
            tracing::info!(model = %m, "claude set_model");
            write_line(&self.stdin, &json!({"type": "control_request", "request_id": format!("moe-model-{m}"), "request": {"subtype": "set_model", "model": m}}));
            *self.model.lock().unwrap() = Some(m.clone());
        }
        if let Some(m) = &choice.permission_mode
            && self.mode.lock().unwrap().as_ref() != Some(m)
        {
            tracing::info!(mode = %m, "claude set_permission_mode");
            write_line(&self.stdin, &json!({"type": "control_request", "request_id": format!("moe-mode-{m}"), "request": {"subtype": "set_permission_mode", "mode": m}}));
            *self.mode.lock().unwrap() = Some(m.clone());
        }
        if choice.effort.is_some() {
            tracing::debug!(effort = ?choice.effort, "claude effort applies from session start only");
        }
        {
            let mut t = self.turn.lock().unwrap();
            t.done = Some(done);
            t.cancelled = false;
        }
        if let Err(e) = try_write_line(&self.stdin, &json!({"type": "user", "message": {"role": "user", "content": content(blocks)}})) {
            // A dead claude never answers: without this the prompt waits forever.
            tracing::warn!(error = %e, "prompt write to claude failed");
            self.turn.lock().unwrap().ended();
        }
    }

    fn steer(&self, blocks: &[Value], message: Option<u64>, now: bool, reply: Done) {
        let mut t = self.turn.lock().unwrap();
        if t.done.is_none() || t.cancelled {
            return reply(Err("no turn running".into()));
        }
        let uuid = uuid4();
        tracing::info!(%uuid, "claude steer");
        match try_write_line(&self.stdin, &steer_line(&uuid, blocks, now)) {
            Ok(()) => {
                t.steers.insert(uuid.clone(), Steer { message, blocks: blocks.to_vec() });
                reply(Ok(json!({"uuid": uuid, "pending": message.is_some()})));
            }
            Err(e) => reply(Err(e.to_string())),
        }
    }

    fn change_steer(&self, message: u64, now: bool, reply: Done) {
        let mut t = self.turn.lock().unwrap();
        let Some(uuid) = t.steers.iter().find(|(_, s)| s.message == Some(message)).map(|(u, _)| u.clone()) else {
            return reply(Ok(json!({"applied": false})));
        };
        let rid = format!("moe-steer-change-{}", next_id());
        match try_write_line(&self.stdin, &json!({"type": "control_request", "request_id": rid, "request": {"subtype": "cancel_async_message", "message_uuid": uuid}})) {
            Ok(()) => { t.changes.insert(rid, (uuid, now, reply)); }
            Err(e) => reply(Err(e.to_string())),
        }
    }

    fn models(&self) -> Value {
        let efforts = json!(["low", "medium", "high", "xhigh", "max"]);
        // The default is whatever Claude Code is configured to use; name it like Claude does.
        let configured = configured_model();
        let current = self.model.lock().unwrap().clone().or_else(|| configured.clone()).unwrap_or_else(|| "opus".into());
        let mut list = vec![
            json!({"modelId": "opus", "name": pretty_model("opus"), "efforts": efforts}),
            json!({"modelId": "sonnet", "name": pretty_model("sonnet"), "efforts": efforts}),
            json!({"modelId": "haiku", "name": pretty_model("haiku"), "efforts": []}),
        ];
        if !list.iter().any(|m| m["modelId"] == current.as_str()) {
            list.insert(0, json!({"modelId": current, "name": pretty_model(&current), "efforts": efforts}));
        }
        json!({"currentModelId": current, "availableModels": list})
    }

    fn ui_press(&self, plugin: &str, handle: u64) {
        tracing::info!(plugin, handle, "claude ui_press");
        write_line(&self.stdin, &json!({"type": "control_request", "request_id": format!("moe-ui-press-{}", next_id()), "request": {"subtype": "ui_press", "plugin": plugin, "handle": handle, "render": ui_target()}}));
    }

    fn cancel(&self) {
        let mut t = self.turn.lock().unwrap();
        t.cancelled = true;
        t.steers.clear();
        for (_, (_, _, reply)) in t.changes.drain() {
            reply(Ok(json!({"applied": false})));
        }
        tracing::info!("interrupting claude");
        // cancel_queued: unread steers go too, so no turn starts after Stop.
        write_line(&self.stdin, &json!({"type": "control_request", "request_id": format!("moe-int-{}", next_id()), "request": {"subtype": "interrupt", "cancel_queued": true}}));
        if let Some(result) = &mut t.result {
            result["stopReason"] = json!("cancelled");
        }
        t.finish();
    }
}

impl Drop for Claude {
    fn drop(&mut self) {
        let _ = self.child.lock().unwrap().kill();
    }
}

struct Translate {
    acp: Acp,
    sid: String,
    /// Tools the user allowed for the whole session.
    always: Arc<Mutex<HashSet<String>>>,
    /// Text came as stream deltas this message, so the final assistant message must not repeat it.
    streamed_text: bool,
    /// Thinking arrived as deltas for this message; otherwise it comes whole in the
    /// assistant message (e.g. --thinking-display highlights) and is sent from there.
    streamed_thinking: bool,
    /// Tool calls each running subagent made, keyed by its parent call.
    subagents: HashMap<String, u32>,
    /// Context tokens of the most recent single API request (not cumulative across tool calls).
    last_ctx_used: u64,
    /// Prompt cache TTL observed in `message.usage.cache_creation` (3600 for 1h, 300 for 5m).
    cache_ttl_secs: Option<u64>,
}

fn ctx_tokens(usage: &Value) -> u64 {
    ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"]
        .iter()
        .filter_map(|k| usage[k].as_u64())
        .sum()
}

fn cache_ttl_secs(usage: &Value) -> Option<u64> {
    let cc = usage.get("cache_creation")?;
    if cc["ephemeral_1h_input_tokens"].as_u64().unwrap_or(0) > 0 {
        Some(3600)
    } else if cc["ephemeral_5m_input_tokens"].as_u64().unwrap_or(0) > 0 {
        Some(300)
    } else {
        None
    }
}

/// `model` from ~/.claude/settings.json, if set.
fn configured_model() -> Option<String> {
    let home = moe_acp::home_dir();
    let text = std::fs::read_to_string(home.join(".claude/settings.json")).ok()?;
    serde_json::from_str::<Value>(&text).ok()?["model"].as_str().map(str::to_string)
}

/// "claude-opus-5-5" → "Opus 5.5", "sonnet[1m]" → "Sonnet (1M)", "opus" → "Opus".
pub(crate) fn pretty_model(id: &str) -> String {
    let (base, ctx) = id.split_once('[').map_or((id, None), |(b, r)| (b, Some(r.trim_end_matches(']').to_uppercase())));
    let base = base.trim_start_matches("claude-");
    let mut parts = base.split('-');
    let family = parts.next().unwrap_or(base);
    let version: Vec<&str> = parts.take_while(|p| p.chars().all(|c| c.is_ascii_digit()) && p.len() <= 2).collect();
    let mut name = family.chars().next().map(|c| c.to_uppercase().collect::<String>() + &family[c.len_utf8()..]).unwrap_or_default();
    if !version.is_empty() {
        name = format!("{name} {}", version.join("."));
    }
    match ctx {
        Some(c) => format!("{name} ({c})"),
        None => name,
    }
}

pub(crate) fn tool_kind(name: &str) -> &'static str {
    match name {
        "Bash" | "BashOutput" | "KillShell" | "REPL" => "execute",
        "Read" | "NotebookRead" => "read",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "edit",
        "Grep" | "Glob" | "LS" => "search",
        "WebFetch" | "WebSearch" => "fetch",
        _ => "other",
    }
}

/// `mcp__<server>__<tool>` → (server, tool); the server may hold single underscores.
pub(crate) fn mcp_parts(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix("mcp__")?.rsplit_once("__").filter(|(s, t)| !s.is_empty() && !t.is_empty())
}

/// `display` is the CLI's `tool_use_meta[].display_name` for the call, when it sent one.
pub(crate) fn tool_title(name: &str, input: &Value, display: Option<&str>) -> String {
    let s = |k: &str| input[k].as_str().unwrap_or_default();
    match name {
        "Bash" => input["description"].as_str().map_or_else(|| s("command").to_string(), str::to_string),
        "Read" | "Edit" | "MultiEdit" | "Write" => format!("{name} {}", s("file_path")),
        "Grep" | "Glob" => format!("{name} {}", s("pattern")),
        "WebFetch" => format!("Fetch {}", s("url")),
        "WebSearch" => format!("Search {}", s("query")),
        "Task" | "Agent" => format!("Agent: {}", s("description")),
        // Code Mode: one JavaScript script per call; its description says what it does.
        "REPL" => input["description"].as_str().map_or_else(|| "Script".to_string(), str::to_string),
        n if let Some((server, tool)) = mcp_parts(n) => crate::mcp_label(server, tool, display),
        n => n.to_string(),
    }
}

/// ACP tool-call content for edits: diffs from the tool input.
pub(crate) fn edit_content(name: &str, input: &Value) -> Vec<Value> {
    let path = input["file_path"].as_str().unwrap_or_default();
    match name {
        "Edit" => vec![json!({"type": "diff", "path": path, "oldText": input["old_string"], "newText": input["new_string"]})],
        "Write" => vec![json!({"type": "diff", "path": path, "oldText": null, "newText": input["content"]})],
        "MultiEdit" => input["edits"].as_array().map(|a| a.iter().map(|e| json!({"type": "diff", "path": path, "oldText": e["old_string"], "newText": e["new_string"]})).collect()).unwrap_or_default(),
        _ => vec![],
    }
}

/// ACP `tool_call` for the `tool_use` block `b` of the assistant message `v`. MCP calls carry their
/// server in `_meta.moe.server` and the CLI's display name (`tool_use_meta`) in the title.
fn tool_call(v: &Value, b: &Value) -> Value {
    let name = b["name"].as_str().unwrap_or_default();
    let input = &b["input"];
    let display = v["tool_use_meta"].as_array().and_then(|a| a.iter().find(|m| m["id"] == b["id"])).and_then(|m| m["display_name"].as_str());
    // A Code Mode script shows as its code, like a command.
    let raw = if name == "REPL" { json!({"command": input["code"], "description": input["description"]}) } else { input.clone() };
    let mut call = json!({
        "sessionUpdate": "tool_call", "toolCallId": b["id"], "title": tool_title(name, input, display), "kind": tool_kind(name),
        "status": "in_progress", "rawInput": raw, "content": edit_content(name, input),
    });
    if let Some((server, tool)) = mcp_parts(name) {
        call["_meta"] = json!({"moe": {"server": server.replace('_', " "), "tool": tool}});
    }
    call
}

/// Claude Desktop's task status (events.js `F`): killed/cancelled stop, blocked fails, the rest completes.
fn task_status(s: &str) -> &'static str {
    match s {
        "running" => "running",
        "failed" | "blocked" => "failed",
        "stopped" | "killed" | "cancelled" => "stopped",
        _ => "completed",
    }
}

/// A background-task `system` message → Moe's `_meta.moe` (`task`, or `tasks` for the live
/// list). None for anything else and for what Claude Desktop hides: spawned sessions,
/// ambient and `skip_transcript` tasks.
fn task_meta(v: &Value, at: u64) -> Option<Value> {
    let sub = v["subtype"].as_str()?;
    if sub == "background_tasks_changed" {
        let live: Vec<Value> = v["tasks"]
            .as_array()?
            .iter()
            .filter(|t| t["ambient"] != true && t["task_type"] != "spawned_session")
            .map(|t| json!({"id": t["task_id"], "kind": t["task_type"], "title": t["description"], "parent": t["parent_task_id"]}))
            .collect();
        return Some(json!({"tasks": live, "at": at}));
    }
    let event = match sub {
        "task_started" => "started",
        "task_progress" => "progress",
        "task_notification" => "done",
        "task_updated" => "updated",
        _ => return None,
    };
    if v["task_type"] == "spawned_session" || v["ambient"] == true || v["skip_transcript"] == true {
        return None;
    }
    let mut t = json!({"event": event, "id": v["task_id"].as_str()?});
    let status = if event == "updated" { &v["patch"]["status"] } else { &v["status"] };
    for (k, x) in [("kind", &v["task_type"]), ("title", &v["description"]), ("parent", &v["parent_task_id"]), ("summary", &v["summary"]), ("outputFile", &v["output_file"]), ("durationMs", &v["usage"]["duration_ms"])] {
        if !x.is_null() {
            t[k] = x.clone();
        }
    }
    if let Some(s) = status.as_str() {
        t["status"] = json!(task_status(s));
    }
    Some(json!({"task": t, "at": at}))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Tool result content (string or blocks) → ACP tool content.
pub(crate) fn result_content(c: &Value) -> Vec<Value> {
    match c {
        Value::String(s) => vec![json!({"type": "content", "content": {"type": "text", "text": s}})],
        Value::Array(a) => a
            .iter()
            .filter_map(|b| match b["type"].as_str() {
                Some("text") => Some(json!({"type": "content", "content": {"type": "text", "text": b["text"]}})),
                Some("image") => Some(json!({"type": "content", "content": {"type": "image", "mimeType": b["source"]["media_type"], "data": b["source"]["data"]}})),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

/// Extracts a short, single-line summary of a subagent tool call's input (path, command, query…).
fn subagent_tool_detail(input: &Value) -> Option<String> {
    let raw = input["file_path"]
        .as_str()
        .or_else(|| input["path"].as_str())
        .or_else(|| input["command"].as_str())
        .or_else(|| input["pattern"].as_str())
        .or_else(|| input["query"].as_str())
        .or_else(|| input["description"].as_str())
        .or_else(|| input["url"].as_str())?;
    let line = raw.lines().find(|l| !l.trim().is_empty())?.trim();
    if line.is_empty() {
        return None;
    }
    let truncated = if line.chars().count() > 80 {
        format!("{}…", line.chars().take(79).collect::<String>())
    } else {
        line.to_string()
    };
    Some(truncated)
}

/// A subagent's message (one with `parent_tool_use_id`) stays out of the main conversation, as in
/// Claude Desktop: `None` for the main agent's own messages, otherwise only the updates that record
/// the subagent's tool calls and completions on its parent Agent row ("Read · 4" + full step list).
fn subagent_updates(counts: &mut HashMap<String, u32>, v: &Value) -> Option<Vec<Value>> {
    let parent = v["parent_tool_use_id"].as_str()?;
    if !matches!(v["type"].as_str(), Some("assistant" | "user" | "stream_event")) {
        return None;
    }
    let mut out = vec![];
    if v["type"] == "assistant" {
        for b in v["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_use") {
            let name = b["name"].as_str().unwrap_or_default();
            let latest = mcp_parts(name).map_or_else(|| name.to_string(), |(server, tool)| crate::mcp_label(server, tool, None));
            let call_id = b["id"].as_str().unwrap_or_default();
            let detail = subagent_tool_detail(&b["input"]);
            let n = counts.entry(parent.to_string()).or_default();
            *n += 1;
            out.push(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": parent,
                "_meta": {"moe": {"subagent": {
                    "latest": latest,
                    "count": *n,
                    "call": {"id": call_id, "name": latest, "detail": detail}
                }}}
            }));
        }
    } else if v["type"] == "user" {
        for b in v["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
            if let Some(call_id) = b["tool_use_id"].as_str() {
                let failed = b["is_error"] == true;
                out.push(json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": parent,
                    "_meta": {"moe": {"subagent": {
                        "result": {"id": call_id, "failed": failed}
                    }}}
                }));
            }
        }
    }
    Some(out)
}

impl Translate {
    fn up(&self, u: Value) {
        self.acp.update(&self.sid, u);
    }

    fn record_usage(&mut self, usage: &Value) {
        let n = ctx_tokens(usage);
        if n > 0 {
            self.last_ctx_used = n;
        }
        if let Some(ttl) = cache_ttl_secs(usage)
            && self.cache_ttl_secs != Some(ttl)
        {
            self.cache_ttl_secs = Some(ttl);
            self.up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": {"cacheTtlSecs": ttl}}}));
        }
    }

    fn on(&mut self, me: &Arc<Claude>, v: &Value) {
        if let Some(ups) = subagent_updates(&mut self.subagents, v) {
            for u in ups {
                self.up(u);
            }
            return;
        }
        match v["type"].as_str().unwrap_or_default() {
            "system" if v["subtype"] == "init" => {
                let cmds: Vec<Value> = v["slash_commands"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(|c| json!({"name": c, "description": ""})).collect()).unwrap_or_default();
                tracing::info!(model = %v["model"], commands = cmds.len(), "claude session init");
                self.up(json!({"sessionUpdate": "available_commands_update", "availableCommands": cmds}));
                if let Some(id) = v["session_id"].as_str() {
                    self.acp.resume_token(&self.sid, id);
                }
            }
            "system" if v["subtype"] == "status" && v["status"] == "compacting" => {
                tracing::info!("claude compacting the conversation");
                self.up(json!({"sessionUpdate": "compaction", "status": "in_progress"}));
            }
            "system" if v["subtype"] == "compact_boundary" => {
                let m = &v["compact_metadata"];
                self.last_ctx_used = 0;
                tracing::info!(trigger = %m["trigger"], pre = %m["pre_tokens"], post = %m["post_tokens"], "claude compacted the conversation");
                self.up(json!({"sessionUpdate": "compaction", "status": "completed", "preTokens": m["pre_tokens"], "postTokens": m["post_tokens"]}));
            }
            "prompt_suggestion" => {
                if let Some(s) = v["suggestion"].as_str() {
                    self.up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": {"suggestion": s}}}));
                }
            }
            "rate_limit_event" if v["rate_limit_info"].is_object() => {
                self.up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": {"rateLimit": v["rate_limit_info"]}}}));
            }
            "stream_event" => {
                let e = &v["event"];
                match (e["type"].as_str(), e["delta"]["type"].as_str()) {
                    (Some("message_start"), _) => {
                        self.streamed_text = false;
                        self.streamed_thinking = false;
                        self.record_usage(&e["message"]["usage"]);
                    }
                    (Some("content_block_delta"), Some("text_delta")) => {
                        if let Some(t) = e["delta"]["text"].as_str().filter(|t| !t.is_empty()) {
                            self.streamed_text = true;
                            self.up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": t}}));
                        }
                    }
                    (Some("content_block_delta"), Some("thinking_delta")) => {
                        if let Some(t) = e["delta"]["thinking"].as_str().filter(|t| !t.is_empty()) {
                            self.streamed_thinking = true;
                            self.up(json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": t}}));
                        }
                    }
                    _ => {}
                }
            }
            "assistant" => {
                self.record_usage(&v["message"]["usage"]);
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    match b["type"].as_str() {
                        Some("text") if !self.streamed_text => self.up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": b["text"]}})),
                        Some("thinking") if !self.streamed_thinking && b["thinking"].as_str().is_some_and(|t| !t.trim().is_empty()) => {
                            self.up(json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": b["thinking"]}}));
                        }
                        Some("tool_use") => {
                            let name = b["name"].as_str().unwrap_or_default();
                            let input = &b["input"];
                            if name == "TodoWrite" {
                                let entries: Vec<Value> = input["todos"].as_array().into_iter().flatten().map(|t| json!({"content": t["content"], "priority": "medium", "status": t["status"]})).collect();
                                self.up(json!({"sessionUpdate": "plan", "entries": entries}));
                                continue;
                            }
                            self.up(tool_call(v, b));
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                // A plugin's message (a heads up's "Chat in main session") starts its own turn
                // without a prompt of Moe's: show it, and show the turn as running.
                if let Some(ups) = plugin_message(v) {
                    tracing::info!(plugin = %v["origin"]["name"], "claude runs a plugin's message");
                    ups.into_iter().for_each(|u| self.up(u));
                }
                if let Some(u) = v["uuid"].as_str() {
                    let mut t = me.turn.lock().unwrap();
                    if let Some(steer) = t.steers.remove(u) {
                        t.result = None; // A late steer started another turn; wait for its result.
                        tracing::info!(uuid = u, "claude took the steer in");
                        if let Some(message) = steer.message {
                            self.up(json!({"sessionUpdate": "_moe_steer_taken", "messageId": message}));
                        }
                    }
                }
                for b in v["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
                    let failed = b["is_error"].as_bool().unwrap_or(false);
                    let mut u = json!({"sessionUpdate": "tool_call_update", "toolCallId": b["tool_use_id"], "status": if failed { "failed" } else { "completed" }});
                    let content = result_content(&b["content"]);
                    // Keep the diff the call showed; only add output for non-edits.
                    if !content.is_empty() {
                        u["rawOutput"] = json!({"output": content.iter().filter_map(|c| c["content"]["text"].as_str()).collect::<Vec<_>>().join("\n")});
                        if content.iter().any(|c| c["content"]["type"] == "image") || failed {
                            u["content"] = json!(content);
                        }
                    }
                    self.up(u);
                }
            }
            "result" => {
                // `result.usage` sums every API call in the turn (many tool calls can exceed the
                // context window!). Use the last single-request usage when available.
                let used = if self.last_ctx_used > 0 { self.last_ctx_used } else { ctx_tokens(&v["usage"]) };
                let size = v["modelUsage"].as_object().and_then(|m| m.values().find_map(|x| x["contextWindow"].as_u64())).unwrap_or(200_000);
                let mut u = json!({"sessionUpdate": "usage_update", "used": used, "size": size});
                if let Some(c) = v["total_cost_usd"].as_f64() {
                    u["cost"] = json!({"amount": c, "currency": "USD"});
                }
                self.up(u);
                let (input, output) = (v["usage"]["input_tokens"].as_u64().unwrap_or(0), v["usage"]["output_tokens"].as_u64().unwrap_or(0));
                let mut t = me.turn.lock().unwrap();
                let stop = if t.cancelled {
                    "cancelled"
                } else {
                    match v["subtype"].as_str() {
                        Some("error_max_turns") => "max_turn_requests",
                        _ => "end_turn",
                    }
                };
                tracing::info!(subtype = %v["subtype"], stop, cost = %v["total_cost_usd"], "claude turn ended");
                if v["is_error"] == true && stop == "end_turn" && let Some(msg) = v["result"].as_str() {
                    self.up(json!({"sessionUpdate": "error", "message": msg}));
                }
                t.result = Some(json!({"stopReason": stop, "usage": {"inputTokens": input, "outputTokens": output, "totalTokens": input + output}}));
                if !t.steers.is_empty() {
                    // The CLI runs the late steer next; the prompt ends with that turn.
                    tracing::info!(pending = t.steers.len(), "turn ended before a steer was read; waiting for its turn");
                } else if !t.finish() {
                    // No prompt of Moe's: the end of work a background task woke.
                    self.up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": {"awake": false, "at": now_ms()}}}));
                }
                ask_ui(&me.stdin);
                ask_status(&me.stdin);
            }
            "control_request" => self.control(me, v),
            "system" if v["subtype"] == "ui_invalidate" => ask_ui(&me.stdin),
            "system" if let Some(mut m) = task_meta(v, now_ms()) => {
                // A task that ends with no prompt running wakes the CLI into a turn of its own
                // (card #28): shown as working until that turn's prompt-less `result`.
                if m["task"]["event"] == "done" && m["task"]["status"] != "running" && me.turn.lock().unwrap().done.is_none() {
                    tracing::info!(task = %m["task"]["id"], "background task ended between turns; claude wakes on its own");
                    m["awake"] = json!(true);
                }
                self.up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": m}}));
            }
            "control_response" => {
                let r = &v["response"];
                let rid = r["request_id"].as_str().unwrap_or_default();
                if rid.starts_with("moe-steer-change-") {
                    let mut t = me.turn.lock().unwrap();
                    let Some((uuid, now, reply)) = t.changes.remove(rid) else { return };
                    if r["subtype"] != "success" {
                        return reply(Err(r["error"].as_str().unwrap_or("Claude refused the queue change").into()));
                    }
                    let steer = if r["response"]["cancelled"] == true { t.steers.remove(&uuid) } else { None };
                    let Some(steer) = steer else { return reply(Ok(json!({"applied": false}))) };
                    if now {
                        let uuid = uuid4();
                        if let Err(e) = try_write_line(&me.stdin, &steer_line(&uuid, &steer.blocks, true)) {
                            reply(Ok(json!({"applied": true, "resendFailed": e.to_string()})));
                            t.finish();
                            return;
                        }
                        t.steers.insert(uuid, steer);
                    }
                    reply(Ok(json!({"applied": true})));
                    t.finish();
                    return;
                }
                if rid.starts_with("moe-cmds-") {
                    if let Some(u) = commands_update(r) {
                        tracing::info!(commands = u["availableCommands"].as_array().map_or(0, Vec::len), "claude commands with descriptions");
                        self.up(u);
                    }
                    return;
                }
                if rid.starts_with("moe-st-mcp") && r["subtype"] == "success" {
                    // Names and state only: configs carry secrets (headers, tokens).
                    let list: Vec<Value> = r["response"]["mcpServers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|m| json!({"name": m["name"], "status": m["status"], "error": m["error"]}))
                        .collect();
                    tracing::debug!(servers = list.len(), "claude mcp status");
                    self.up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": {"mcp": list}}}));
                    return;
                }
                if rid.starts_with("moe-st-ctx") && r["subtype"] == "success" {
                    let c = &r["response"];
                    let cats: Vec<Value> = c["categories"].as_array().into_iter().flatten().map(|x| json!({"name": x["name"], "tokens": x["tokens"], "kind": x["kind"]})).collect();
                    if let (Some(total), Some(max)) = (c["totalTokens"].as_u64(), c["maxTokens"].as_u64())
                        && max > 0
                    {
                        self.last_ctx_used = total;
                        self.up(json!({"sessionUpdate": "usage_update", "used": total, "size": max}));
                    }
                    self.up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": {"context": {"total": c["totalTokens"], "max": c["maxTokens"], "categories": cats}}}}));
                    return;
                }
                if !rid.starts_with("moe-ui-") {
                    return;
                }
                let press = rid.starts_with("moe-ui-press");
                let body = if press { &r["response"]["drawn"] } else { &r["response"] };
                if r["subtype"] != "success" {
                    tracing::debug!(rid, error = %r["error"], "claude ui request refused");
                } else if body["tree"].is_object() {
                    tracing::debug!(tree = %body["tree"], "plugin_ui AbovePrompt received");
                    self.up(json!({"sessionUpdate": "plugin_ui", "component": "AbovePrompt", "tree": body["tree"]}));
                } else if press {
                    // A press that drew nothing (stale handle): ask for a fresh band.
                    ask_ui(&me.stdin);
                } else {
                    self.up(json!({"sessionUpdate": "plugin_ui", "component": "AbovePrompt", "tree": null}));
                }
            }
            other => tracing::debug!(kind = other, "claude message ignored"),
        }
    }

    fn control(&mut self, me: &Arc<Claude>, v: &Value) {
        let rid = v["request_id"].clone();
        let req = &v["request"];
        if req["subtype"] != "can_use_tool" {
            tracing::debug!(subtype = %req["subtype"], "claude control request ignored");
            write_line(&me.stdin, &json!({"type": "control_response", "response": {"subtype": "error", "request_id": rid, "error": "not supported by moe"}}));
            return;
        }
        let name = req["tool_name"].as_str().unwrap_or_default().to_string();
        let input = req["input"].clone();
        let allow = json!({"behavior": "allow", "updatedInput": input});
        // AskUserQuestion is answered, never allowed blindly: "always" would hand Claude empty answers.
        let ask = name == "AskUserQuestion";
        // "Always allow" for the session is the app's to apply, after the persistent rules (a deny rule still wins).
        let session_always = !ask && self.always.lock().unwrap().contains(&name);
        let mut tool_call = json!({"toolCallId": req["tool_use_id"].as_str().unwrap_or(&name), "title": tool_title(&name, &input, None), "kind": tool_kind(&name), "rawInput": input});
        let options = if ask {
            tool_call["_meta"] = json!({"moe": {"questions": input["questions"]}});
            json!([{"optionId": "allow", "name": "Answer", "kind": "allow_once"}, {"optionId": "reject", "name": "Skip", "kind": "reject_once"}])
        } else {
            // Persistent permission rules match on the tool name (the app applies them).
            tool_call["_meta"]["moe"]["tool"] = json!(name);
            if session_always {
                tool_call["_meta"]["moe"]["sessionAlways"] = json!(true);
            }
            permission_options()
        };
        let weak = Arc::downgrade(me);
        let always = self.always.clone();
        self.acp.ask_permission(&self.sid, tool_call, options, move |choice, result| {
            let Some(me) = weak.upgrade() else { return };
            let response = match choice.as_deref() {
                Some("allow") if ask => ask_answer(&input, &result["_meta"]["moe"]["answers"]),
                Some("allow") => allow,
                Some("always") => {
                    always.lock().unwrap().insert(name.clone());
                    allow
                }
                _ => json!({"behavior": "deny", "message": "The user rejected this action in Moe."}),
            };
            tracing::info!(tool = %name, ?choice, "permission decided");
            write_line(&me.stdin, &json!({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": response}}));
        });
    }
}

/// `AskUserQuestion`'s permission answer: the input plus the user's answers, or a deny when none came.
fn ask_answer(input: &Value, answers: &Value) -> Value {
    if !answers.is_object() {
        return json!({"behavior": "deny", "message": "The user did not answer in Moe."});
    }
    let mut updated = input.clone();
    updated["answers"] = answers.clone();
    json!({"behavior": "allow", "updatedInput": updated})
}

/// A plugin's message (`origin.kind == "plugin"`) as the user bubble plus "awake"; None for other users lines.
fn plugin_message(v: &Value) -> Option<Vec<Value>> {
    if v["origin"]["kind"] != "plugin" {
        return None;
    }
    let c = &v["message"]["content"];
    let text = c.as_str().map_or_else(|| c.as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"), str::to_string);
    Some(vec![
        json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": text}}),
        json!({"sessionUpdate": "session_info_update", "_meta": {"moe": {"awake": true, "at": now_ms()}}}),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_reply_becomes_available_commands() {
        let ok = json!({"subtype": "success", "request_id": "moe-cmds-1", "response": {"commands": [{"name": "review", "description": "Review a PR", "argumentHint": "[pr]"}]}});
        let u = commands_update(&ok).unwrap();
        assert_eq!(u["sessionUpdate"], "available_commands_update");
        assert_eq!(u["availableCommands"][0], json!({"name": "review", "description": "Review a PR", "argumentHint": "[pr]"}));
        assert!(commands_update(&json!({"subtype": "error", "error": "x"})).is_none());
    }

    #[test]
    fn ask_user_question_carries_answers() {
        let input = json!({"questions": [{"question": "Q?"}]});
        let r = ask_answer(&input, &json!({"Q?": "yes"}));
        assert_eq!((r["behavior"].as_str(), r["updatedInput"]["answers"]["Q?"].as_str(), r["updatedInput"]["questions"][0]["question"].as_str()), (Some("allow"), Some("yes"), Some("Q?")));
        assert_eq!(ask_answer(&input, &Value::Null)["behavior"], "deny");
    }

    #[test]
    fn steer_is_a_next_priority_user_message() {
        let l = steer_line("u-1", &[json!({"type": "text", "text": "also this"}), json!({"type": "image", "mimeType": "image/png", "data": "AA=="})], false);
        assert_eq!(
            l,
            json!({"type": "user", "uuid": "u-1", "priority": "next", "parent_tool_use_id": null, "message": {"role": "user", "content": [
                {"type": "text", "text": "also this"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AA=="}}
            ]}})
        );
        assert_eq!(steer_line("u-2", &[], true)["priority"], "now");
        let u = uuid4();
        assert_eq!((u.len(), u.as_bytes()[14], u.split('-').count()), (36, b'4', 5));
        assert_ne!(u, uuid4());
    }

    #[test]
    fn withdrawing_the_last_late_steer_releases_the_saved_result() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut t = Turn {
            done: Some(Box::new(move |r| tx.send(r).unwrap())),
            cancelled: false,
            steers: HashMap::from([("u-1".into(), Steer { message: Some(1), blocks: vec![] })]),
            changes: HashMap::new(),
            result: Some(json!({"stopReason": "end_turn"})),
        };
        assert!(!t.finish(), "a late steer can start another turn");
        t.steers.remove("u-1");
        assert!(t.finish(), "when withdrawn, the original turn can finish");
        assert_eq!(rx.recv().unwrap().unwrap()["stopReason"], "end_turn");
        assert!(!t.finish());
    }

    #[test]
    fn a_prompt_to_a_dead_claude_fails_instead_of_hanging() {
        #[cfg(unix)]
        let mut child = Command::new("/bin/sh").args(["-c", "exit 0"]).stdin(Stdio::piped()).spawn().unwrap();
        #[cfg(windows)]
        let mut child = Command::new("cmd.exe").args(["/C", "exit 0"]).stdin(Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        child.wait().unwrap();
        let claude = Claude { mode: Mutex::new(None), model: Mutex::new(None), stdin: Mutex::new(stdin), child: Mutex::new(child), turn: Arc::new(Mutex::new(Turn { done: None, cancelled: false, steers: HashMap::new(), changes: HashMap::new(), result: None })) };
        let (tx, rx) = std::sync::mpsc::channel();
        claude.prompt(&[json!({"type": "text", "text": "hi"})], &Choice::default(), Box::new(move |r| tx.send(r).unwrap()));
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap().unwrap_err(), "claude exited");
    }

    #[test]
    fn claude_exiting_answers_a_pending_change_steer() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut t = Turn { done: None, cancelled: false, steers: HashMap::from([("u".into(), Steer { message: Some(1), blocks: vec![] })]), changes: HashMap::new(), result: None };
        t.changes.insert("r".into(), ("u".into(), true, Box::new(move |r| tx.send(r).unwrap())));
        t.ended();
        assert_eq!(rx.recv().unwrap().unwrap()["applied"], false);
        assert!(t.steers.is_empty() && t.changes.is_empty());
    }

    #[test]
    fn reads_background_task_events() {
        let started = json!({"type": "system", "subtype": "task_started", "task_id": "b1", "tool_use_id": "tu", "description": "npm test", "task_type": "local_bash", "uuid": "u", "session_id": "s"});
        assert_eq!(task_meta(&started, 7), Some(json!({"at": 7, "task": {"event": "started", "id": "b1", "kind": "local_bash", "title": "npm test"}})));
        let progress = json!({"type": "system", "subtype": "task_progress", "task_id": "a1", "description": "Explore", "usage": {"total_tokens": 9, "tool_uses": 2, "duration_ms": 1500}, "summary": "reading"});
        assert_eq!(task_meta(&progress, 8).unwrap()["task"], json!({"event": "progress", "id": "a1", "title": "Explore", "summary": "reading", "durationMs": 1500}));
        let done = json!({"type": "system", "subtype": "task_notification", "task_id": "b1", "status": "completed", "output_file": "/tmp/o", "summary": "ok"});
        assert_eq!(task_meta(&done, 9).unwrap()["task"], json!({"event": "done", "id": "b1", "status": "completed", "outputFile": "/tmp/o", "summary": "ok"}));
        let killed = json!({"type": "system", "subtype": "task_updated", "task_id": "b1", "patch": {"status": "killed"}});
        assert_eq!(task_meta(&killed, 9).unwrap()["task"], json!({"event": "updated", "id": "b1", "status": "stopped"}));
        let live = json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [
            {"task_id": "w1", "task_type": "local_workflow", "description": "Review", "parent_task_id": null},
            {"task_id": "h", "task_type": "local_agent", "description": "hidden", "ambient": true},
        ]});
        assert_eq!(task_meta(&live, 10), Some(json!({"at": 10, "tasks": [{"id": "w1", "kind": "local_workflow", "title": "Review", "parent": null}]})));
        // What Claude Desktop hides, and what isn't a task event.
        for hidden in [json!({"subtype": "task_started", "task_id": "x", "task_type": "spawned_session"}), json!({"subtype": "task_notification", "task_id": "x", "ambient": true}), json!({"subtype": "task_progress", "task_id": "x", "skip_transcript": true}), json!({"subtype": "task_started"}), json!({"subtype": "init"})] {
            assert_eq!(task_meta(&hidden, 0), None, "{hidden}");
        }
        let st: Vec<&str> = ["running", "completed", "failed", "stopped", "killed", "cancelled", "blocked", "pending"].map(task_status).to_vec();
        assert_eq!(st, ["running", "completed", "failed", "stopped", "stopped", "stopped", "failed", "completed"]);
    }

    #[test]
    fn mcp_calls_read_tool_use_meta() {
        let v = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "mcp__backboard__list_tasks", "input": {}},
            {"type": "tool_use", "id": "t2", "name": "mcp__acme-orders__get_order", "input": {}},
        ]}, "tool_use_meta": [{"id": "t2", "display_name": "Fetch an order"}, {"id": "t1", "display_name": "List tasks"}]});
        let c = v["message"]["content"].as_array().unwrap();
        let (a, b) = (tool_call(&v, &c[0]), tool_call(&v, &c[1]));
        assert_eq!((a["title"].as_str(), a["_meta"]["moe"]["server"].as_str()), (Some("backboard: list tasks"), Some("backboard")));
        assert_eq!((b["title"].as_str(), b["_meta"]["moe"]["server"].as_str()), (Some("acme-orders: Fetch an order"), Some("acme-orders")));
        assert_eq!((a["_meta"]["moe"]["tool"].as_str(), b["_meta"]["moe"]["tool"].as_str()), (Some("list_tasks"), Some("get_order")));
        let plain = tool_call(&json!({}), &json!({"type": "tool_use", "id": "t3", "name": "Read", "input": {"file_path": "/a"}}));
        assert_eq!((plain["title"].as_str(), plain.get("_meta")), (Some("Read /a"), None));
    }

    #[test]
    fn plugin_message_shows_and_wakes() {
        let v = json!({"type": "user", "origin": {"kind": "plugin", "name": "cc-plugin-you-should-know"}, "message": {"role": "user", "content": "The plugin sent a message: Heads up"}});
        let ups = plugin_message(&v).unwrap();
        assert_eq!((ups[0]["sessionUpdate"].as_str(), ups[0]["content"]["text"].as_str()), (Some("user_message_chunk"), Some("The plugin sent a message: Heads up")));
        assert_eq!(ups[1]["_meta"]["moe"]["awake"], true);
        let blocks = json!({"origin": {"kind": "plugin"}, "message": {"content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}]}});
        assert_eq!(plugin_message(&blocks).unwrap()[0]["content"]["text"], "a\nb");
        assert_eq!(plugin_message(&json!({"origin": {"kind": "peer"}, "message": {"content": "x"}})), None);
        assert_eq!(plugin_message(&json!({"message": {"content": [{"type": "tool_result"}]}})), None);
    }

    #[test]
    fn subagent_messages_only_count_on_the_parent() {
        let mut counts = HashMap::new();
        let main = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "hi"}]}});
        assert_eq!(subagent_updates(&mut counts, &main), None, "the main agent's messages go through");
        let text = json!({"type": "assistant", "parent_tool_use_id": "agent-1", "message": {"content": [{"type": "text", "text": "subagent thinking out loud"}]}});
        assert_eq!(subagent_updates(&mut counts, &text), Some(vec![]), "no agent_message_chunk for subagent text");
        let delta = json!({"type": "stream_event", "parent_tool_use_id": "agent-1", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "x"}}});
        assert_eq!(subagent_updates(&mut counts, &delta), Some(vec![]));
        let result = json!({"type": "user", "parent_tool_use_id": "agent-1", "message": {"content": [{"type": "tool_result", "tool_use_id": "s1", "content": "ok"}]}});
        let res_ups = subagent_updates(&mut counts, &result).unwrap();
        assert_eq!(res_ups.len(), 1);
        assert_eq!(res_ups[0]["_meta"]["moe"]["subagent"]["result"], json!({"id": "s1", "failed": false}));
        let tools = json!({"type": "assistant", "parent_tool_use_id": "agent-1", "message": {"content": [
            {"type": "tool_use", "id": "s1", "name": "Read", "input": {}},
            {"type": "tool_use", "id": "s2", "name": "mcp__backboard__list_tasks", "input": {}},
        ]}});
        let ups = subagent_updates(&mut counts, &tools).unwrap();
        assert_eq!(ups.len(), 2);
        assert!(ups.iter().all(|u| u["sessionUpdate"] == "tool_call_update" && u["toolCallId"] == "agent-1"), "no tool_call rows of its own");
        assert_eq!((ups[1]["_meta"]["moe"]["subagent"]["latest"].as_str(), ups[1]["_meta"]["moe"]["subagent"]["count"].as_u64()), (Some("backboard: list tasks"), Some(2)));
    }

    #[test]
    fn maps_tools() {
        assert_eq!(tool_kind("Bash"), "execute");
        assert_eq!(pretty_model("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(pretty_model("sonnet[1m]"), "Sonnet (1M)");
        assert_eq!(pretty_model("opus"), "Opus");
        assert_eq!(tool_title("Bash", &json!({"command": "ls", "description": "List"}), None), "List");
        assert_eq!(tool_title("mcp__backboard__add_task", &json!({}), None), "backboard: add task");
        assert_eq!(tool_title("mcp__claude_ai_Linear__list_issues", &json!({}), Some("Find issues")), "claude ai Linear: Find issues");
        assert_eq!(edit_content("Edit", &json!({"file_path": "a", "old_string": "x", "new_string": "y"}))[0]["newText"], "y");
        let c = result_content(&json!([{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AA=="}}]));
        assert_eq!(c[0]["content"]["mimeType"], "image/png");
    }
}

//! Codex through `codex app-server` (JSON-RPC: initialize → thread/start → turn/start,
//! streamed `item/*` notifications, approval requests from the server).

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

use crate::{Acp, AdapterError, Backend, Choice, Done, Result, permission_options};

type Reply = Box<dyn FnOnce(std::result::Result<Value, String>) + Send>;

pub struct Codex {
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    next: AtomicU64,
    waiting: Mutex<HashMap<u64, Reply>>,
    thread: Mutex<String>,
    turn: Mutex<Option<String>>,
    done: Arc<Mutex<Option<Done>>>,
    cancelled: Mutex<bool>,
    last_usage: Mutex<(u64, u64)>,
    choice: Mutex<Choice>,
    /// From model/list, in ACP-like shape.
    models: Mutex<Value>,
    /// Skill name → SKILL.md path from skills/list: a picked "/name" must go out as a skill input.
    skills: Mutex<HashMap<String, String>>,
}

impl Codex {
    fn try_send(&self, v: &Value) -> std::io::Result<()> {
        let mut w = self.stdin.lock().unwrap();
        writeln!(w, "{v}").and_then(|()| w.flush())
    }

    fn send(&self, v: &Value) {
        if let Err(e) = self.try_send(v) {
            tracing::warn!(error = %e, "write to codex failed");
        }
    }

    fn request(&self, method: &str, params: Value, reply: Reply) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.waiting.lock().unwrap().insert(id, reply);
        if let Err(e) = self.try_send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})) {
            // Nothing will ever answer: fail the request now instead of leaving it waiting.
            tracing::warn!(error = %e, method, "write to codex failed");
            let reply = self.waiting.lock().unwrap().remove(&id);
            if let Some(reply) = reply {
                reply(Err(e.to_string()));
            }
        }
    }

    /// Blocking request, for setup on the adapter's main thread.
    fn call(&self, method: &str, params: Value) -> Result<Value> {
        let (tx, rx) = mpsc::channel();
        self.request(method, params, Box::new(move |r| drop(tx.send(r))));
        rx.recv_timeout(Duration::from_secs(60)).map_err(|_| AdapterError::Backend(format!("codex did not answer {method}")))?.map_err(AdapterError::Backend)
    }

    pub fn start(acp: Acp, sid: String, cwd: &Path, mcp: &[(String, String, Vec<String>, Vec<(String, String)>)], choice: &Choice) -> Result<Arc<Self>> {
        let bin = moe_acp::which("codex").ok_or(AdapterError::NotFound("codex"))?;
        let mut cmd = Command::new(&bin);
        cmd.arg("app-server").current_dir(cwd).env("PATH", moe_acp::search_path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        moe_acp::configure_background_command(&mut cmd);
        let mut child = cmd.spawn()?;
        tracing::info!(bin = %bin.display(), cwd = %cwd.display(), "codex app-server started");
        let stdin = child.stdin.take().ok_or(AdapterError::Backend("codex has no stdin".into()))?;
        let stdout = child.stdout.take().ok_or(AdapterError::Backend("codex has no stdout".into()))?;
        let me = Arc::new(Codex {
            stdin: Mutex::new(stdin),
            child: Mutex::new(child),
            next: AtomicU64::new(1),
            waiting: Mutex::new(HashMap::new()),
            thread: Mutex::new(String::new()),
            turn: Mutex::new(None),
            done: Arc::new(Mutex::new(None)),
            cancelled: Mutex::new(false),
            last_usage: Mutex::new((0, 0)),
            choice: Mutex::new(choice.clone()),
            models: Mutex::new(Value::Null),
            skills: Mutex::new(HashMap::new()),
        });
        let weak = Arc::downgrade(&me);
        let weak_end = Arc::downgrade(&me);
        let (acp_for_resume, sid_for_resume) = (acp.clone(), sid.clone());
        let mut tr = Translate { acp, sid, outputs: HashMap::new(), streamed: HashSet::new() };
        crate::read_lines(
            stdout,
            move |v| {
                if let Some(me) = weak.upgrade() {
                    tr.on(&me, &v);
                }
            },
            move || {
                tracing::warn!("codex exited");
                if let Some(me) = weak_end.upgrade() {
                    for (_, r) in me.waiting.lock().unwrap().drain() {
                        r(Err("codex exited".into()));
                    }
                    if let Some(d) = me.done.lock().unwrap().take() {
                        d(Err("codex exited".into()));
                    }
                }
            },
        );

        me.call("initialize", json!({"clientInfo": {"name": "moe", "title": "Moe", "version": env!("CARGO_PKG_VERSION")}}))?;
        me.send(&json!({"jsonrpc": "2.0", "method": "initialized"}));
        let config = thread_config(mcp);
        let bypass = choice.permission_mode.as_deref() == Some("bypassPermissions");
        let (approval, sandbox) = if bypass { ("never", "danger-full-access") } else { ("on-request", "workspace-write") };
        let t = match &choice.resume {
            Some(id) => {
                tracing::info!(thread = %id, approval, sandbox, "resuming codex thread");
                me.call("thread/resume", json!({"threadId": id, "cwd": cwd, "approvalPolicy": approval, "sandbox": sandbox, "config": config}))?
            }
            None => me.call("thread/start", json!({"cwd": cwd, "approvalPolicy": approval, "sandbox": sandbox, "config": config}))?,
        };
        let thread = t["thread"]["id"].as_str().ok_or(AdapterError::Backend("thread/start returned no thread id".into()))?.to_string();
        tracing::info!(%thread, "codex thread ready");
        acp_for_resume.resume_token(&sid_for_resume, &thread);
        *me.thread.lock().unwrap() = thread;
        let listed = match me.call("model/list", json!({})) {
            Ok(v) => models_from_list(&v),
            Err(e) => {
                tracing::warn!(error = %e, "codex model/list failed; falling back to local models_cache.json");
                Value::Null
            }
        };
        let resolved = if listed["availableModels"].as_array().is_some_and(|a| !a.is_empty()) {
            listed
        } else {
            models_from_local_cache().unwrap_or(listed)
        };
        if !resolved.is_null() {
            *me.models.lock().unwrap() = resolved;
        }
        ask_skills(&me, acp_for_resume, sid_for_resume, false);
        Ok(me)
    }

    fn finish(&self, r: std::result::Result<Value, String>) {
        *self.turn.lock().unwrap() = None;
        if let Some(d) = self.done.lock().unwrap().take() {
            d(r);
        }
    }
}

impl Backend for Codex {
    fn models(&self) -> Value {
        let m = self.models.lock().unwrap().clone();
        if m.is_null() { json!({"currentModelId": "default", "availableModels": [{"modelId": "default", "name": "Default", "efforts": []}]}) } else { m }
    }

    fn prompt(&self, blocks: &[Value], choice: &Choice, done: Done) {
        if choice.model.is_some() || choice.effort.is_some() || choice.permission_mode.is_some() {
            *self.choice.lock().unwrap() = choice.clone();
        }
        *self.done.lock().unwrap() = Some(done);
        *self.cancelled.lock().unwrap() = false;
        let input = user_input(blocks, &self.skills.lock().unwrap());
        let thread = self.thread.lock().unwrap().clone();
        // The reply only carries the new turn id (turn/started sets it too); completion comes as turn/completed.
        let c = self.choice.lock().unwrap().clone();
        let mut params = json!({"threadId": thread, "input": input});
        if let Some(m) = c.model {
            params["model"] = json!(m);
        }
        if let Some(e) = c.effort {
            params["effort"] = json!(e);
        }
        // Moe's "bypass" mode: no approval prompts and full sandbox access (network, localhost, fs).
        if let Some(m) = c.permission_mode {
            let bypass = m == "bypassPermissions";
            params["approvalPolicy"] = json!(if bypass { "never" } else { "on-request" });
            params["sandboxPolicy"] = if bypass {
                json!({"type": "dangerFullAccess"})
            } else {
                json!({"type": "workspaceWrite"})
            };
        }
        let done = self.done.clone();
        self.request(
            "turn/start",
            params,
            Box::new(move |r| {
                if let Err(e) = r {
                    // No turn began, so no turn/completed will come: end the prompt with the error.
                    tracing::error!(error = %e, "turn/start failed");
                    if let Some(d) = done.lock().unwrap().take() {
                        d(Err(e));
                    }
                }
            }),
        );
    }

    fn steer(&self, blocks: &[Value], _message: Option<u64>, _now: bool, reply: Done) {
        let turn = self.turn.lock().unwrap().clone();
        let (true, Some(turn)) = (self.done.lock().unwrap().is_some(), turn) else {
            return reply(Err("no turn running".into()));
        };
        let thread = self.thread.lock().unwrap().clone();
        tracing::info!(%turn, "codex turn/steer");
        // A turn that already ended answers with an error; the client then queues the message.
        self.request("turn/steer", steer_params(&thread, &turn, blocks, &self.skills.lock().unwrap()), reply);
    }

    fn cancel(&self) {
        *self.cancelled.lock().unwrap() = true;
        let (thread, turn) = (self.thread.lock().unwrap().clone(), self.turn.lock().unwrap().clone());
        tracing::info!(?turn, "interrupting codex");
        if let Some(turn) = turn {
            self.request("turn/interrupt", json!({"threadId": thread, "turnId": turn}), Box::new(|_| {}));
        }
    }
}

/// ACP prompt blocks → app-server `UserInput`s.
/// A "/name" token naming a known skill adds a `skill` input (the app-server only runs skills that
/// way); the text stays as typed.
fn user_input(blocks: &[Value], skills: &HashMap<String, String>) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for b in blocks {
        if let Some("image") = b["type"].as_str() { out.push(json!({"type": "image", "url": format!("data:{};base64,{}", b["mimeType"].as_str().unwrap_or("image/png"), b["data"].as_str().unwrap_or(""))})) } else {
            let Some(t) = crate::block_text(b) else { continue };
            for name in t.split_whitespace().filter_map(|w| w.strip_prefix('/')) {
                let seen = out.iter().any(|i| i["type"] == "skill" && i["name"] == name);
                if let (Some(path), false) = (skills.get(name), seen) {
                    out.push(json!({"type": "skill", "name": name, "path": path}));
                }
            }
            out.push(json!({"type": "text", "text": t, "text_elements": []}));
        }
    }
    out
}

/// `TurnSteerParams` (codex 0.172 `app-server generate-ts`): fails unless `turn` is the active turn.
fn steer_params(thread: &str, turn: &str, blocks: &[Value], skills: &HashMap<String, String>) -> Value {
    json!({"threadId": thread, "input": user_input(blocks, skills), "expectedTurnId": turn})
}

impl Drop for Codex {
    fn drop(&mut self) {
        let _ = self.child.lock().unwrap().kill();
    }
}

/// How much of a running command's output is sent live.
const LIVE_OUTPUT: usize = 16 << 10;

/// The last `max` bytes of `s`, from a char boundary.
fn tail(s: &str, max: usize) -> &str {
    let mut from = s.len().saturating_sub(max);
    while !s.is_char_boundary(from) {
        from += 1;
    }
    &s[from..]
}

struct Translate {
    acp: Acp,
    sid: String,
    /// Streamed command output by item id.
    outputs: HashMap<String, String>,
    /// Agent messages that arrived as deltas (their completed item must not repeat the text).
    streamed: HashSet<String>,
}

/// Asks for the skills (the "/" list) and sends them as the agent's commands; again on `skills/changed`.
fn ask_skills(me: &Arc<Codex>, acp: Acp, sid: String, reload: bool) {
    let weak = Arc::downgrade(me);
    me.request(
        "skills/list",
        json!({"forceReload": reload}),
        Box::new(move |r| match r {
            Ok(v) => {
                if let Some(me) = weak.upgrade() {
                    *me.skills.lock().unwrap() = skill_paths(&v);
                }
                acp.update(&sid, json!({"sessionUpdate": "available_commands_update", "availableCommands": skills_commands(&v)}));
            }
            Err(e) => tracing::warn!(error = %e, "codex skills/list failed; no skills in the / list"),
        }),
    );
}

/// `skills/list` reply → skill name → path, for the enabled skills (first one wins, like the list).
fn skill_paths(v: &Value) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for s in v["data"].as_array().into_iter().flatten().flat_map(|e| e["skills"].as_array().into_iter().flatten()).filter(|s| s["enabled"] != false) {
        if let (Some(n), Some(p)) = (s["name"].as_str(), s["path"].as_str()) {
            m.entry(n.to_string()).or_insert_with(|| p.to_string());
        }
    }
    m
}

/// `skills/list` reply → ACP commands: the enabled skills with a short description, each name once.
fn skills_commands(v: &Value) -> Value {
    let mut seen = HashSet::new();
    let cmds: Vec<Value> = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|e| e["skills"].as_array().into_iter().flatten())
        .filter(|s| s["enabled"] != false)
        .filter_map(|s| {
            let name = s["name"].as_str()?;
            let d = s["interface"]["shortDescription"].as_str().or(s["shortDescription"].as_str()).or(s["description"].as_str()).unwrap_or_default();
            seen.insert(name.to_string()).then(|| json!({"name": name, "description": d}))
        })
        .collect();
    Value::Array(cmds)
}

/// Per-thread config for thread/start and thread/resume.
/// User hooks are off: they are written for other hosts (Xirp, Orca, ai-memory...), run synchronously
/// before the turn and, when one stalls, the turn never starts (only `thread/status/changed` comes back).
fn thread_config(mcp: &[(String, String, Vec<String>, Vec<(String, String)>)]) -> Value {
    let servers: serde_json::Map<String, Value> = mcp
        .iter()
        .map(|(name, cmd, args, env)| {
            let env: serde_json::Map<String, Value> = env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
            (name.clone(), json!({"command": cmd, "args": args, "env": env}))
        })
        .collect();
    json!({"mcp_servers": servers, "features": {"hooks": false}})
}

/// model/list (or `~/.codex/models_cache.json`) → `{currentModelId, availableModels: [{modelId, name, efforts}]}`.
fn models_from_list(v: &Value) -> Value {
    let list = v["data"].as_array().or(v["models"].as_array()).cloned().unwrap_or_default();
    let mut current = "default".to_string();
    let models: Vec<Value> = list
        .iter()
        .filter(|m| m["hidden"] != true && m["visibility"].as_str() != Some("hide"))
        .filter_map(|m| {
            let id = m["model"].as_str().or(m["slug"].as_str()).or(m["id"].as_str())?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            if m["isDefault"] == true || m["is_default"] == true {
                current.clone_from(&id);
            }
            let efforts: Vec<Value> = m["supportedReasoningEfforts"]
                .as_array()
                .or(m["supported_reasoning_levels"].as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|e| e["reasoningEffort"].as_str().or(e["effort"].as_str()).or(e.as_str()))
                        .map(|s| json!(s))
                        .collect()
                })
                .unwrap_or_default();
            let name = m["displayName"].as_str().or(m["display_name"].as_str()).unwrap_or(&id);
            Some(json!({"modelId": id, "name": name, "efforts": efforts}))
        })
        .collect();
    if current == "default"
        && let Some(first) = models.first().and_then(|m| m["modelId"].as_str())
    {
        current = first.to_string();
    }
    json!({"currentModelId": current, "availableModels": models})
}

fn models_from_local_cache() -> Option<Value> {
    let home = moe_acp::home_dir();
    let bytes = std::fs::read(home.join(".codex/models_cache.json")).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let m = models_from_list(&v);
    m["availableModels"].as_array().is_some_and(|a| !a.is_empty()).then_some(m)
}

/// `/bin/zsh -lc 'cargo test'` or `/bin/zsh -c 'ls'` → `cargo test` / `ls`: the shell wrapper is noise in the UI.
fn display_cmd(c: &str) -> String {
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

/// Codex sends MCP tool approvals as an empty form, distinguished from forms asking for data.
fn mcp_approval(p: &Value, id: &Value) -> Option<(Value, Value, bool)> {
    if !matches!(p["mode"].as_str(), Some("form" | "openai/form" | "openaiForm"))
        || p["_meta"]["codex_approval_kind"] != "mcp_tool_call"
        || p["requestedSchema"]["type"] != "object"
        || !p["requestedSchema"]["properties"].as_object()?.is_empty()
        || p["requestedSchema"]["required"].as_array().is_some_and(|a| !a.is_empty())
    {
        return None;
    }
    let server = p["serverName"].as_str()?;
    let name = p["_meta"]["tool_name"].as_str()?;
    let persist = &p["_meta"]["persist"];
    let session = persist == "session" || persist.as_array().is_some_and(|a| a.iter().any(|v| v == "session"));
    let mut options = permission_options();
    if !session && let Some(options) = options.as_array_mut() {
        options.retain(|o| o["optionId"] != "always");
    }
    let tool = json!({
        "toolCallId": format!("mcp-approval-{id}"),
        "title": p["message"].as_str().unwrap_or(name),
        "kind": "other",
        "rawInput": p["_meta"]["tool_params"],
        "_meta": {"moe": {"tool": format!("mcp__{server}__{name}"), "server": server}}
    });
    Some((tool, options, session))
}

fn mcp_approval_response(choice: Option<&str>, session: bool) -> Value {
    let action = match choice {
        Some("allow" | "always") => "accept",
        Some("reject") => "decline",
        _ => "cancel",
    };
    let meta = (session && choice == Some("always")).then(|| json!({"persist": "session"}));
    json!({"action": action, "content": null, "_meta": meta})
}

/// Prefer Codex's parsed actions for common reads and searches; retain the command in Input.
fn command_label(it: &Value, command: &str) -> (String, &'static str) {
    let Some(actions) = it["commandActions"].as_array().filter(|a| a.len() == 1) else {
        return (command.to_string(), "execute");
    };
    let a = &actions[0];
    match a["type"].as_str() {
        Some("read") => (format!("Read {}", a["path"].as_str().or(a["name"].as_str()).unwrap_or(command)), "read"),
        Some("listFiles") => (format!("List {}", a["path"].as_str().unwrap_or("files")), "search"),
        Some("search") => (format!("Search {}", a["query"].as_str().or(a["path"].as_str()).unwrap_or(command)), "search"),
        _ => (command.to_string(), "execute"),
    }
}

fn step_status(s: &str) -> &'static str {
    match s {
        "completed" => "completed",
        "inProgress" | "in_progress" => "in_progress",
        _ => "pending",
    }
}

impl Translate {
    fn up(&self, u: Value) {
        self.acp.update(&self.sid, u);
    }

    fn on(&mut self, me: &Arc<Codex>, v: &Value) {
        let method = v["method"].as_str();
        match (method, v.get("id")) {
            (None, Some(id)) => {
                if let Some(r) = id.as_u64().and_then(|i| me.waiting.lock().unwrap().remove(&i)) {
                    r(match v.get("error") {
                        Some(e) => Err(e["message"].as_str().unwrap_or("error").to_string()),
                        None => Ok(v["result"].clone()),
                    });
                }
            }
            (Some(m), Some(id)) => self.server_request(me, m, id.clone(), &v["params"]),
            (Some(m), None) => self.notification(me, m, &v["params"]),
            (None, None) => {}
        }
    }

    fn server_request(&mut self, me: &Arc<Codex>, method: &str, id: Value, p: &Value) {
        match method {
            "mcpServer/elicitation/request" => {
                let Some((tool_call, options, session)) = mcp_approval(p, &id) else {
                    tracing::warn!("codex MCP elicitation requires an unsupported form; cancelled");
                    me.send(&json!({"jsonrpc": "2.0", "id": id, "result": {"action": "cancel", "content": null, "_meta": null}}));
                    return;
                };
                if me.choice.lock().unwrap().permission_mode.as_deref() == Some("bypassPermissions")
                    && p["_meta"]["codex_strict_auto_review"] != true
                    && p["_meta"]["codex_requires_user_input"] != true
                {
                    me.send(&json!({"jsonrpc": "2.0", "id": id, "result": mcp_approval_response(Some("allow"), false)}));
                    return;
                }
                let weak = Arc::downgrade(me);
                self.acp.ask_permission(&self.sid, tool_call, options, move |choice, _| {
                    if let Some(me) = weak.upgrade() {
                        me.send(&json!({"jsonrpc": "2.0", "id": id, "result": mcp_approval_response(choice.as_deref(), session)}));
                    }
                });
            }
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let tool_call = approval_tool_call(method, p);
                let weak = Arc::downgrade(me);
                self.acp.ask_permission(&self.sid, tool_call, permission_options(), move |choice, _| {
                    let decision = match choice.as_deref() {
                        Some("allow") => "accept",
                        Some("always") => "acceptForSession",
                        _ => "decline",
                    };
                    tracing::info!(decision, "codex approval answered");
                    if let Some(me) = weak.upgrade() {
                        me.send(&json!({"jsonrpc": "2.0", "id": id, "result": {"decision": decision}}));
                    }
                });
            }
            other => {
                tracing::warn!(method = other, "codex request not supported");
                me.send(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("moe does not handle {other}")}}));
            }
        }
    }

    fn notification(&mut self, me: &Arc<Codex>, method: &str, p: &Value) {
        match method {
            "skills/changed" => ask_skills(me, self.acp.clone(), self.sid.clone(), true),
            "turn/started" => {
                let turn = p["turn"]["id"].as_str().map(str::to_string);
                me.turn.lock().unwrap().clone_from(&turn);
                // Stop pressed before this turn id existed: cancel() had nothing to interrupt.
                if let (true, Some(turn)) = (*me.cancelled.lock().unwrap(), turn) {
                    let thread = me.thread.lock().unwrap().clone();
                    me.request("turn/interrupt", json!({"threadId": thread, "turnId": turn}), Box::new(|_| {}));
                }
            }
            "hook/started" | "hook/completed" => tracing::debug!(method, id = %p["run"]["id"], status = %p["run"]["status"], "codex hook"),
            "item/agentMessage/delta" => {
                self.streamed.insert(p["itemId"].as_str().unwrap_or_default().to_string());
                self.up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": p["delta"]}}));
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                self.up(json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": p["delta"]}}));
            }
            "item/commandExecution/outputDelta" => {
                let id = p["itemId"].as_str().unwrap_or_default().to_string();
                let out = self.outputs.entry(id.clone()).or_default();
                out.push_str(p["delta"].as_str().unwrap_or_default());
                // Each delta resends the output so far: only its tail goes live (the finished item has it all).
                let text = tail(out, LIVE_OUTPUT).to_string();
                self.up(json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "content": [{"type": "content", "content": {"type": "text", "text": text}}]}));
            }
            "item/started" | "item/completed" => self.item(&p["item"], method == "item/completed"),
            "turn/plan/updated" => {
                let entries: Vec<Value> = p["plan"].as_array().into_iter().flatten().map(|s| json!({"content": s["step"], "priority": "medium", "status": step_status(s["status"].as_str().unwrap_or(""))})).collect();
                self.up(json!({"sessionUpdate": "plan", "entries": entries}));
            }
            "thread/tokenUsage/updated" => {
                let u = &p["tokenUsage"];
                let (i, o) = (u["last"]["inputTokens"].as_u64().unwrap_or(0), u["last"]["outputTokens"].as_u64().unwrap_or(0));
                *me.last_usage.lock().unwrap() = (i, o);
                self.up(json!({"sessionUpdate": "usage_update", "used": i + o, "size": u["modelContextWindow"].as_u64().unwrap_or(0)}));
            }
            "thread/name/updated" => {
                if let Some(n) = p["name"].as_str().or(p["threadName"].as_str()) {
                    self.up(json!({"sessionUpdate": "session_info_update", "title": n}));
                }
            }
            "turn/completed" => {
                let t = &p["turn"];
                let status = t["status"].as_str().unwrap_or("completed");
                let cancelled = *me.cancelled.lock().unwrap();
                let stop = if cancelled || status == "interrupted" { "cancelled" } else { "end_turn" };
                if status == "failed" {
                    let msg = t["error"]["message"].as_str().unwrap_or("turn failed");
                    self.up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": format!("\n\n**Error:** {msg}")}}));
                }
                let (i, o) = *me.last_usage.lock().unwrap();
                tracing::info!(status, stop, "codex turn completed");
                self.streamed.clear();
                me.finish(Ok(json!({"stopReason": stop, "usage": {"inputTokens": i, "outputTokens": o, "totalTokens": i + o}})));
            }
            "error" => {
                let msg = p["error"]["message"].as_str().or(p["message"].as_str()).unwrap_or("error");
                tracing::warn!(%msg, "codex error notification");
                self.up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": format!("\n\n**Codex:** {msg}\n")}}));
            }
            other => tracing::trace!(method = other, "codex notification ignored"),
        }
    }

    fn item(&mut self, it: &Value, completed: bool) {
        let id = it["id"].as_str().unwrap_or_default().to_string();
        let kind = if completed { "tool_call_update" } else { "tool_call" };
        match it["type"].as_str().unwrap_or_default() {
            "agentMessage" if completed && !self.streamed.contains(&id) => {
                self.up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": it["text"]}}));
            }
            "commandExecution" => {
                let cmd = display_cmd(it["command"].as_str().unwrap_or_default());
                let status = match it["status"].as_str() {
                    Some("completed") if it["exitCode"].as_i64().unwrap_or(0) != 0 => "failed",
                    Some("completed") => "completed",
                    Some("failed" | "declined") => "failed",
                    _ => "in_progress",
                };
                let (title, action) = command_label(it, &cmd);
                let mut u = json!({"sessionUpdate": kind, "toolCallId": id, "title": title, "kind": action, "status": status, "rawInput": {"command": cmd}});
                if completed {
                    let buffered = self.outputs.remove(&id);
                    let out = it["aggregatedOutput"].as_str().map(str::to_string).or(buffered).unwrap_or_default();
                    u["content"] = json!([{"type": "content", "content": {"type": "text", "text": out}}]);
                }
                self.up(u);
            }
            "fileChange" => {
                let changes = it["changes"].as_array().cloned().unwrap_or_default();
                let title = changes.iter().filter_map(|c| c["path"].as_str()).collect::<Vec<_>>().join(", ");
                let text = changes.iter().map(|c| format!("```diff\n{}\n```", c["diff"].as_str().unwrap_or_default())).collect::<Vec<_>>().join("\n");
                let status = match it["status"].as_str() {
                    Some("completed") => "completed",
                    Some("failed" | "declined") => "failed",
                    _ => "in_progress",
                };
                self.up(json!({"sessionUpdate": kind, "toolCallId": id, "title": format!("Edit {title}"), "kind": "edit", "status": status, "content": [{"type": "content", "content": {"type": "text", "text": text}}]}));
            }
            "mcpToolCall" | "dynamicToolCall" => {
                let server = it["server"].as_str().or(it["namespace"].as_str()).unwrap_or("tool");
                let title = crate::mcp_label(server, it["tool"].as_str().unwrap_or_default(), None);
                let failed = it["error"].is_object() || it["success"] == false;
                let status = if !completed { "in_progress" } else if failed { "failed" } else { "completed" };
                self.up(json!({"sessionUpdate": kind, "toolCallId": id, "title": title, "kind": "other", "status": status, "rawInput": it["arguments"], "rawOutput": if it["error"].is_object() { &it["error"] } else { &it["result"] }, "_meta": {"moe": {"server": server.replace('_', " "), "tool": it["tool"]}}}));
            }
            // ChatGPT-backed image generation (Codex's image_generation feature): the picture
            // lands in the chat; the step shows the prompt Codex actually used.
            "imageGeneration" => {
                let status = match it["status"].as_str() {
                    _ if it["failure"].is_object() => "failed",
                    Some("completed") => "completed",
                    Some("failed") => "failed",
                    _ if completed => "completed",
                    _ => "in_progress",
                };
                let prompt = it["revisedPrompt"].as_str().unwrap_or_default();
                self.up(json!({"sessionUpdate": kind, "toolCallId": id, "title": format!("Image · {}", prompt.chars().take(80).collect::<String>()), "kind": "other", "status": status}));
                if completed && let Some(path) = it["savedPath"].as_str() {
                    match std::fs::read(path) {
                        Ok(bytes) => {
                            use base64::Engine as _;
                            let mime = if path.ends_with(".jpg") || path.ends_with(".jpeg") { "image/jpeg" } else if path.ends_with(".webp") { "image/webp" } else { "image/png" };
                            tracing::info!(%path, bytes = bytes.len(), "codex generated an image");
                            self.up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "image", "mimeType": mime, "data": base64::engine::general_purpose::STANDARD.encode(bytes)}}));
                        }
                        Err(e) => tracing::warn!(%path, error = %e, "generated image not readable"),
                    }
                }
                if let Some(f) = it["failure"].as_object() {
                    tracing::warn!(failure = ?f, "codex image generation failed");
                }
            }
            "webSearch" => {
                self.up(json!({"sessionUpdate": kind, "toolCallId": id, "title": format!("Search {}", it["query"].as_str().unwrap_or_default()), "kind": "fetch", "status": if completed { "completed" } else { "in_progress" }}));
            }
            _ => {}
        }
    }
}

fn approval_tool_call(method: &str, p: &Value) -> Value {
    let is_cmd = method.contains("command");
    let cmd = is_cmd.then(|| display_cmd(p["command"].as_str().unwrap_or("command")));
    let title = cmd.clone().unwrap_or_else(|| p["reason"].as_str().unwrap_or("Apply file changes").to_string());
    let raw_input = match &cmd {
        Some(c) => json!({"command": c}),
        None => json!({"command": p["command"]}),
    };
    json!({"toolCallId": p["itemId"], "title": title, "kind": if is_cmd { "execute" } else { "edit" }, "rawInput": raw_input, "_meta": {"moe": {"tool": if is_cmd { "Bash" } else { "Edit" }}}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_tool_approvals_are_routed_without_approving_arbitrary_forms() {
        let p = json!({"mode": "form", "serverName": "moe", "message": "Allow board_list?", "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "board_list", "tool_params": {}, "persist": ["session", "always"]}, "requestedSchema": {"type": "object", "properties": {}}});
        let (tool, options, session) = mcp_approval(&p, &json!(42)).unwrap();
        assert_eq!(tool["_meta"]["moe"]["tool"], "mcp__moe__board_list");
        assert!(options.as_array().unwrap().iter().any(|o| o["optionId"] == "always"));
        assert_eq!(mcp_approval_response(Some("always"), session), json!({"action": "accept", "content": null, "_meta": {"persist": "session"}}));
        assert_eq!(mcp_approval_response(Some("reject"), session)["action"], "decline");
        assert_eq!(mcp_approval_response(None, session)["action"], "cancel");
        let mut form = p.clone();
        form["requestedSchema"]["properties"] = json!({"password": {"type": "string"}});
        assert!(mcp_approval(&form, &json!(42)).is_none());
        form = p;
        form["_meta"]["codex_approval_kind"] = json!("browser_auth");
        assert!(mcp_approval(&form, &json!(42)).is_none());
    }

    #[test]
    fn mcp_approval_requests_reach_the_permission_handler() {
        let me = codex_sink();
        let mut tr = translate();
        let p = json!({"mode": "form", "serverName": "moe", "message": "Allow board_list?", "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "board_list"}, "requestedSchema": {"type": "object", "properties": {}}});
        tr.server_request(&me, "mcpServer/elicitation/request", json!(42), &p);
        assert_eq!(tr.acp.waiting.lock().unwrap().len(), 1, "MCP approval must not fall through to unsupported-method");
        tr.acp.waiting.lock().unwrap().clear();
        me.choice.lock().unwrap().permission_mode = Some("bypassPermissions".into());
        tr.server_request(&me, "mcpServer/elicitation/request", json!(43), &p);
        assert!(tr.acp.waiting.lock().unwrap().is_empty(), "bypass mode must also cover MCP tool approvals");
        let mut strict = p;
        strict["_meta"]["codex_requires_user_input"] = json!(true);
        tr.server_request(&me, "mcpServer/elicitation/request", json!(44), &strict);
        assert_eq!(tr.acp.waiting.lock().unwrap().len(), 1, "explicit user-input requests must still be shown");
    }

    #[test]
    fn parsed_command_actions_give_readable_titles() {
        let it = json!({"commandActions": [{"type": "read", "path": "src/main.rs", "name": "main.rs"}]});
        assert_eq!(command_label(&it, "sed -n '1,30p' src/main.rs"), ("Read src/main.rs".into(), "read"));
        assert_eq!(command_label(&json!({}), "git status"), ("git status".into(), "execute"));
    }

    #[test]
    fn a_picked_skill_goes_out_as_a_skill_input() {
        let list = json!({"data": [{"cwd": "/a", "skills": [{"name": "pdf", "path": "/s/pdf/SKILL.md", "enabled": true}, {"name": "off", "path": "/s/off", "enabled": false}]}]});
        let paths = skill_paths(&list);
        assert_eq!(paths.len(), 1);
        let text = json!({"type": "text", "text": "/pdf make it, then /pdf again /off /nope a/pdf"});
        assert_eq!(
            user_input(std::slice::from_ref(&text), &paths),
            [json!({"type": "skill", "name": "pdf", "path": "/s/pdf/SKILL.md"}), json!({"type": "text", "text": "/pdf make it, then /pdf again /off /nope a/pdf", "text_elements": []})]
        );
        assert_eq!(user_input(&[text], &HashMap::new()).len(), 1);
    }

    #[test]
    fn skills_list_becomes_commands() {
        let v = json!({"data": [
            {"cwd": "/a", "skills": [
                {"name": "pdf", "description": "long", "shortDescription": "old", "interface": {"shortDescription": "Make PDFs"}, "enabled": true},
                {"name": "off", "description": "x", "enabled": false},
                {"name": "plain", "description": "Plain one", "enabled": true}], "errors": []},
            {"cwd": "/b", "skills": [{"name": "pdf", "description": "dup", "enabled": true}], "errors": []}]});
        assert_eq!(skills_commands(&v), json!([{"name": "pdf", "description": "Make PDFs"}, {"name": "plain", "description": "Plain one"}]));
        assert_eq!(skills_commands(&json!({})), json!([]));
    }

    #[test]
    fn steer_targets_the_active_turn() {
        let p = steer_params("th", "t-7", &[json!({"type": "text", "text": "also"})], &HashMap::new());
        assert_eq!(p, json!({"threadId": "th", "input": [{"type": "text", "text": "also", "text_elements": []}], "expectedTurnId": "t-7"}));
    }

    #[test]
    fn thread_config_disables_hooks_and_maps_mcp() {
        let c = thread_config(&[("moe".into(), "/bin/moe".into(), vec!["mcp".into()], vec![("MOE_SESSION".into(), "3".into())])]);
        assert_eq!(c["features"]["hooks"], false);
        assert_eq!(c["mcp_servers"]["moe"], json!({"command": "/bin/moe", "args": ["mcp"], "env": {"MOE_SESSION": "3"}}));
    }

    fn codex_cmd(mut child: Child) -> Arc<Codex> {
        let stdin = child.stdin.take().unwrap();
        Arc::new(Codex {
            stdin: Mutex::new(stdin),
            child: Mutex::new(child),
            next: AtomicU64::new(1),
            waiting: Mutex::new(HashMap::new()),
            thread: Mutex::new("th".into()),
            turn: Mutex::new(None),
            done: Arc::new(Mutex::new(None)),
            cancelled: Mutex::new(false),
            last_usage: Mutex::new((0, 0)),
            choice: Mutex::new(Choice::default()),
            models: Mutex::new(Value::Null),
            skills: Mutex::new(HashMap::new()),
        })
    }

    fn codex_exit() -> Arc<Codex> {
        #[cfg(unix)]
        let child = Command::new("/bin/sh").args(["-c", "exit 0"]).stdin(Stdio::piped()).spawn().unwrap();
        #[cfg(windows)]
        let child = Command::new("cmd.exe").args(["/C", "exit 0"]).stdin(Stdio::piped()).spawn().unwrap();
        codex_cmd(child)
    }

    fn codex_sink() -> Arc<Codex> {
        #[cfg(unix)]
        let child = Command::new("/bin/sh").args(["-c", "cat >/dev/null"]).stdin(Stdio::piped()).spawn().unwrap();
        #[cfg(windows)]
        let child = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "while ($null -ne [Console]::In.ReadLine()) {}"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        codex_cmd(child)
    }

    fn codex_capture(out: &Path) -> Arc<Codex> {
        #[cfg(unix)]
        let child = Command::new("/bin/sh").args(["-c", &format!("cat >'{}'", out.display())]).stdin(Stdio::piped()).spawn().unwrap();
        #[cfg(windows)]
        let child = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-Command",
                &format!("while ($null -ne ($l = [Console]::In.ReadLine())) {{ [IO.File]::AppendAllText('{}', \"$l`n\") }}", out.display()),
            ])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        codex_cmd(child)
    }

    fn translate() -> Translate {
        Translate { acp: Acp::new(), sid: "s".into(), outputs: HashMap::new(), streamed: HashSet::new() }
    }

    fn prompt_err(me: &Codex) -> std::sync::mpsc::Receiver<std::result::Result<Value, String>> {
        let (tx, rx) = mpsc::channel();
        me.prompt(&[json!({"type": "text", "text": "hi"})], &Choice::default(), Box::new(move |r| drop(tx.send(r))));
        rx
    }

    #[test]
    fn a_prompt_to_a_dead_codex_fails_instead_of_hanging() {
        let me = codex_exit();
        me.child.lock().unwrap().wait().unwrap();
        let rx = prompt_err(&me);
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap().is_err());
        assert!(me.waiting.lock().unwrap().is_empty());
    }

    #[test]
    fn a_turn_start_error_ends_the_prompt() {
        let me = codex_sink();
        let rx = prompt_err(&me);
        let id = *me.waiting.lock().unwrap().keys().next().unwrap();
        translate().on(&me, &json!({"id": id, "error": {"message": "model gone"}}));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err(), "model gone");
    }

    #[test]
    fn a_stop_before_turn_started_interrupts_the_turn_when_it_starts() {
        let out = std::env::temp_dir().join(format!("moe-codex-stop-{}", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let me = codex_capture(&out);
        *me.cancelled.lock().unwrap() = true;
        translate().on(&me, &json!({"method": "turn/started", "params": {"turn": {"id": "t-9"}}}));
        let t = std::time::Instant::now();
        while !std::fs::read_to_string(&out).unwrap_or_default().contains("turn/interrupt") {
            assert!(t.elapsed() < Duration::from_secs(3), "no turn/interrupt sent");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(std::fs::read_to_string(&out).unwrap().contains("t-9"));
        let _ = std::fs::remove_file(&out);
    }

    #[test]
    fn command_output_goes_live_as_a_tail_and_buffers_are_released() {
        assert_eq!(tail("aébc", 3), "bc", "never cuts a char");
        assert_eq!(tail("abc", 10), "abc");
        let me = codex_sink();
        let mut tr = translate();
        tr.on(&me, &json!({"method": "item/commandExecution/outputDelta", "params": {"itemId": "c1", "delta": "x"}}));
        assert!(tr.outputs.contains_key("c1"));
        tr.on(&me, &json!({"method": "item/completed", "params": {"item": {"type": "commandExecution", "id": "c1", "command": "ls", "status": "completed", "exitCode": 0, "aggregatedOutput": "x"}}}));
        assert!(tr.outputs.is_empty(), "the buffer goes even when the item carries the output");
        tr.streamed.insert("m1".into());
        tr.on(&me, &json!({"method": "turn/completed", "params": {"turn": {"status": "completed"}}}));
        assert!(tr.streamed.is_empty());
    }

    #[test]
    fn shell_wrapper_is_stripped() {
        assert_eq!(display_cmd("/bin/zsh -lc 'echo moe-ok .'"), "echo moe-ok .");
        assert_eq!(display_cmd("cmd.exe /C \"cargo test\""), "cargo test");
        assert_eq!(display_cmd("powershell.exe -Command 'cargo test'"), "cargo test");
        assert_eq!(display_cmd("/opt/homebrew/bin/bash -c 'gh pr checks 1'"), "gh pr checks 1");
        assert_eq!(display_cmd("/usr/local/bin/zsh -lc \"cargo test\""), "cargo test");
        assert_eq!(display_cmd("ls -la"), "ls -la");
    }

    #[test]
    fn command_approval_unwraps_shell_for_permission_rules() {
        let tc = approval_tool_call("item/commandExecution/requestApproval", &json!({"itemId": "c1", "command": "/bin/zsh -lc 'git status'"}));
        assert_eq!(tc["title"], "git status");
        assert_eq!(tc["rawInput"]["command"], "git status");
        assert_eq!(tc["_meta"]["moe"]["tool"], "Bash");
    }
}

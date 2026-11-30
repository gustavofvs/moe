use super::{ContextUsage, Img, Item, McpServer, Step, StepStatus, Tool, ToolStatus, Transcript, Value, fill_tool, merge_commands, now_ms};

pub(super) fn block_text(b: &Value) -> Option<String> {
    match b["type"].as_str()? {
        "text" => b["text"].as_str().map(str::to_string),
        "resource_link" => Some(format!("[{}]({})", b["name"].as_str().unwrap_or("link"), b["uri"].as_str().unwrap_or(""))),
        "resource" => b["resource"]["text"].as_str().map(|t| format!("\n```\n{t}\n```\n")),
        _ => None,
    }
}

pub(super) fn block_image(b: &Value) -> Option<Img> {
    (b["type"] == "image").then(|| Img::from_b64(b["mimeType"].as_str().unwrap_or("image/png"), b["data"].as_str().unwrap_or("")))?
}

pub(super) fn command_of(raw: &Value) -> Option<String> {
    // Antigravity names it CommandLine; everyone else, command.
    let c = if raw["command"].is_null() { &raw["CommandLine"] } else { &raw["command"] };
    match c {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => Some(a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        _ => None,
    }
}

impl Transcript {
    /// Folds one `session/update` params object (`{sessionId, update}`).
    pub fn apply(&mut self, params: &Value) {
        let u = &params["update"];
        let kind = u["sessionUpdate"].as_str().unwrap_or_default();
        match kind {
            "agent_message_chunk" => {
                let text = block_text(&u["content"]).unwrap_or_default();
                let img = block_image(&u["content"]);
                if let Some(Item::Agent { text: t, images }) = self.items.last_mut() {
                    t.push_str(&text);
                    images.extend(img);
                } else {
                    self.items.push(Item::Agent { text, images: img.into_iter().collect() });
                }
            }
            "agent_thought_chunk" => {
                let text = block_text(&u["content"]).unwrap_or_default();
                if text.is_empty() {
                    return;
                }
                if let Some(Item::Thought { text: t }) = self.items.last_mut() {
                    t.push_str(&text);
                } else {
                    self.items.push(Item::Thought { text });
                }
            }
            "error" => {
                let text = u["message"].as_str().or_else(|| u["text"].as_str()).unwrap_or_default().trim().to_string();
                if text.is_empty() {
                    return;
                }
                // Claude Code often emits the rate-limit / API error as an assistant text block
                // right before `result.is_error = true`. Replace that duplicate text with one error item.
                if matches!(self.items.last(), Some(Item::Agent { text: prev, images }) if images.is_empty() && (prev.trim().is_empty() || prev.trim() == text)) {
                    self.items.pop();
                }
                if !matches!(self.items.last(), Some(Item::Error { text: prev }) if prev.trim() == text) {
                    self.items.push(Item::Error { text });
                }
            }
            // Replayed history (session/load): chunks of the user's own messages.
            "user_message_chunk" => {
                let text = block_text(&u["content"]).unwrap_or_default();
                let img = block_image(&u["content"]);
                if let Some(Item::User { text: t, images, .. }) = self.items.last_mut() {
                    t.push_str(&text);
                    images.extend(img);
                } else {
                    self.items.push(Item::User { text, images: img.into_iter().collect(), at: 0, system: None });
                }
            }
            "tool_call" => {
                let mut tool = Tool {
                    id: u["toolCallId"].as_str().unwrap_or_default().to_string(),
                    title: u["title"].as_str().unwrap_or_default().to_string(),
                    kind: u["kind"].as_str().unwrap_or("other").to_string(),
                    status: ToolStatus::parse(u["status"].as_str().unwrap_or("pending")),
                    command: command_of(&u["rawInput"]),
                    output: String::new(),
                    diffs: vec![],
                    images: vec![],
                    server: None,
                    name: None,
                    input: None,
                    activity: None,
                    subagent_steps: vec![],
                };
                fill_tool(&mut tool, u);
                // Some adapters re-send tool_call for an id they already announced.
                if let Some(Item::Tool(t)) = self.items.iter_mut().rev().find(|i| matches!(i, Item::Tool(t) if t.id == tool.id)) {
                    *t = tool;
                } else {
                    self.items.push(Item::Tool(tool));
                }
            }
            "tool_call_update" => {
                let id = u["toolCallId"].as_str().unwrap_or_default();
                let Some(Item::Tool(t)) = self.items.iter_mut().rev().find(|i| matches!(i, Item::Tool(t) if t.id == id)) else {
                    tracing::debug!(%id, "update for unknown tool call");
                    return;
                };
                if let Some(s) = u["title"].as_str() {
                    t.title = s.to_string();
                }
                if let Some(s) = u["kind"].as_str() {
                    t.kind = s.to_string();
                }
                if let Some(s) = u["status"].as_str() {
                    t.status = ToolStatus::parse(s);
                }
                if let Some(c) = command_of(&u["rawInput"]) {
                    t.command = Some(c);
                }
                fill_tool(t, u);
            }
            "plan" => {
                let steps: Vec<Step> = u["entries"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|e| Step {
                                content: e["content"].as_str().unwrap_or_default().to_string(),
                                status: match e["status"].as_str() {
                                    Some("completed") => StepStatus::Done,
                                    Some("in_progress") => StepStatus::Running,
                                    _ => StepStatus::Pending,
                                },
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                // One plan per turn: replace the one since the last user message.
                let turn_start = self.items.iter().rposition(|i| matches!(i, Item::User { .. })).unwrap_or(0);
                if let Some(Item::Plan(p)) = self.items[turn_start..].iter_mut().rev().find(|i| matches!(i, Item::Plan(_))) {
                    *p = steps;
                } else {
                    self.items.push(Item::Plan(steps));
                }
            }
            "usage_update" => {
                self.usage.ctx_used = u["used"].as_u64().unwrap_or(self.usage.ctx_used);
                self.usage.ctx_size = u["size"].as_u64().unwrap_or(self.usage.ctx_size);
                if let Some(a) = u["cost"]["amount"].as_f64() {
                    self.usage.cost = Some((a, u["cost"]["currency"].as_str().unwrap_or("USD").to_string()));
                }
            }
            "available_commands_update" => {
                self.commands = merge_commands(&self.commands, &u["availableCommands"]);
            }
            // Moe's own adapters only (Claude's compact_boundary).
            "compaction" => {
                let done = u["status"] == "completed";
                let from = u["preTokens"].as_u64().unwrap_or(0);
                let to = u["postTokens"].as_u64();
                let idle = u["idle"].as_bool().unwrap_or(false);
                match self.items.iter_mut().rev().find(|it| matches!(it, Item::Compact { done: false, .. })) {
                    Some(Item::Compact { done: d, from: f, to: t, idle: was_idle }) => {
                        if done {
                            *d = true;
                            *f = from;
                            *t = to;
                            *was_idle = *was_idle || idle;
                        }
                    }
                    _ => self.items.push(Item::Compact { done, from, to, idle }),
                }
            }
            "plugin_ui" => self.above_prompt = u["tree"].as_object().map(|_| u["tree"].clone()),
            "session_info_update" => {
                if let Some(t) = u["title"].as_str() {
                    self.title = Some(t.to_string());
                }
                if let Some(r) = u["_meta"]["moe"]["resume"].as_str() {
                    self.resume = Some(r.to_string());
                }
                if let Some(list) = u["_meta"]["moe"]["mcp"].as_array() {
                    self.mcp = list
                        .iter()
                        .map(|m| McpServer { name: m["name"].as_str().unwrap_or_default().into(), status: m["status"].as_str().unwrap_or_default().into(), error: m["error"].as_str().map(str::to_string) })
                        .collect();
                }
                let m = &u["_meta"]["moe"];
                let at = m["at"].as_u64().unwrap_or_else(now_ms);
                if m["task"].is_object() {
                    self.task_event(&m["task"], at);
                }
                if let Some(live) = m["tasks"].as_array() {
                    self.live_tasks(live, at);
                }
                if let Some(a) = m["awake"].as_bool() {
                    self.awake = a.then_some(at);
                }
                if let Some(s) = m["suggestion"].as_str() {
                    self.suggestion = Some(s.trim().to_string()).filter(|s| !s.is_empty());
                }
                if let Some(ttl) = m["cacheTtlSecs"].as_u64() {
                    self.cache_ttl_secs = Some(ttl);
                }
                let c = &m["context"];
                if c.is_object() {
                    self.context = Some(ContextUsage {
                        total: c["total"].as_u64().unwrap_or(0),
                        max: c["max"].as_u64().unwrap_or(0),
                        categories: c["categories"].as_array().into_iter().flatten().map(|x| (x["name"].as_str().unwrap_or_default().to_string(), x["tokens"].as_u64().unwrap_or(0), x["kind"].as_str().unwrap_or("used").to_string())).collect(),
                    });
                }
            }
            other => tracing::debug!(update = other, "ignored session update"),
        }
    }

    /// Records the `session/prompt` response and closes the turn.
    pub fn end_turn(&mut self, resp: &Value, secs: u64) -> String {
        let stop = resp["stopReason"].as_str().unwrap_or("end_turn").to_string();
        let u = &resp["usage"];
        let tokens = u["totalTokens"].as_u64().unwrap_or_else(|| u["inputTokens"].as_u64().unwrap_or(0) + u["outputTokens"].as_u64().unwrap_or(0));
        self.usage.tokens += tokens;
        self.usage.turns += 1;
        self.usage.agent_secs += secs;
        // Running tools of a finished turn never got their last update. The turn starts after the
        // previous turn end, not at the last user message: a steer adds one mid-turn.
        let from = self.items.iter().rposition(|i| matches!(i, Item::TurnEnd { .. })).map_or(0, |i| i + 1);
        for i in &mut self.items[from..] {
            if let Item::Tool(t) = i
                && matches!(t.status, ToolStatus::Pending | ToolStatus::Running)
            {
                t.status = if stop == "cancelled" { ToolStatus::Failed } else { ToolStatus::Done };
            }
        }
        self.items.push(Item::TurnEnd { secs, stop: stop.clone() });
        self.awake = None;
        stop
    }
}

//! A session's chat, folded from ACP `session/update` notifications.
//! Items are only appended (plans and tools update in place), so an item's index
//! is a stable identity for UI animations.

use std::sync::Arc;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::orchestrator::Decision;

/// An image in the chat, from the user or the agent. `bytes` is shared so clones are cheap
/// and the UI can cache its decoded texture by pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct Img {
    pub mime: String,
    pub bytes: Arc<[u8]>,
}

/// Saved as `{mime, data: base64}` so session files stay JSON.
impl Serialize for Img {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        json!({"mime": self.mime, "data": base64::engine::general_purpose::STANDARD.encode(&self.bytes)}).serialize(s)
    }
}

impl<'de> Deserialize<'de> for Img {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Img::from_b64(v["mime"].as_str().unwrap_or("image/png"), v["data"].as_str().unwrap_or("")).ok_or_else(|| serde::de::Error::custom("bad image data"))
    }
}

impl Img {
    pub fn new(mime: impl Into<String>, bytes: Vec<u8>) -> Self {
        Img { mime: mime.into(), bytes: bytes.into() }
    }

    pub fn from_b64(mime: &str, data: &str) -> Option<Self> {
        match base64::engine::general_purpose::STANDARD.decode(data.trim()) {
            Ok(b) => Some(Img::new(mime, b)),
            Err(e) => {
                tracing::warn!(%mime, error = %e, "dropping image with invalid base64");
                None
            }
        }
    }

    /// ACP prompt content block.
    pub fn to_block(&self) -> Value {
        json!({"type": "image", "mimeType": self.mime, "data": base64::engine::general_purpose::STANDARD.encode(&self.bytes)})
    }

    /// Guesses the MIME type from the file extension; None for non-images.
    pub fn mime_for(path: &std::path::Path) -> Option<&'static str> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "gif" => Some("image/gif"),
            "webp" => Some("image/webp"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolStatus {
    Pending,
    Running,
    Done,
    Failed,
}

impl ToolStatus {
    fn parse(s: &str) -> Self {
        match s {
            "in_progress" => ToolStatus::Running,
            "completed" => ToolStatus::Done,
            "failed" => ToolStatus::Failed,
            _ => ToolStatus::Pending,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Diff {
    pub path: String,
    pub old: Option<String>,
    pub new: String,
}

impl Diff {
    /// Lines removed and added, by a plain line-set comparison (enough for a summary chip).
    pub fn stats(&self) -> (usize, usize) {
        let old: Vec<&str> = self.old.as_deref().unwrap_or("").lines().collect();
        let new: Vec<&str> = self.new.lines().collect();
        let removed = old.iter().filter(|l| !new.contains(l)).count();
        let added = new.iter().filter(|l| !old.contains(l)).count();
        (removed, added)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub id: String,
    pub title: String,
    /// ACP tool kind: read, edit, delete, move, search, execute, think, fetch, other.
    pub kind: String,
    pub status: ToolStatus,
    /// Shell command, when the tool ran one.
    pub command: Option<String>,
    pub output: String,
    pub diffs: Vec<Diff>,
    pub images: Vec<Img>,
}

impl Tool {
    pub fn edits(&self) -> bool {
        matches!(self.kind.as_str(), "edit" | "delete" | "move") || !self.diffs.is_empty()
    }
}

/// What a one-line row shows of a title: its first non-empty line, with "…" when more follows
/// (a heredoc command would otherwise break the row into many lines; `truncate()` keeps newlines).
pub fn one_line(s: &str) -> String {
    let mut lines = s.lines().filter(|l| !l.trim().is_empty());
    match (lines.next(), lines.next()) {
        (Some(l), Some(_)) => format!("{}…", l.trim_end()),
        (Some(l), None) => l.to_string(),
        (None, _) => String::new(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepStatus {
    Pending,
    Running,
    Done,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub content: String,
    pub status: StepStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PermOption {
    pub id: String,
    pub name: String,
    /// allow_once, allow_always, reject_once, reject_always.
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Permission {
    /// JSON-RPC id to answer.
    pub rpc_id: Value,
    pub title: String,
    pub command: Option<String>,
    pub options: Vec<PermOption>,
    /// Name of the option picked, once answered.
    pub answer: Option<String>,
    /// Claude's `AskUserQuestion`: questions to answer instead of allow/reject.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    /// Option indexes picked per question while answering.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub picked: Vec<Vec<usize>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub header: String,
    pub question: String,
    pub multi: bool,
    /// (label, description)
    pub options: Vec<(String, String)>,
}

impl Permission {
    /// Picks option `o` of question `q`: toggles it on a multi-select, replaces the pick otherwise.
    pub fn pick(&mut self, q: usize, o: usize) {
        let multi = self.questions.get(q).is_some_and(|x| x.multi);
        self.picked.resize(self.questions.len(), vec![]);
        let Some(p) = self.picked.get_mut(q) else { return };
        if !multi {
            *p = vec![o];
        } else if let Some(i) = p.iter().position(|&x| x == o) {
            p.remove(i);
        } else {
            p.push(o);
        }
    }

    pub fn is_picked(&self, q: usize, o: usize) -> bool {
        self.picked.get(q).is_some_and(|p| p.contains(&o))
    }

    /// `AskUserQuestion`'s `answers` (`{question: label}`, multi-select labels joined by ", ").
    /// `other` answers every question with no pick; None until each question has an answer.
    // shortcut: one "other" text for all unpicked questions, upgrade to one field per question if multi-question asks get common.
    pub fn answers(&self, other: &str) -> Option<serde_json::Map<String, Value>> {
        let other = other.trim();
        self.questions
            .iter()
            .enumerate()
            .map(|(q, x)| {
                let labels: Vec<&str> = self.picked.get(q).into_iter().flatten().filter_map(|&o| x.options.get(o).map(|(l, _)| l.as_str())).collect();
                let a = if labels.is_empty() { other.to_string() } else { labels.join(", ") };
                (!a.is_empty()).then(|| (x.question.clone(), Value::String(a)))
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Item {
    User {
        text: String,
        images: Vec<Img>,
        /// Unix seconds when sent (0 for replayed history).
        #[serde(default)]
        at: u64,
        /// Sent by Moe, not typed: "orchestrator" (coordinator instructions), "worker" (a
        /// card's brief) or "note" ([moe] updates). Shown as a compact row, not a bubble.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system: Option<String>,
    },
    Agent { text: String, images: Vec<Img> },
    Thought { text: String },
    Tool(Tool),
    Plan(Vec<Step>),
    Permission(Permission),
    /// What the orchestrator decided after a turn; `sent` once its prompt went out.
    Orchestrator { decision: Decision, sent: bool },
    /// A chapter marker (sessions MCP `mark_chapter`).
    Chapter { title: String },
    /// An artifact version the agent published (card in the chat).
    Artifact { id: String, version: u32 },
    Error { text: String },
    /// Context compaction: running until `done`, then a marker (`from` = tokens before).
    Compact {
        done: bool,
        #[serde(default)]
        from: u64,
    },
    TurnEnd { secs: u64, stop: String },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub cost: Option<(f64, String)>,
    pub tokens: u64,
    pub ctx_used: u64,
    pub ctx_size: u64,
    pub turns: u32,
    pub agent_secs: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Transcript {
    pub items: Vec<Item>,
    pub usage: Usage,
    /// Title the agent gave the session, if any.
    pub title: Option<String>,
    /// Slash commands the agent advertises.
    pub commands: Vec<String>,
    /// Token to resume the agent's own session later (Claude session id, Codex thread id).
    #[serde(default)]
    pub resume: Option<String>,
    /// Every artifact version, oldest first.
    #[serde(default)]
    pub artifacts: Vec<crate::Artifact>,
    /// The agent's plugin band (Claude Code mods' AbovePrompt tree); redrawn live, not saved.
    #[serde(skip)]
    pub above_prompt: Option<Value>,
    /// The agent's MCP servers and their state (Claude's mcp_status), for Conectores.
    #[serde(default)]
    pub mcp: Vec<McpServer>,
    /// What fills the context window, by category (Claude's get_context_usage).
    #[serde(default)]
    pub context: Option<ContextUsage>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct McpServer {
    pub name: String,
    /// connected, needs-auth, failed, pending, disabled
    pub status: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub total: u64,
    pub max: u64,
    /// (name, tokens, kind: used | deferred | buffer | free)
    pub categories: Vec<(String, u64, String)>,
}

fn block_text(b: &Value) -> Option<String> {
    match b["type"].as_str()? {
        "text" => b["text"].as_str().map(str::to_string),
        "resource_link" => Some(format!("[{}]({})", b["name"].as_str().unwrap_or("link"), b["uri"].as_str().unwrap_or(""))),
        "resource" => b["resource"]["text"].as_str().map(|t| format!("\n```\n{t}\n```\n")),
        _ => None,
    }
}

fn block_image(b: &Value) -> Option<Img> {
    (b["type"] == "image").then(|| Img::from_b64(b["mimeType"].as_str().unwrap_or("image/png"), b["data"].as_str().unwrap_or("")))?
}

/// `AskUserQuestion`'s `questions` input → [`Question`]s.
fn questions_of(v: &Value) -> Vec<Question> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    v.as_array()
        .into_iter()
        .flatten()
        .map(|q| Question {
            header: s(&q["header"]),
            question: s(&q["question"]),
            multi: q["multiSelect"].as_bool().unwrap_or(false),
            options: q["options"].as_array().into_iter().flatten().map(|o| (s(&o["label"]), s(&o["description"]))).collect(),
        })
        .collect()
}

fn command_of(raw: &Value) -> Option<String> {
    // Antigravity names it CommandLine; everyone else, command.
    let c = if raw["command"].is_null() { &raw["CommandLine"] } else { &raw["command"] };
    match c {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => Some(a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        _ => None,
    }
}

impl Transcript {
    /// Adds a version of artifact `id` (a new one when `id` is None) and its chat card.
    pub fn publish(&mut self, id: Option<&str>, kind: &str, title: &str, content: String) -> crate::Artifact {
        let id = id.map_or_else(|| format!("a{}", self.artifacts.iter().map(|a| a.id.clone()).collect::<std::collections::HashSet<_>>().len() + 1), str::to_string);
        let prev = self.artifacts.iter().rev().find(|a| a.id == id).cloned();
        let a = crate::Artifact {
            version: prev.as_ref().map_or(1, |p| p.version + 1),
            kind: if kind.is_empty() { prev.as_ref().map_or_else(|| "markdown".into(), |p| p.kind.clone()) } else { kind.to_string() },
            title: if title.is_empty() { prev.map_or_else(|| id.clone(), |p| p.title) } else { title.to_string() },
            id,
            content,
        };
        self.artifacts.push(a.clone());
        self.items.push(Item::Artifact { id: a.id.clone(), version: a.version });
        a
    }

    /// A given version of an artifact (latest when `version` is None).
    pub fn artifact(&self, id: &str, version: Option<u32>) -> Option<&crate::Artifact> {
        self.artifacts.iter().rev().find(|a| a.id == id && version.is_none_or(|v| a.version == v))
    }

    pub fn push_user(&mut self, text: String, images: Vec<Img>) {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.items.push(Item::User { text, images, at, system: None });
    }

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
                if let Some(Item::Thought { text: t }) = self.items.last_mut() {
                    t.push_str(&text);
                } else {
                    self.items.push(Item::Thought { text });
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
                self.commands = u["availableCommands"].as_array().map(|a| a.iter().filter_map(|c| c["name"].as_str().map(str::to_string)).collect()).unwrap_or_default();
            }
            // Moe's own adapters only (Claude's compact_boundary).
            "compaction" => {
                let done = u["status"] == "completed";
                let from = u["preTokens"].as_u64().unwrap_or(0);
                match self.items.iter_mut().rev().find(|it| matches!(it, Item::Compact { done: false, .. })) {
                    Some(it) => {
                        if done {
                            *it = Item::Compact { done, from };
                        }
                    }
                    None => self.items.push(Item::Compact { done, from }),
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
                let c = &u["_meta"]["moe"]["context"];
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

    pub fn push_permission(&mut self, rpc_id: Value, params: &Value) {
        let tc = &params["toolCall"];
        let options = params["options"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|o| PermOption {
                        id: o["optionId"].as_str().unwrap_or_default().to_string(),
                        name: o["name"].as_str().unwrap_or_default().to_string(),
                        kind: o["kind"].as_str().unwrap_or_default().to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.items.push(Item::Permission(Permission {
            rpc_id,
            title: tc["title"].as_str().unwrap_or_default().to_string(),
            command: command_of(&tc["rawInput"]),
            options,
            answer: None,
            questions: questions_of(&tc["_meta"]["moe"]["questions"]),
            picked: vec![],
        }));
    }

    /// Records the `session/prompt` response and closes the turn.
    pub fn end_turn(&mut self, resp: &Value, secs: u64) -> String {
        let stop = resp["stopReason"].as_str().unwrap_or("end_turn").to_string();
        let u = &resp["usage"];
        let tokens = u["totalTokens"].as_u64().unwrap_or_else(|| u["inputTokens"].as_u64().unwrap_or(0) + u["outputTokens"].as_u64().unwrap_or(0));
        self.usage.tokens += tokens;
        self.usage.turns += 1;
        self.usage.agent_secs += secs;
        // Running tools of a finished turn never got their last update.
        for i in self.turn_items_mut() {
            if let Item::Tool(t) = i
                && matches!(t.status, ToolStatus::Pending | ToolStatus::Running)
            {
                t.status = if stop == "cancelled" { ToolStatus::Failed } else { ToolStatus::Done };
            }
        }
        self.items.push(Item::TurnEnd { secs, stop: stop.clone() });
        stop
    }

    fn turn_start(&self) -> usize {
        self.items.iter().rposition(|i| matches!(i, Item::User { .. })).unwrap_or(0)
    }

    /// Items since the last user message.
    pub fn turn_items(&self) -> &[Item] {
        &self.items[self.turn_start()..]
    }

    fn turn_items_mut(&mut self) -> &mut [Item] {
        let s = self.turn_start();
        &mut self.items[s..]
    }

    pub fn last_agent_text(&self) -> Option<&str> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Agent { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
    }

    /// The latest plan in the session.
    pub fn plan(&self) -> Option<&[Step]> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Plan(p) => Some(p.as_slice()),
            _ => None,
        })
    }

    pub fn tools(&self) -> impl Iterator<Item = &Tool> {
        self.items.iter().filter_map(|i| match i {
            Item::Tool(t) => Some(t),
            _ => None,
        })
    }
}

fn fill_tool(t: &mut Tool, u: &Value) {
    if let Some(content) = u["content"].as_array() {
        let mut out = String::new();
        let mut diffs = vec![];
        let mut images = vec![];
        for c in content {
            match c["type"].as_str() {
                Some("content") => {
                    if let Some(s) = block_text(&c["content"]) {
                        out.push_str(&s);
                        out.push('\n');
                    }
                    images.extend(block_image(&c["content"]));
                }
                Some("diff") => diffs.push(Diff {
                    path: c["path"].as_str().unwrap_or_default().to_string(),
                    old: c["oldText"].as_str().map(str::to_string),
                    new: c["newText"].as_str().unwrap_or_default().to_string(),
                }),
                _ => {}
            }
        }
        t.output = out.trim_end().to_string();
        t.diffs = diffs;
        t.images = images;
    }
    if t.output.is_empty() {
        match &u["rawOutput"] {
            Value::String(s) => t.output.clone_from(s),
            Value::Object(o) => {
                if let Some(s) = o.get("output").or(o.get("stdout")).and_then(Value::as_str) {
                    t.output = s.to_string();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(u: Value) -> Value {
        json!({"sessionId": "s", "update": u})
    }

    #[test]
    fn one_line_keeps_the_first_line_of_a_heredoc() {
        let cmd = "cd /x; python3 - <<'EOF'\nimport re\np='a'\nEOF";
        assert_eq!(one_line(cmd), "cd /x; python3 - <<'EOF'…");
        assert_eq!(one_line("\n  \ncd /x; cargo test\n"), "cd /x; cargo test");
        assert_eq!(one_line("cd /x; cargo test"), "cd /x; cargo test");
        assert_eq!(one_line(""), "");
    }

    #[test]
    fn chunks_merge_and_tools_update_in_place() {
        let mut t = Transcript::default();
        t.push_user("oi".into(), vec![]);
        t.apply(&up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Vou "}})));
        t.apply(&up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "instalar"}})));
        t.apply(&up(json!({"sessionUpdate": "tool_call", "toolCallId": "1", "title": "Install", "kind": "execute", "status": "in_progress", "rawInput": {"command": "bun add pdf-lib"}})));
        t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "installed pdf-lib@1.17.1"}}]})));
        t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "nope", "status": "completed"})));
        assert_eq!(t.items.len(), 3);
        assert_eq!(t.last_agent_text(), Some("Vou instalar"));
        let tool = t.tools().next().unwrap();
        assert_eq!((tool.status, tool.command.as_deref(), tool.output.as_str()), (ToolStatus::Done, Some("bun add pdf-lib"), "installed pdf-lib@1.17.1"));
    }

    #[test]
    fn plan_is_replaced_within_a_turn_and_usage_adds_up() {
        let mut t = Transcript::default();
        t.push_user("x".into(), vec![]);
        let plan = |s: &str| up(json!({"sessionUpdate": "plan", "entries": [{"content": "a", "priority": "high", "status": s}, {"content": "b", "priority": "low", "status": "pending"}]}));
        t.apply(&plan("pending"));
        t.apply(&plan("completed"));
        assert_eq!(t.items.iter().filter(|i| matches!(i, Item::Plan(_))).count(), 1);
        assert_eq!(t.plan().unwrap()[0].status, StepStatus::Done);
        t.apply(&up(json!({"sessionUpdate": "compaction", "status": "in_progress"})));
        t.apply(&up(json!({"sessionUpdate": "compaction", "status": "completed", "preTokens": 150_000})));
        assert_eq!(t.items.iter().filter(|i| matches!(i, Item::Compact { .. })).count(), 1);
        assert!(t.items.iter().any(|i| *i == Item::Compact { done: true, from: 150_000 }));
        t.apply(&up(json!({"sessionUpdate": "usage_update", "used": 5000, "size": 200_000, "cost": {"amount": 0.42, "currency": "USD"}})));
        let stop = t.end_turn(&json!({"stopReason": "end_turn", "usage": {"inputTokens": 10, "outputTokens": 5}}), 12);
        assert_eq!(stop, "end_turn");
        assert_eq!((t.usage.tokens, t.usage.turns, t.usage.agent_secs, t.usage.ctx_size), (15, 1, 12, 200_000));
        assert_eq!(t.usage.cost, Some((0.42, "USD".into())));
    }

    #[test]
    fn artifacts_version_up() {
        let mut t = Transcript::default();
        let a = t.publish(None, "markdown", "Plano", "v1".into());
        let b = t.publish(Some(&a.id), "", "", "v2".into());
        assert_eq!((b.version, b.kind.as_str(), b.title.as_str()), (2, "markdown", "Plano"));
        assert_eq!(t.artifact(&a.id, Some(1)).unwrap().content, "v1");
        assert_eq!(t.artifact(&a.id, None).unwrap().content, "v2");
        assert_eq!(t.items.len(), 2);
    }

    #[test]
    fn transcripts_survive_a_save() {
        let mut t = Transcript::default();
        t.push_user("oi".into(), vec![Img::new("image/png", vec![9, 8, 7])]);
        t.apply(&up(json!({"sessionUpdate": "tool_call", "toolCallId": "1", "title": "x", "kind": "edit", "status": "completed", "content": [{"type": "diff", "path": "a", "oldText": "1", "newText": "2"}]})));
        t.items.push(Item::Orchestrator { decision: crate::Decision::Continue(crate::Next::Verify), sent: true });
        let back: Transcript = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back.items, t.items);
    }

    #[test]
    fn images_decode_and_round_trip() {
        let img = Img::new("image/png", vec![1, 2, 3]);
        let b = img.to_block();
        assert_eq!(block_image(&b), Some(img));
        assert_eq!(Img::from_b64("image/png", "%%%"), None);
        assert_eq!(Img::mime_for(std::path::Path::new("a/B.JPG")), Some("image/jpeg"));
    }

    #[test]
    fn permission_items_keep_options() {
        let mut t = Transcript::default();
        t.push_permission(json!(7), &json!({"toolCall": {"title": "rm -rf build", "rawInput": {"command": ["rm", "-rf", "build"]}}, "options": [{"optionId": "a", "name": "Allow", "kind": "allow_once"}]}));
        let Item::Permission(p) = &t.items[0] else { panic!() };
        assert_eq!((p.command.as_deref(), p.options[0].kind.as_str(), &p.rpc_id), (Some("rm -rf build"), "allow_once", &json!(7)));
        assert_eq!(command_of(&json!({"CommandLine": "echo hi"})).as_deref(), Some("echo hi"));
    }

    #[test]
    fn questions_pick_and_answer() {
        let mut t = Transcript::default();
        let qs = json!([
            {"header": "Base", "question": "Which branch?", "multiSelect": false, "options": [{"label": "develop", "description": "d"}, {"label": "main", "description": "m"}]},
            {"header": "Do", "question": "What?", "multiSelect": true, "options": [{"label": "a", "description": ""}, {"label": "b", "description": ""}]}
        ]);
        t.push_permission(json!(1), &json!({"toolCall": {"title": "AskUserQuestion", "_meta": {"moe": {"questions": qs}}}, "options": []}));
        let Item::Permission(p) = &mut t.items[0] else { panic!() };
        assert_eq!((p.questions.len(), p.questions[1].multi, p.questions[0].options[1].0.as_str()), (2, true, "main"));
        assert_eq!(p.answers(""), None);
        p.pick(0, 0);
        p.pick(0, 1);
        p.pick(1, 0);
        p.pick(1, 1);
        p.pick(1, 0);
        let a = p.answers("").unwrap();
        assert_eq!((a["Which branch?"].as_str(), a["What?"].as_str()), (Some("main"), Some("b")));
        p.pick(1, 1);
        assert_eq!(p.answers(" typed ").unwrap()["What?"], "typed");
    }
}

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
    /// The MCP server that ran the call (Moe's `_meta.moe.server`), shown as "Used <title>".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The MCP tool's own name (Moe's `_meta.moe.tool`) and its raw input, for tools Moe draws itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    /// A subagent's work under this Agent call (Moe's `_meta.moe.subagent`): its latest tool and
    /// how many it called, shown as "Read · 4" while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<(String, u32)>,
}

impl Tool {
    pub fn edits(&self) -> bool {
        matches!(self.kind.as_str(), "edit" | "delete" | "move") || !self.diffs.is_empty()
    }
}

/// What a group of steps did, for Claude's caption: "Ran 3 commands, read 2 files, used a tool".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepWork {
    Commands,
    Reads,
    Edits,
    Searches,
    Fetches,
    Subagents,
    /// MCP calls to one server: "used backboard 3 times".
    Server(String),
    Tools,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepCount {
    pub work: StepWork,
    pub n: usize,
    pub failed: usize,
}

/// A settled group's caption parts, in first-seen order, like Claude Code's: past 3 parts
/// (when 2 or more would remain) the rest fold into the returned "and N more actions" count.
pub fn step_counts(tools: &[&Tool]) -> (Vec<StepCount>, Option<StepCount>) {
    let mut parts: Vec<StepCount> = vec![];
    for t in tools {
        let work = match t.kind.as_str() {
            _ if let Some(s) = &t.server => StepWork::Server(s.clone()),
            _ if t.title.starts_with("Agent: ") => StepWork::Subagents,
            "execute" => StepWork::Commands,
            "read" => StepWork::Reads,
            "edit" | "delete" | "move" => StepWork::Edits,
            "search" => StepWork::Searches,
            "fetch" => StepWork::Fetches,
            _ => StepWork::Tools,
        };
        let failed = usize::from(t.status == ToolStatus::Failed);
        match parts.iter_mut().find(|p| p.work == work) {
            Some(p) => (p.n, p.failed) = (p.n + 1, p.failed + failed),
            None => parts.push(StepCount { work, n: 1, failed }),
        }
    }
    if parts.len() < 3 + 2 {
        return (parts, None);
    }
    let rest = parts.split_off(3);
    let more = StepCount { work: StepWork::Tools, n: rest.iter().map(|p| p.n).sum(), failed: rest.iter().map(|p| p.failed).sum() };
    (parts, Some(more))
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
    Stopped,
}

impl TaskStatus {
    /// The adapter's normalized status (Claude Desktop's `F`); anything else counts as completed.
    fn parse(s: &str) -> Self {
        match s {
            "running" => TaskStatus::Running,
            "failed" => TaskStatus::Failed,
            "stopped" => TaskStatus::Stopped,
            _ => TaskStatus::Completed,
        }
    }
}

/// One of Claude Code's background tasks: a shell, subagent, workflow, remote task or monitor.
#[derive(Clone, Debug, PartialEq)]
pub struct BgTask {
    pub id: String,
    /// The CLI's `task_type`: `local_bash`, `local_agent`, `local_workflow`, `remote_agent`, `monitor_mcp`…
    pub kind: String,
    pub title: String,
    pub status: TaskStatus,
    /// Unix ms, as the adapter read the events.
    pub started_at: u64,
    pub ended_at: Option<u64>,
    /// The CLI's own `usage.duration_ms`, when it reported one.
    pub duration_ms: Option<u64>,
    pub summary: String,
    pub output_file: Option<String>,
    /// The task that spawned this one (a workflow's steps).
    pub parent: Option<String>,
}

impl BgTask {
    /// What the row shows: time so far while running, else how long it took.
    pub fn elapsed_ms(&self, now: u64) -> u64 {
        match (self.status, self.duration_ms, self.ended_at) {
            (TaskStatus::Running, ..) => now.saturating_sub(self.started_at),
            (_, Some(d), _) => d,
            (_, None, end) => end.unwrap_or(now).saturating_sub(self.started_at),
        }
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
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
    /// `allow_once`, `allow_always`, `reject_once`, `reject_always`.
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
    /// Option indexes picked per question while answering; `options.len()` is "Other".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub picked: Vec<Vec<usize>>,
    /// The question on screen (Claude shows one at a time).
    #[serde(default)]
    pub page: usize,
    /// "Other" text per question.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other: Vec<String>,
    /// Questions the user skipped (answered "[No preference]").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<bool>,
    /// Keyboard highlight on the page (multi-select: Enter toggles it).
    #[serde(default)]
    pub cursor: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Question {
    /// Never shown: Claude Desktop doesn't either.
    pub header: String,
    pub question: String,
    pub multi: bool,
    /// (label, description)
    pub options: Vec<(String, String)>,
    /// Markdown preview per option ("" = none), shown under the picked option on single-select.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previews: Vec<String>,
}

/// What a skipped question answers, as in Claude Desktop.
pub const NO_PREFERENCE: &str = "[No preference]";

impl Permission {
    fn fit(&mut self) {
        let n = self.questions.len();
        self.picked.resize(n, vec![]);
        self.other.resize(n, String::new());
        self.skipped.resize(n, false);
    }

    /// Picks option `o` of question `q` (`options.len()` = "Other"): toggles it on a multi-select, replaces the pick otherwise.
    pub fn pick(&mut self, q: usize, o: usize) {
        let Some(x) = self.questions.get(q) else { return };
        let multi = x.multi;
        if o > x.options.len() {
            return;
        }
        self.fit();
        self.skipped[q] = false;
        self.cursor = o;
        let p = &mut self.picked[q];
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

    /// Question `q` has a pick or was skipped.
    pub fn answered(&self, q: usize) -> bool {
        self.skipped.get(q).copied().unwrap_or(false) || self.picked.get(q).is_some_and(|p| !p.is_empty())
    }

    /// First question still without an answer.
    pub fn unanswered(&self) -> Option<usize> {
        (0..self.questions.len()).find(|&q| !self.answered(q))
    }

    pub fn set_other(&mut self, q: usize, text: &str) {
        if q < self.questions.len() {
            self.fit();
            self.other[q] = text.to_string();
        }
    }

    pub fn other_of(&self, q: usize) -> &str {
        self.other.get(q).map_or("", String::as_str)
    }

    /// Shows question `page` (ignored out of range).
    pub fn go(&mut self, page: usize) {
        if page < self.questions.len() && page != self.page {
            self.page = page;
            self.cursor = self.picked.get(page).and_then(|p| p.first().copied()).unwrap_or(0);
        }
    }

    pub fn is_last(&self) -> bool {
        self.page + 1 >= self.questions.len()
    }

    /// Next / Submit: moves on when the page is answered; true when it's time to send.
    pub fn next(&mut self) -> bool {
        if self.is_last() {
            return self.unanswered().is_none();
        }
        if self.answered(self.page) {
            self.go(self.page + 1);
        }
        false
    }

    /// Skip: this question answers "[No preference]"; moves on, and on the last page goes back to
    /// the first unanswered one or, with none left, returns true (send).
    pub fn skip(&mut self) -> bool {
        let q = self.page;
        if q >= self.questions.len() {
            return false;
        }
        self.fit();
        (self.picked[q], self.other[q], self.skipped[q]) = (vec![], String::new(), true);
        if !self.is_last() {
            self.go(q + 1);
            return false;
        }
        match self.unanswered() {
            Some(u) => {
                self.go(u);
                false
            }
            None => true,
        }
    }

    /// ↑/↓ over the page's options and "Other", wrapping; on a single-select the highlight picks.
    pub fn move_cursor(&mut self, down: bool) {
        let Some(x) = self.questions.get(self.page) else { return };
        let (n, multi) = (x.options.len() + 1, x.multi);
        self.cursor = if down { (self.cursor + 1) % n } else { (self.cursor + n - 1) % n };
        if !multi {
            self.pick(self.page, self.cursor);
        }
    }

    /// Markdown preview of the picked option of question `q` (single-select only, like Claude).
    pub fn preview(&self, q: usize) -> Option<&str> {
        let x = self.questions.get(q).filter(|x| !x.multi)?;
        let o = *self.picked.get(q)?.first()?;
        x.previews.get(o).map(String::as_str).filter(|s| !s.is_empty())
    }

    /// `AskUserQuestion`'s `answers` (`{question: label}`, multi-select labels joined by ", " as the CLI does).
    /// None until every question has a pick or was skipped; "Other" left empty answers "Something else".
    pub fn answers(&self) -> Option<serde_json::Map<String, Value>> {
        self.questions
            .iter()
            .enumerate()
            .map(|(q, x)| {
                if self.skipped.get(q).copied().unwrap_or(false) {
                    return Some((x.question.clone(), Value::String(NO_PREFERENCE.into())));
                }
                let mut picks = self.picked.get(q)?.clone();
                picks.sort_unstable();
                let labels: Vec<String> = picks
                    .iter()
                    .filter_map(|&o| match x.options.get(o) {
                        Some((l, _)) => Some(l.clone()),
                        None if o == x.options.len() => Some(Some(self.other_of(q).trim()).filter(|t| !t.is_empty()).unwrap_or("Something else").to_string()),
                        None => None,
                    })
                    .collect();
                (!labels.is_empty()).then(|| (x.question.clone(), Value::String(labels.join(", "))))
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
    /// Context compaction: running until `done`, then a marker (`from` = tokens before, `to` = after).
    Compact {
        done: bool,
        #[serde(default)]
        from: u64,
        #[serde(default)]
        to: Option<u64>,
        #[serde(default)]
        idle: bool,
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

/// A slash command or skill the agent advertises (ACP `available_commands_update`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "CmdRepr")]
pub struct Cmd {
    pub name: String,
    pub description: String,
    /// What the command takes ("[args]"); empty: it runs without an argument.
    pub hint: String,
}

/// Saved transcripts hold commands as plain names; accept both shapes.
#[derive(Deserialize)]
#[serde(untagged)]
enum CmdRepr {
    Name(String),
    Full { name: String, #[serde(default)] description: String, #[serde(default)] hint: String },
}

impl From<CmdRepr> for Cmd {
    fn from(r: CmdRepr) -> Self {
        match r {
            CmdRepr::Name(name) => Cmd { name, ..Cmd::default() },
            CmdRepr::Full { name, description, hint } => Cmd { name, description, hint },
        }
    }
}

/// The agent's new list; a name sent without a description keeps the one already known
/// (Claude's init lists bare names, its `initialize` reply carries the descriptions).
fn merge_commands(old: &[Cmd], update: &Value) -> Vec<Cmd> {
    let mut out: Vec<Cmd> = vec![];
    for c in update.as_array().into_iter().flatten() {
        let Some(name) = c["name"].as_str() else { continue };
        let text = |k: &str| c[k].as_str().unwrap_or_default().to_string();
        let mut cmd = Cmd { name: name.to_string(), description: text("description"), hint: c["input"]["hint"].as_str().map_or_else(|| text("argumentHint"), str::to_string) };
        if cmd.description.is_empty()
            && let Some(o) = old.iter().find(|o| o.name == cmd.name)
        {
            cmd.description.clone_from(&o.description);
            if cmd.hint.is_empty() {
                cmd.hint.clone_from(&o.hint);
            }
        }
        if !out.iter().any(|o| o.name == cmd.name) {
            out.push(cmd);
        }
    }
    out
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Transcript {
    pub items: Vec<Item>,
    pub usage: Usage,
    /// Title the agent gave the session, if any.
    pub title: Option<String>,
    /// Slash commands the agent advertises.
    pub commands: Vec<Cmd>,
    /// Token to resume the agent's own session later (Claude session id, Codex thread id).
    #[serde(default)]
    pub resume: Option<String>,
    /// Every artifact version, oldest first.
    #[serde(default)]
    pub artifacts: Vec<crate::Artifact>,
    /// The agent's plugin band (Claude Code mods' `AbovePrompt` tree); redrawn live, not saved.
    #[serde(skip)]
    pub above_prompt: Option<Value>,
    /// The agent's MCP servers and their state (Claude's `mcp_status`), for Conectores.
    #[serde(default)]
    pub mcp: Vec<McpServer>,
    /// What fills the context window, by category (Claude's `get_context_usage`).
    #[serde(default)]
    pub context: Option<ContextUsage>,
    /// Claude Code's background tasks, oldest first (Moe's `_meta.moe.task`); live, not saved.
    #[serde(skip)]
    pub tasks: Vec<BgTask>,
    /// Since when (unix ms) the agent works with no prompt of Moe's: a background task woke it
    /// after its turn ended. Its `result` (`awake: false`) closes it; live, not saved.
    #[serde(skip)]
    pub awake: Option<u64>,
    /// Prompt cache TTL in seconds observed on this live session (3600 for 1h, 300 for 5m).
    #[serde(skip)]
    pub cache_ttl_secs: Option<u64>,
    /// The agent's guess at the next user message (Moe's `_meta.moe.suggestion`); live, cleared by the next prompt.
    #[serde(skip)]
    pub suggestion: Option<String>,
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
            previews: q["options"].as_array().into_iter().flatten().map(|o| s(&o["preview"])).collect(),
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
        // From here the prompt's own turn shows the work.
        self.awake = None;
        self.suggestion = None;
    }

    /// Folds one task event from Moe's Claude adapter: `event` is started, progress, done
    /// (`task_notification`) or updated (`task_updated`'s patch status). A task first seen by a
    /// later event (Moe attached mid-way) is added with what that event knows.
    fn task_event(&mut self, e: &Value, at: u64) {
        let Some(id) = e["id"].as_str() else { return };
        let i = self.tasks.iter().position(|t| t.id == id).unwrap_or_else(|| {
            self.tasks.push(BgTask { id: id.into(), kind: String::new(), title: id.into(), status: TaskStatus::Running, started_at: at, ended_at: None, duration_ms: None, summary: String::new(), output_file: None, parent: None });
            self.tasks.len() - 1
        });
        let t = &mut self.tasks[i];
        let s = |k: &str| e[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        if let Some(k) = s("kind") {
            t.kind = k;
        }
        t.parent = s("parent").or(t.parent.take());
        t.output_file = s("outputFile").or(t.output_file.take());
        t.duration_ms = e["durationMs"].as_u64().or(t.duration_ms);
        if let Some(x) = s("summary") {
            // Never announced (no task_started seen): its summary names it better than its id.
            if t.title == t.id {
                t.title = one_line(&x);
            }
            t.summary = x;
        }
        if let Some(x) = s("title") {
            t.title = x;
        }
        let status = TaskStatus::parse(e["status"].as_str().unwrap_or("running"));
        match e["event"].as_str() {
            Some("done") => {
                t.status = status;
                if status != TaskStatus::Running {
                    t.ended_at.get_or_insert(at);
                }
            }
            // Claude Desktop: a kill that lands after the task completed reads as stopped.
            Some("updated") if status == TaskStatus::Stopped && t.status == TaskStatus::Completed => t.status = TaskStatus::Stopped,
            _ => {}
        }
    }

    /// `background_tasks_changed`: the full list of tasks alive now. Unknown ones are added as
    /// running; running ones missing from it ended without a notification Moe saw.
    fn live_tasks(&mut self, live: &[Value], at: u64) {
        for l in live {
            self.task_event(&json!({"event": "started", "id": l["id"], "kind": l["kind"], "title": l["title"], "parent": l["parent"]}), at);
        }
        for t in self.tasks.iter_mut().filter(|t| t.status == TaskStatus::Running && !live.iter().any(|l| l["id"] == t.id.as_str())) {
            t.status = TaskStatus::Completed;
            t.ended_at = Some(at);
        }
    }

    /// The agent process is gone: its background tasks and any work of its own died with it.
    pub fn agent_exited(&mut self) {
        let at = now_ms();
        for t in self.tasks.iter_mut().filter(|t| t.status == TaskStatus::Running) {
            t.status = TaskStatus::Stopped;
            t.ended_at = Some(at);
        }
        self.awake = None;
    }

    pub fn tasks_running(&self) -> bool {
        self.tasks.iter().any(|t| t.status == TaskStatus::Running)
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
            page: 0,
            other: vec![],
            skipped: vec![],
            cursor: 0,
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

    /// A prompt still waits for its turn end: the last user message comes after the last
    /// turn end (or error). Output after a turn end without a new prompt is the agent working
    /// on its own (a background task woke it), not a turn Moe could ever see end.
    pub fn awaiting_turn_end(&self) -> bool {
        let ended = self.items.iter().rposition(|i| matches!(i, Item::TurnEnd { .. } | Item::Error { .. }));
        self.items.iter().rposition(|i| matches!(i, Item::User { .. })) > ended
    }

    fn turn_start(&self) -> usize {
        self.items.iter().rposition(|i| matches!(i, Item::User { .. })).unwrap_or(0)
    }

    /// Items since the last user message.
    pub fn turn_items(&self) -> &[Item] {
        &self.items[self.turn_start()..]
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
    if let Some(s) = u["_meta"]["moe"]["server"].as_str() {
        t.server = Some(s.to_string());
    }
    if let Some(n) = u["_meta"]["moe"]["tool"].as_str() {
        t.name = Some(n.to_string());
        t.input = u["rawInput"].as_object().map(|_| u["rawInput"].clone());
    }
    let sub = &u["_meta"]["moe"]["subagent"];
    if let (Some(latest), Some(n)) = (sub["latest"].as_str(), sub["count"].as_u64()) {
        t.activity = Some((latest.to_string(), n as u32));
    }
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
    #[test]
    fn commands_keep_descriptions_across_updates_and_old_saves_load() {
        let rich = json!([{"name": "review", "description": "Review a PR", "argumentHint": "[pr]"}]);
        let first = merge_commands(&[], &rich);
        assert_eq!(first, [Cmd { name: "review".into(), description: "Review a PR".into(), hint: "[pr]".into() }]);
        // Claude's init lists bare names afterwards: the descriptions stay.
        assert_eq!(merge_commands(&first, &json!([{"name": "review", "description": ""}, {"name": "init"}])).iter().map(|c| c.description.as_str()).collect::<Vec<_>>(), ["Review a PR", ""]);
        let old: Vec<Cmd> = serde_json::from_str(r#"["clear", {"name": "x", "description": "d"}]"#).unwrap();
        assert_eq!(old[0].name, "clear");
        assert_eq!(old[1].description, "d");
    }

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

    fn task(m: &Value) -> Value {
        up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": m}}))
    }

    #[test]
    fn a_background_task_runs_then_finishes_with_its_elapsed_time() {
        let mut t = Transcript::default();
        t.apply(&task(&json!({"at": 1_000, "task": {"event": "started", "id": "b1", "kind": "local_bash", "title": "npm test"}})));
        let b = &t.tasks[0];
        assert_eq!((b.status, b.title.as_str(), b.kind.as_str(), b.started_at), (TaskStatus::Running, "npm test", "local_bash", 1_000));
        assert_eq!(b.elapsed_ms(4_500), 3_500, "live while running");
        assert!(t.tasks_running());
        t.apply(&task(&json!({"at": 2_000, "task": {"event": "progress", "id": "b1", "summary": "ran 3 of 9"}})));
        assert_eq!((t.tasks[0].status, t.tasks[0].summary.as_str(), t.tasks[0].title.as_str()), (TaskStatus::Running, "ran 3 of 9", "npm test"));
        t.apply(&task(&json!({"at": 6_000, "task": {"event": "done", "id": "b1", "status": "failed", "summary": "exit 1", "outputFile": "/tmp/b1.out"}})));
        let b = &t.tasks[0];
        assert_eq!((b.status, b.ended_at, b.output_file.as_deref(), b.summary.as_str()), (TaskStatus::Failed, Some(6_000), Some("/tmp/b1.out"), "exit 1"));
        assert_eq!(b.elapsed_ms(99_000), 5_000, "frozen at the end");
        assert!(!t.tasks_running());
        // The CLI's own duration wins over Moe's clock.
        t.apply(&task(&json!({"at": 7_000, "task": {"event": "started", "id": "a1", "kind": "local_agent", "title": "Explore"}})));
        t.apply(&task(&json!({"at": 9_000, "task": {"event": "done", "id": "a1", "status": "completed", "durationMs": 1_234}})));
        assert_eq!(t.tasks[1].elapsed_ms(99_000), 1_234);
        // Claude Desktop: killed after it completed reads as stopped; a kill of a failed one changes nothing.
        t.apply(&task(&json!({"task": {"event": "updated", "id": "a1", "status": "stopped"}})));
        t.apply(&task(&json!({"task": {"event": "updated", "id": "b1", "status": "stopped"}})));
        assert_eq!((t.tasks[1].status, t.tasks[0].status), (TaskStatus::Stopped, TaskStatus::Failed));
    }

    #[test]
    fn tasks_seen_late_and_the_live_list() {
        let mut t = Transcript::default();
        // A notification for a task Moe never saw start (attached mid-way) still lists it, named by its summary.
        t.apply(&task(&json!({"at": 5, "task": {"event": "done", "id": "x", "status": "completed", "summary": "Background command \"ls\" completed\nmore"}})));
        assert_eq!((t.tasks[0].title.as_str(), t.tasks[0].status), ("Background command \"ls\" completed…", TaskStatus::Completed));
        t.apply(&task(&json!({"at": 10, "task": {"event": "started", "id": "gone", "title": "old"}})));
        t.apply(&task(&json!({"at": 20, "tasks": [{"id": "w1", "kind": "local_workflow", "title": "Review"}, {"id": "s1", "kind": "local_agent", "title": "step", "parent": "w1"}]})));
        let ids: Vec<(&str, TaskStatus)> = t.tasks.iter().map(|b| (b.id.as_str(), b.status)).collect();
        assert_eq!(ids, [("x", TaskStatus::Completed), ("gone", TaskStatus::Completed), ("w1", TaskStatus::Running), ("s1", TaskStatus::Running)]);
        assert_eq!((t.tasks[1].ended_at, t.tasks[3].parent.as_deref()), (Some(20), Some("w1")));
        t.agent_exited();
        assert!(!t.tasks_running(), "the agent's exit takes its tasks along");
        assert_eq!(t.tasks[2].status, TaskStatus::Stopped);
    }

    #[test]
    fn a_tool_started_before_a_steer_is_closed_with_the_turn() {
        let mut t = Transcript::default();
        t.push_user("go".into(), vec![]);
        t.apply(&json!({"update": {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "sleep", "status": "in_progress"}}));
        t.push_user("steer".into(), vec![]);
        t.end_turn(&json!({"stopReason": "cancelled"}), 1);
        assert_eq!(t.tools().next().unwrap().status, ToolStatus::Failed);
    }

    #[test]
    fn work_a_task_woke_shows_until_its_result() {
        let mut t = Transcript::default();
        t.push_user("oi".into(), vec![]);
        t.end_turn(&json!({"stopReason": "end_turn"}), 1);
        t.apply(&task(&json!({"at": 50, "task": {"event": "done", "id": "b1", "status": "completed"}, "awake": true})));
        assert_eq!(t.awake, Some(50));
        assert!(!t.awaiting_turn_end(), "still not a turn of Moe's (card #28)");
        t.apply(&task(&json!({"at": 90, "awake": false})));
        assert_eq!(t.awake, None);
        t.apply(&task(&json!({"awake": true})));
        t.push_user("again".into(), vec![]);
        assert_eq!(t.awake, None, "a new prompt's own turn takes over");
    }

    #[test]
    fn a_turn_is_awaited_only_while_a_prompt_has_no_end() {
        let mut t = Transcript::default();
        assert!(!t.awaiting_turn_end(), "empty");
        t.push_user("oi".into(), vec![]);
        t.apply(&up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "..."}})));
        assert!(t.awaiting_turn_end(), "prompt sent, no end yet");
        t.end_turn(&json!({"stopReason": "end_turn"}), 1);
        assert!(!t.awaiting_turn_end());
        // The agent works on after its turn ended (a background task woke it): not a turn of Moe's.
        t.apply(&up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "done in background"}})));
        assert!(!t.awaiting_turn_end(), "output after a turn end with no new prompt");
        t.push_user("again".into(), vec![]);
        assert!(t.awaiting_turn_end());
        t.items.push(Item::Error { text: "agent exited".into() });
        assert!(!t.awaiting_turn_end(), "an error ends the turn too");
    }

    fn tool(kind: &str, title: &str, status: ToolStatus) -> Tool {
        Tool { id: String::new(), title: title.into(), kind: kind.into(), status, command: None, output: String::new(), diffs: vec![], images: vec![], server: None, name: None, input: None, activity: None }
    }

    #[test]
    fn step_counts_group_by_verb_in_first_seen_order() {
        let ok = ToolStatus::Done;
        let mut mcp = tool("other", "backboard: list tasks", ok);
        mcp.server = Some("backboard".into());
        let ts = [tool("execute", "ls", ok), tool("read", "Read a", ok), tool("execute", "cargo test", ToolStatus::Failed), tool("read", "Read b", ok), tool("other", "ToolSearch", ok), mcp];
        let refs: Vec<&Tool> = ts.iter().collect();
        let (parts, more) = step_counts(&refs);
        let got: Vec<(StepWork, usize, usize)> = parts.into_iter().map(|p| (p.work, p.n, p.failed)).collect();
        assert_eq!(got, vec![(StepWork::Commands, 2, 1), (StepWork::Reads, 2, 0), (StepWork::Tools, 1, 0), (StepWork::Server("backboard".into()), 1, 0)]);
        assert_eq!(more, None, "4 parts: one left over is shown, not folded");
    }

    #[test]
    fn step_counts_fold_the_rest_into_more_actions() {
        let f = ToolStatus::Failed;
        let ts = [tool("execute", "ls", ToolStatus::Done), tool("read", "Read a", ToolStatus::Done), tool("edit", "Edit a", ToolStatus::Done), tool("search", "Grep x", f), tool("fetch", "Fetch u", ToolStatus::Done), tool("fetch", "Fetch v", f), tool("other", "Agent: look around", ToolStatus::Done)];
        let refs: Vec<&Tool> = ts.iter().collect();
        let (parts, more) = step_counts(&refs);
        assert_eq!(parts.iter().map(|p| p.work.clone()).collect::<Vec<_>>(), vec![StepWork::Commands, StepWork::Reads, StepWork::Edits]);
        let more = more.unwrap();
        assert_eq!((more.n, more.failed), (4, 2));
    }

    #[test]
    fn subagent_activity_rides_on_the_agent_row() {
        let mut t = Transcript::default();
        t.apply(&up(json!({"sessionUpdate": "tool_call", "toolCallId": "a", "title": "Agent: look", "kind": "other", "status": "in_progress"})));
        t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "a", "_meta": {"moe": {"subagent": {"latest": "Read", "count": 2}}}})));
        let a = t.tools().next().unwrap();
        assert_eq!((a.activity.clone(), a.status), (Some(("Read".into(), 2)), ToolStatus::Running));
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
        assert_eq!(tool.server, None);
        // An MCP call keeps its server through updates that do not repeat it.
        t.apply(&up(json!({"sessionUpdate": "tool_call", "toolCallId": "2", "title": "backboard: list tasks", "kind": "other", "status": "in_progress", "_meta": {"moe": {"server": "backboard"}}})));
        t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "2", "status": "completed"})));
        assert_eq!(t.tools().nth(1).unwrap().server.as_deref(), Some("backboard"));
        // Moe's own tools keep their name and raw input for the card view.
        t.apply(&up(json!({"sessionUpdate": "tool_call", "toolCallId": "3", "title": "moe: integrate", "kind": "other", "status": "in_progress", "rawInput": {"card": 33}, "_meta": {"moe": {"server": "moe", "tool": "integrate"}}})));
        t.apply(&up(json!({"sessionUpdate": "tool_call_update", "toolCallId": "3", "status": "completed"})));
        let moe = t.tools().nth(2).unwrap();
        assert_eq!((moe.name.as_deref(), moe.input.as_ref().map(|i| i["card"].clone())), (Some("integrate"), Some(json!(33))));
        assert_eq!(t.tools().next().unwrap().name, None);
    }

    #[test]
    fn suggestion_arrives_after_a_turn_and_the_next_prompt_clears_it() {
        let mut t = Transcript::default();
        t.apply(&task(&json!({"suggestion": " run the tests "})));
        assert_eq!(t.suggestion.as_deref(), Some("run the tests"));
        t.apply(&task(&json!({"suggestion": ""})));
        assert_eq!(t.suggestion, None);
        t.apply(&task(&json!({"suggestion": "x"})));
        t.push_user("go".into(), vec![]);
        assert_eq!(t.suggestion, None);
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
        t.apply(&up(json!({"sessionUpdate": "compaction", "status": "completed", "preTokens": 150_000, "postTokens": 32_000})));
        assert_eq!(t.items.iter().filter(|i| matches!(i, Item::Compact { .. })).count(), 1);
        assert!(t.items.contains(&Item::Compact { done: true, from: 150_000, to: Some(32_000), idle: false }));
        t.apply(&up(json!({"sessionUpdate": "session_info_update", "_meta": {"moe": {"cacheTtlSecs": 3600}}})));
        assert_eq!(t.cache_ttl_secs, Some(3600));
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

    fn ask(qs: Value) -> Permission {
        let mut t = Transcript::default();
        t.push_permission(json!(1), &json!({"toolCall": {"title": "AskUserQuestion", "_meta": {"moe": {"questions": qs}}}, "options": []}));
        let Some(Item::Permission(p)) = t.items.pop() else { panic!() };
        p
    }

    fn two() -> Permission {
        ask(json!([
            {"header": "Base", "question": "Which branch?", "multiSelect": false, "options": [{"label": "develop", "description": "d", "preview": "# dev"}, {"label": "main", "description": "m"}]},
            {"header": "Do", "question": "What?", "multiSelect": true, "options": [{"label": "a", "description": "", "preview": "ignored"}, {"label": "b", "description": ""}]}
        ]))
    }

    #[test]
    fn questions_pick_and_answer() {
        let mut p = two();
        assert_eq!((p.questions.len(), p.questions[1].multi, p.questions[0].options[1].0.as_str()), (2, true, "main"));
        assert_eq!(p.answers(), None);
        p.pick(0, 0);
        p.pick(0, 1);
        p.pick(1, 1);
        p.pick(1, 0);
        p.pick(1, 1);
        p.pick(1, 1);
        let a = p.answers().unwrap();
        // Multi-select labels in option order, joined like the CLI does.
        assert_eq!((a["Which branch?"].as_str(), a["What?"].as_str()), (Some("main"), Some("a, b")));
        p.pick(1, 9);
        assert!(!p.is_picked(1, 9));
    }

    #[test]
    fn questions_navigate_one_page_at_a_time() {
        let mut p = two();
        assert_eq!(p.page, 0);
        // Next waits for an answer.
        assert!(!p.next());
        assert_eq!(p.page, 0);
        p.pick(0, 1);
        assert!(!p.next());
        assert_eq!(p.page, 1);
        assert!(p.is_last());
        // Submit waits for every question.
        assert!(!p.next());
        p.pick(1, 0);
        assert!(p.next());
        p.go(0);
        assert_eq!((p.page, p.cursor), (0, 1));
        p.go(5);
        assert_eq!(p.page, 0);
        // ↑/↓ wrap over the options and "Other"; a single-select picks as it moves.
        p.move_cursor(true);
        assert_eq!((p.cursor, p.picked[0].clone()), (2, vec![2]));
        p.move_cursor(true);
        assert_eq!((p.cursor, p.picked[0].clone()), (0, vec![0]));
        p.move_cursor(false);
        assert_eq!(p.cursor, 2);
        // A multi-select only moves the highlight.
        p.go(1);
        p.move_cursor(true);
        assert_eq!((p.cursor, p.picked[1].clone()), (1, vec![0]));
    }

    #[test]
    fn questions_other_has_its_own_text_per_question() {
        let mut p = two();
        p.pick(0, 2);
        p.set_other(0, "  feature  ");
        p.pick(1, 2);
        p.pick(1, 1);
        let a = p.answers().unwrap();
        assert_eq!((a["Which branch?"].as_str(), a["What?"].as_str()), (Some("feature"), Some("b, Something else")));
        p.set_other(1, "c");
        assert_eq!(p.answers().unwrap()["What?"], "b, c");
        assert_eq!((p.other_of(0), p.other_of(7)), ("  feature  ", ""));
    }

    #[test]
    fn questions_skip_answers_no_preference() {
        let mut p = two();
        p.pick(0, 0);
        assert!(!p.skip());
        assert_eq!((p.page, p.picked[0].clone(), p.skipped[0]), (1, vec![], true));
        // Last page: skipping goes back to the first unanswered question, then sends.
        p.go(0);
        p.go(1);
        assert!(p.skip());
        let a = p.answers().unwrap();
        assert_eq!((a["Which branch?"].as_str(), a["What?"].as_str()), (Some(NO_PREFERENCE), Some(NO_PREFERENCE)));
        // Picking again undoes the skip.
        p.pick(0, 1);
        assert_eq!(p.answers().unwrap()["Which branch?"], "main");
        let mut p = two();
        p.go(1);
        assert!(!p.skip());
        assert_eq!(p.page, 0);
    }

    #[test]
    fn questions_preview_only_on_single_select() {
        let mut p = two();
        assert_eq!(p.preview(0), None);
        p.pick(0, 0);
        assert_eq!(p.preview(0), Some("# dev"));
        p.pick(0, 1);
        assert_eq!(p.preview(0), None);
        p.pick(1, 0);
        assert_eq!(p.preview(1), None);
        // Saved transcripts from before previews still load.
        let old = json!({"header": "h", "question": "q", "multi": false, "options": [["a", ""]]});
        assert_eq!(serde_json::from_value::<Question>(old).unwrap().previews, [] as [std::string::String; 0]);
    }

    #[test]
    fn empty_thoughts_are_ignored_and_errors_deduplicate_preceding_agent_text() {
        let mut t = Transcript::default();
        t.apply(&json!({"update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": ""}}}));
        assert!(t.items.is_empty(), "empty thought chunk must not push an empty Thought item");
        t.apply(&json!({"update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Checking files..."}}}));
        assert_eq!(t.items, vec![Item::Thought { text: "Checking files...".into() }]);

        let msg = "You've hit your 5-hour limit · resets 9pm";
        t.apply(&json!({"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": msg}}}));
        t.apply(&json!({"update": {"sessionUpdate": "error", "message": msg}}));
        assert_eq!(t.items.len(), 2);
        assert_eq!(t.items[1], Item::Error { text: msg.into() });
        // Repeated identical error is ignored.
        t.apply(&json!({"update": {"sessionUpdate": "error", "message": msg}}));
        assert_eq!(t.items.len(), 2);
    }
}

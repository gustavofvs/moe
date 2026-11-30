use super::{Deserialize, Img, Serialize, Value, block_image, block_text};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolStatus {
    Pending,
    Running,
    Done,
    Failed,
}

impl ToolStatus {
    pub(super) fn parse(s: &str) -> Self {
        match s {
            "in_progress" => ToolStatus::Running,
            "completed" => ToolStatus::Done,
            "failed" => ToolStatus::Failed,
            _ => ToolStatus::Pending,
        }
    }
}

/// One tool call executed inside a subagent (stored on its parent `Agent` tool row, card #36).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentStep {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub failed: bool,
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
        let (old_set, new_set): (std::collections::HashSet<&str>, std::collections::HashSet<&str>) = (old.iter().copied().collect(), new.iter().copied().collect());
        let removed = old.iter().filter(|l| !new_set.contains(*l)).count();
        let added = new.iter().filter(|l| !old_set.contains(*l)).count();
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
    /// Ordered list of tool calls executed by this subagent (card #36).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subagent_steps: Vec<SubagentStep>,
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

pub(super) fn fill_tool(t: &mut Tool, u: &Value) {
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
    if let Some(call) = sub.get("call").filter(|c| c.is_object())
        && let Some(name) = call["name"].as_str().filter(|s| !s.is_empty())
    {
        let id = call["id"].as_str().unwrap_or_default().to_string();
        let detail = call["detail"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        if !id.is_empty() && let Some(existing) = t.subagent_steps.iter_mut().find(|s| s.id == id) {
            existing.name = name.to_string();
            if detail.is_some() {
                existing.detail = detail;
            }
        } else if t.subagent_steps.len() < 200 {
            t.subagent_steps.push(SubagentStep { id, name: name.to_string(), detail, done: false, failed: false });
        }
    }
    if let Some(res) = sub.get("result").filter(|r| r.is_object())
        && let Some(id) = res["id"].as_str()
        && let Some(step) = t.subagent_steps.iter_mut().find(|s| s.id == id)
    {
        step.done = true;
        step.failed = res["failed"].as_bool().unwrap_or(false);
    }
    if matches!(t.status, ToolStatus::Done | ToolStatus::Failed) {
        for step in &mut t.subagent_steps {
            step.done = true;
        }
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

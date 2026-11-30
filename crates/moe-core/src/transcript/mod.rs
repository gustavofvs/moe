//! A session's chat, folded from ACP `session/update` notifications.
//! Items are only appended (plans and tools update in place), so an item's index
//! is a stable identity for UI animations.

use std::sync::Arc;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::orchestrator::Decision;

mod apply;
mod items;
mod permission;
mod tasks;
#[cfg(test)]
mod tests;
mod tools;

use apply::{block_image, block_text, command_of};

pub use items::*;
pub use permission::*;
pub use tasks::*;
pub use tools::*;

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

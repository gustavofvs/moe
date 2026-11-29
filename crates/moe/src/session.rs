//! One chat with one agent: its transcript plus the live connection state.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use moe_acp::{AgentKind, Client};
use moe_core::{Level, Transcript};
use serde_json::Value;

pub struct Session {
    pub id: u64,
    pub agent: AgentKind,
    pub cwd: PathBuf,
    pub title: String,
    pub t: Transcript,
    pub client: Option<Arc<Client>>,
    pub acp_id: Option<String>,
    pub connecting: bool,
    pub running: bool,
    pub turn_started: Option<Instant>,
    /// Orchestrator follow-ups sent since the user's last own message.
    pub rounds: u32,
    pub level: Level,
    /// Prompts typed before the agent finished connecting.
    pub queue: Vec<Vec<Value>>,
    /// Session that spawned this one through the sessions MCP.
    pub parent: Option<u64>,
    /// Typewriter reveal of the streaming answer: (item index, bytes shown).
    pub reveal: (usize, usize),
    /// Git branch at creation (sidebar groups by it), and whether cwd is the repo's main checkout.
    pub branch_name: Option<String>,
    /// Models the agent offers (from session/new).
    pub models: Vec<ModelOpt>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The model/effort changed since the last prompt: send it with the next one.
    pub choice_dirty: bool,
    pub last_activity: std::time::SystemTime,
    /// The last turn or connection failed.
    pub failed: bool,
    /// File name in the sessions folder.
    pub key: String,
    /// Hidden from the sidebar (Archive).
    pub archived: bool,
    /// Agent history being replayed by session/load: drop it, we have ours.
    pub replaying: bool,
    /// Forked: the first message carries the earlier conversation.
    pub fork_context: bool,
    /// default, acceptEdits, plan, auto or bypassPermissions.
    pub perm_mode: String,
    /// chat, coordinator (a project's orchestrator) or worker (holds a kanban card).
    pub role: String,
    /// The kanban card a worker holds.
    pub card_id: Option<i64>,
    /// A worker's own git worktree.
    pub worktree: Option<PathBuf>,
    /// Last agent output line applied (holder journal sequence), for reattaching.
    pub last_seq: u64,
    /// Sent ahead of the next user message, not shown in its bubble (a coordinator's
    /// instructions when it starts from the user's request).
    /// Messages sent while a turn was running; each goes out when a turn ends, in order.
    pub queued: Vec<(String, Vec<moe_core::Img>)>,
    pub preamble: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelOpt {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
}

/// Models listed before a session exists; the real list replaces it on connect.
pub fn default_models(agent: AgentKind) -> Vec<ModelOpt> {
    let all = ["low", "medium", "high", "xhigh", "max"].map(String::from).to_vec();
    let m = |id: &str, name: &str, efforts: &[String]| ModelOpt { id: id.into(), name: name.into(), efforts: efforts.to_vec() };
    match agent {
        AgentKind::Claude => vec![m("opus", "Opus", &all), m("sonnet", "Sonnet", &all), m("haiku", "Haiku", &[])],
        AgentKind::Codex => vec![m("default", "Codex", &["low", "medium", "high", "xhigh"].map(String::from))],
        AgentKind::Agy => vec![m("default", "Gemini", &[])],
    }
}

/// ACP-like `models` from a session/new result.
pub fn parse_models(v: &Value) -> (Vec<ModelOpt>, Option<String>) {
    let list = v["models"]["availableModels"].as_array().cloned().unwrap_or_default();
    let models = list
        .iter()
        .map(|m| ModelOpt {
            id: m["modelId"].as_str().unwrap_or_default().to_string(),
            name: m["name"].as_str().or(m["modelId"].as_str()).unwrap_or_default().to_string(),
            efforts: m["efforts"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
        })
        .filter(|m| !m.id.is_empty())
        .collect();
    (models, v["models"]["currentModelId"].as_str().map(str::to_string))
}

/// Current branch of a folder, if it is a git checkout.
pub fn git_branch(dir: &std::path::Path) -> Option<String> {
    // symbolic-ref also works in a repo with no commits yet (rev-parse fails there).
    let out = std::process::Command::new("git").args(["symbolic-ref", "--short", "HEAD"]).current_dir(dir).output().ok()?;
    let b = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && !b.is_empty() {
        return Some(b);
    }
    let out = std::process::Command::new("git").args(["rev-parse", "--short", "HEAD"]).current_dir(dir).output().ok()?;
    let b = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !b.is_empty()).then_some(b)
}

/// "18m", "11h", "3d" since `t`.
pub fn ago(t: std::time::SystemTime) -> String {
    let s = t.elapsed().map_or(0, |d| d.as_secs());
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

impl Session {
    pub fn new(id: u64, agent: AgentKind, cwd: PathBuf, level: Level) -> Self {
        Session {
            id,
            agent,
            cwd,
            title: String::new(),
            t: Transcript::default(),
            client: None,
            acp_id: None,
            connecting: false,
            running: false,
            turn_started: None,
            rounds: 0,
            level,
            queue: vec![],
            parent: None,
            reveal: (usize::MAX, 0),
            branch_name: None,
            models: default_models(agent),
            model: None,
            effort: None,
            choice_dirty: false,
            last_activity: std::time::SystemTime::now(),
            failed: false,
            key: crate::store::new_key(),
            archived: false,
            replaying: false,
            fork_context: false,
            perm_mode: "default".into(),
            role: "chat".into(),
            card_id: None,
            worktree: None,
            last_seq: 0,
            preamble: None,
            queued: vec![],
        }
    }

    pub fn display_title(&self) -> &str {
        self.t.title.as_deref().filter(|s| !s.is_empty()).unwrap_or(&self.title)
    }

    pub fn status(&self) -> &'static str {
        if self.connecting {
            "connecting"
        } else if self.running {
            "running"
        } else if self.client.is_some() {
            "idle"
        } else {
            "closed"
        }
    }

    pub fn folder(&self) -> String {
        self.cwd.file_name().map_or_else(|| self.cwd.display().to_string(), |n| n.to_string_lossy().into_owned())
    }

    /// `repo:branch` for plugins like Backboard, when the folder is a git checkout.
    pub fn branch(&self) -> Option<String> {
        self.branch_name.as_ref().map(|b| format!("{}:{b}", self.folder()))
    }


    /// Advances the typewriter one frame. Returns true while there is more to show.
    pub fn tick_reveal(&mut self) -> bool {
        let Some((idx, text)) = self.t.items.iter().enumerate().rev().find_map(|(i, it)| match it {
            moe_core::Item::Agent { text, .. } => Some((i, text)),
            _ => None,
        }) else {
            return false;
        };
        if self.reveal.0 != idx {
            // A new answer starts hidden only while streaming; old ones show in full.
            self.reveal = (idx, if self.running { 0 } else { text.len() });
        }
        let len = text.len();
        if self.reveal.1 >= len {
            return false;
        }
        // Ease toward the end: fast for big backlogs, steady for a trickle.
        let step = ((len - self.reveal.1) / 6).max(4);
        let mut to = (self.reveal.1 + step).min(len);
        while !text.is_char_boundary(to) {
            to += 1;
        }
        self.reveal.1 = to;
        to < len
    }

    /// Bytes of item `idx` to show (full unless it is the one being revealed).
    pub fn shown(&self, idx: usize, len: usize) -> usize {
        if self.reveal.0 == idx { self.reveal.1.min(len) } else { len }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn typewriter_reveals_on_char_boundaries() {
        let mut s = Session::new(1, AgentKind::Claude, ".".into(), Level::Full);
        s.running = true;
        s.t.push_user("x".into(), vec![]);
        s.t.apply(&json!({"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ação é ótima, não é? ".repeat(5)}}}));
        let mut frames = 0;
        while s.tick_reveal() {
            frames += 1;
            let len = s.shown(1, usize::MAX);
            assert!(frames < 200);
            if let moe_core::Item::Agent { text, .. } = &s.t.items[1] {
                assert!(text.is_char_boundary(len));
            }
        }
        assert!(frames > 2);
    }
}

//! Orchestrator mode: Moe as a work engine (see `docs/adr/0006-orchestrator-mode.md`).
//! Each project has a kanban in SQLite (the source of truth) and, when switched on, a
//! coordinator session that triages every demand (urgent:
//! take it now; otherwise plan), decides whether to do it itself or spawn a worker, and
//! integrates finished cards one at a time.
//!
//! Moe enforces the rails, not the agents: at most `WIP_LIMIT` workers per project, spawn
//! depth 1, a lease per card renewed while the worker is active (a silent worker loses
//! its card and its old epoch is fenced off), gates run by Moe itself, serial merges.

use std::path::{Path, PathBuf};
use std::time::Duration;

use moe_db::Card;

use crate::app::Moe;
use crate::store;

mod adr;
mod cards;
mod coordinator;
mod gates;
mod integrate;
mod leases;
mod night_shift;
mod prompts;
mod worktree;

pub use cards::tool_allowed;
use integrate::integrate_branch;

pub use adr::*;
pub use gates::*;
pub use night_shift::*;
pub use prompts::*;
pub use worktree::*;

/// Workers at once when the project has no limit of its own.
pub const WIP_LIMIT: i64 = 3;

/// The project's worker limit (right-click the Orquestrador row), from the database.
pub fn wip_limit(project: &Path) -> i64 {
    store::with("wip limit", |db| db.setting(&format!("wip:{}", project_key(project)))).flatten().and_then(|v| v.parse().ok()).filter(|n| (1..=10).contains(n)).unwrap_or(WIP_LIMIT)
}

/// The branch workers start from and integration merges into (asked once, then kept).
pub fn base_branch(project: &Path) -> Option<String> {
    store::with("base branch", |db| db.setting(&format!("base:{}", project_key(project)))).flatten().filter(|b| !b.is_empty())
}

pub fn set_base_branch(project: &Path, branch: &str) {
    tracing::info!(project = %project.display(), branch, "base branch set");
    store::with("base branch", |db| db.set_setting(&format!("base:{}", project_key(project)), branch));
}

pub fn set_wip_limit(project: &Path, n: i64) {
    tracing::info!(project = %project.display(), n, "worker limit set");
    store::with("wip limit", |db| db.set_setting(&format!("wip:{}", project_key(project)), &n.to_string()));
}

/// A per-project orchestrator choice: `orch_agent`, `orch_model`, `worker_agent` or `worker_model`.
pub fn project_pick(project: &Path, what: &str) -> Option<String> {
    store::with("project pick", |db| db.setting(&format!("{what}:{}", project_key(project)))).flatten().filter(|v| !v.is_empty())
}

/// Sets (or, with None, clears back to the default) a per-project orchestrator choice.
pub fn set_project_pick(project: &Path, what: &str, value: Option<&str>) {
    tracing::info!(project = %project.display(), what, ?value, "orchestrator choice set");
    store::with("project pick", |db| db.set_setting(&format!("{what}:{}", project_key(project)), value.unwrap_or("")));
}

/// A global default role choice: `orch_agent`, `orch_model`, `worker_agent` or `worker_model`.
pub fn global_pick(what: &str) -> Option<String> {
    store::with("global pick", |db| db.setting(&format!("role:{what}"))).flatten().filter(|v| !v.is_empty())
}

/// Sets (or, with None, clears) a global default role choice.
pub fn set_global_pick(what: &str, value: Option<&str>) {
    tracing::info!(what, ?value, "global role choice set");
    store::with("global pick", |db| db.set_setting(&format!("role:{what}"), value.unwrap_or("")));
}

/// Effective choice for `project`: per-project override if set, else global role default.
pub fn effective_pick(project: &Path, what: &str) -> Option<String> {
    project_pick(project, what).or_else(|| global_pick(what))
}

pub const LEASE: Duration = Duration::from_secs(30 * 60);

/// An idle agent (no turn running) is stopped after this; its session resumes it later.
pub const AGENT_TTL: Duration = Duration::from_secs(30 * 60);

pub fn project_key(p: &Path) -> String {
    p.display().to_string()
}

fn short(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if t.len() < s.len() { format!("{t}…") } else { t }
}

impl Moe {
    /// The project's coordinator session, if the orchestrator is on.
    pub fn coordinator(&self, project: &Path) -> Option<u64> {
        self.sessions.iter().find(|s| s.role == "coordinator" && s.cwd == project && !s.archived).map(|s| s.id)
    }

    /// The project a session works for: its card's, or its folder.
    pub(crate) fn project_of(&self, sid: u64) -> Option<PathBuf> {
        let s = self.sessions.iter().find(|s| s.id == sid)?;
        match s.card_id.and_then(|c| store::with("card", |db| db.card(c))) {
            Some(c) => Some(PathBuf::from(c.project)),
            None => Some(s.cwd.clone()),
        }
    }

    pub fn board_cards(project: &Path) -> Vec<Card> {
        store::with("cards", |db| db.cards(Some(&project_key(project)))).unwrap_or_default()
    }
}

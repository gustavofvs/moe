//! Agent migration across models and engines (ADR 0017, card #76):
//! pure handoff generation from a transcript and pure batch session selection.

use std::collections::BTreeSet;

use crate::{Item, StepStatus, Transcript};

/// Extra card context for migrating a worker or reviewer session.
#[derive(Clone, Debug, Default)]
pub struct CardContext {
    pub id: i64,
    pub title: String,
    pub spec: String,
    pub note: Option<String>,
    pub branch: Option<String>,
}

/// Minimal session metadata used by [`select_batch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCandidate {
    pub id: u64,
    pub project: String,
    pub role: String,
    pub agent: String,
    pub model: Option<String>,
    pub archived: bool,
    pub running: bool,
}

/// Which sessions a batch migration targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchScope {
    Single(u64),
    OrchestratorOnly { project: String },
    ActiveWorkers { project: String },
    ProjectSessions { project: String },
    EngineSessions { from_agent: String },
}

/// Selects session ids matching `scope`, excluding archived sessions and sessions already on
/// `(target_agent, target_model)` (when `target_model` is specified, or same agent when `None`).
pub fn select_batch(
    sessions: &[SessionCandidate],
    scope: &BatchScope,
    target_agent: &str,
    target_model: Option<&str>,
) -> Vec<u64> {
    sessions
        .iter()
        .filter(|s| !s.archived)
        .filter(|s| {
            let same_engine = s.agent == target_agent;
            let same_model = target_model.is_none_or(|m| s.model.as_deref() == Some(m));
            !(same_engine && same_model)
        })
        .filter(|s| match scope {
            BatchScope::Single(id) => s.id == *id,
            BatchScope::OrchestratorOnly { project } => s.role == "coordinator" && s.project == *project,
            BatchScope::ActiveWorkers { project } => s.role == "worker" && s.project == *project && s.running,
            BatchScope::ProjectSessions { project } => s.project == *project && s.role != "side",
            BatchScope::EngineSessions { from_agent } => s.agent == *from_agent && s.role != "side",
        })
        .map(|s| s.id)
        .collect()
}

/// Whether an error string looks like a provider quota / rate-limit error.
pub fn is_rate_limit_error(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    e.contains("rate limit")
        || e.contains("rate_limit")
        || e.contains("429")
        || e.contains("quota")
        || e.contains("hit your limit")
        || e.contains("usage limit")
        || e.contains("overloaded")
}

/// Max recent user/agent turns included in the compacted handoff.
const RECENT_MESSAGES: usize = 8;

/// Builds a compact, structured handoff prompt for the new engine after migrating a session.
///
/// Only considers items after the latest compaction/migration boundary (and at most the most
/// recent turns) so ancient finished tasks from hours ago are never resurrected as the current goal.
/// When `was_active` is false (the session was idle when migrated), the new agent is instructed to
/// absorb the compacted context and wait instead of running tools unprompted.
pub fn build_handoff(
    transcript: &Transcript,
    from_label: &str,
    to_label: &str,
    git_summary: Option<&str>,
    card: Option<&CardContext>,
    was_active: bool,
) -> String {
    let mut out = String::new();
    if was_active {
        out.push_str(&format!(
            "[moe] Session migrated from {from_label} to {to_label}. Continue seamlessly from the compacted state below without redoing completed work.\n"
        ));
    } else {
        out.push_str(&format!(
            "[moe] Session migrated from {from_label} to {to_label} while idle. Absorb this compacted context and reply briefly confirming you are ready — do NOT run tools or restart old tasks until the user asks.\n"
        ));
    }

    if let Some(c) = card {
        out.push_str(&format!("\n## Card #{}: {}\n", c.id, c.title));
        if let Some(br) = &c.branch {
            out.push_str(&format!("Branch: `{br}`\n"));
        }
        if !c.spec.trim().is_empty() {
            out.push_str(&format!("Spec: {}\n", clip(c.spec.trim(), 1200)));
        }
        if let Some(note) = c.note.as_deref().filter(|n| !n.trim().is_empty()) {
            out.push_str(&format!("Note: {}\n", clip(note.trim(), 400)));
        }
    }

    // Start after the latest completed compaction or previous migration so stale history stays dropped.
    let start_idx = transcript
        .items
        .iter()
        .rposition(|it| matches!(it, Item::Compact { done: true, .. } | Item::Migrated { .. }))
        .map_or(0, |i| i + 1);
    let recent_items = &transcript.items[start_idx..];

    // Latest plan state (within the active window).
    if let Some(steps) = recent_items.iter().rev().find_map(|it| match it {
        Item::Plan(steps) if !steps.is_empty() => Some(steps),
        _ => None,
    }) {
        out.push_str("\n## Plan\n");
        for step in steps {
            let mark = match step.status {
                StepStatus::Done => "[x]",
                StepStatus::Running => "[~]",
                StepStatus::Pending => "[ ]",
            };
            out.push_str(&format!("- {mark} {}\n", step.content));
        }
    }

    // Compacted recent conversation window (chronological, capped to RECENT_MESSAGES).
    let mut dialogue: Vec<(&'static str, &str)> = Vec::new();
    for it in recent_items {
        match it {
            Item::User { text, system: None, .. } if !text.trim().is_empty() => dialogue.push(("User", text.trim())),
            Item::User { text, system: Some(kind), .. } if kind == "worker" && !text.trim().is_empty() => dialogue.push(("Brief", text.trim())),
            Item::Agent { text, .. } if !text.trim().is_empty() => dialogue.push(("Assistant", text.trim())),
            _ => {}
        }
    }
    if !dialogue.is_empty() {
        out.push_str("\n## Compacted Recent Context\n");
        let tail_start = dialogue.len().saturating_sub(RECENT_MESSAGES);
        for (who, text) in &dialogue[tail_start..] {
            out.push_str(&format!("- **{who}**: {}\n", clip(text, 700)));
        }
    }

    // Files touched in the recent window only (since the last few turns).
    let file_scan_start = recent_items.len().saturating_sub(60);
    let mut files: BTreeSet<String> = BTreeSet::new();
    for it in &recent_items[file_scan_start..] {
        if let Item::Tool(t) = it {
            for df in &t.diffs {
                if !df.path.trim().is_empty() {
                    files.insert(df.path.trim().to_string());
                }
            }
            if let Some(inp) = &t.input {
                for key in ["file_path", "path", "notebook_path"] {
                    if let Some(p) = inp[key].as_str().filter(|p| !p.trim().is_empty()) {
                        files.insert(p.trim().to_string());
                    }
                }
            }
        }
    }
    if !files.is_empty() {
        out.push_str("\n## Recently Touched Files\n");
        for f in files.iter().take(20) {
            out.push_str(&format!("- `{f}`\n"));
        }
        if files.len() > 20 {
            out.push_str(&format!("- … and {} more\n", files.len() - 20));
        }
    }

    // Current git state.
    if let Some(git) = git_summary.map(str::trim).filter(|g| !g.is_empty()) {
        out.push_str(&format!("\n## Git State\n```\n{}\n```\n", clip(git, 800)));
    }

    out
}

fn clip(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_none() { head } else { format!("{head}…") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Diff, Step, Tool, ToolStatus};

    #[test]
    fn handoff_uses_only_recent_post_compaction_context_and_respects_idle_flag() {
        let mut t = Transcript::default();
        // Ancient task before compaction must NOT leak into the migrated handoff.
        t.items.push(Item::User { text: "Build the old GitLab plugin".into(), images: vec![], at: 1, system: None });
        t.items.push(Item::Agent { text: "Old GitLab plugin finished.".into(), images: vec![] });
        t.items.push(Item::Compact { done: true, from: 120_000, to: Some(15_000), idle: false });

        // Recent active work after compaction.
        t.items.push(Item::User { text: "Add dark mode toggle".into(), images: vec![], at: 2, system: None });
        t.items.push(Item::Plan(vec![
            Step { content: "Add theme state".into(), status: StepStatus::Done },
            Step { content: "Wire settings button".into(), status: StepStatus::Running },
            Step { content: "Add tests".into(), status: StepStatus::Pending },
        ]));
        t.items.push(Item::Tool(Tool {
            id: "1".into(),
            title: "Edit src/theme.rs".into(),
            kind: "edit".into(),
            status: ToolStatus::Done,
            command: None,
            output: String::new(),
            diffs: vec![Diff { path: "src/theme.rs".into(), old: Some(String::new()), new: String::new() }],
            images: vec![],
            server: None,
            name: Some("Edit".into()),
            input: Some(serde_json::json!({"file_path": "src/settings.rs"})),
            activity: None,
            subagent_steps: vec![],
        }));
        t.items.push(Item::Agent { text: "Added theme enum and persistence.".into(), images: vec![] });
        t.items.push(Item::User { text: "Now finish the settings button please".into(), images: vec![], at: 3, system: None });

        let card = CardContext {
            id: 76,
            title: "Dark mode".into(),
            spec: "Support light and dark themes".into(),
            note: Some("halfway done".into()),
            branch: Some("moe/card-76".into()),
        };
        let active = build_handoff(&t, "Claude Code · Opus", "Codex · GPT-6.2-Sol", Some("M src/theme.rs"), Some(&card), true);
        assert!(!active.contains("GitLab plugin"), "pre-compaction history must not leak");
        assert!(active.contains("Continue seamlessly"));
        assert!(active.contains("Card #76: Dark mode"));
        assert!(active.contains("[x] Add theme state"));
        assert!(active.contains("[~] Wire settings button"));
        assert!(active.contains("`src/theme.rs`"));
        assert!(active.contains("`src/settings.rs`"));
        assert!(active.contains("Now finish the settings button please"));

        let idle = build_handoff(&t, "Claude Code · Opus", "Codex · GPT-6.2-Sol", None, None, false);
        assert!(idle.contains("do NOT run tools or restart old tasks"));
    }

    #[test]
    fn batch_selection_filters_scope_archived_and_already_on_target() {
        let s = |id, proj: &str, role: &str, agent: &str, model: Option<&str>, archived, running| SessionCandidate {
            id,
            project: proj.into(),
            role: role.into(),
            agent: agent.into(),
            model: model.map(str::to_string),
            archived,
            running,
        };
        let all = vec![
            s(1, "/p", "coordinator", "claude", Some("opus"), false, false),
            s(2, "/p", "worker", "claude", Some("opus"), false, true),
            s(3, "/p", "worker", "claude", Some("opus"), false, false),
            s(4, "/p", "worker", "codex", Some("gpt-6.2-sol"), false, true),
            s(5, "/p", "worker", "claude", Some("opus"), true, false),
            s(6, "/q", "worker", "claude", Some("opus"), false, true),
            s(7, "/p", "side", "claude", Some("opus"), false, false),
        ];

        assert_eq!(select_batch(&all, &BatchScope::Single(2), "codex", None), vec![2]);
        assert_eq!(select_batch(&all, &BatchScope::OrchestratorOnly { project: "/p".into() }, "codex", None), vec![1]);
        assert_eq!(select_batch(&all, &BatchScope::ActiveWorkers { project: "/p".into() }, "codex", Some("gpt-6.2-sol")), vec![2]);
        assert_eq!(select_batch(&all, &BatchScope::ProjectSessions { project: "/p".into() }, "codex", Some("gpt-6.2-sol")), vec![1, 2, 3]);
        assert_eq!(select_batch(&all, &BatchScope::EngineSessions { from_agent: "claude".into() }, "codex", None), vec![1, 2, 3, 6]);
        assert_eq!(select_batch(&all, &BatchScope::ProjectSessions { project: "/p".into() }, "claude", Some("sonnet")), vec![1, 2, 3, 4]);
    }
}

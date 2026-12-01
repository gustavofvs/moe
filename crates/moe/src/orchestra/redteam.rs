//! Cross-Model Devil's Advocate ("Red-Team") reviewer selection and prompt builder.
//!
//! When a worker finishes a card and passes gates, Moe spawns a *different* AI engine (when
//! installed) whose sole goal is to try breaking the implementation with edge-case, security,
//! or regression tests before allowing it into `ready`.

use moe_acp::AgentKind;
use moe_db::Card;

pub const BATTLE_TESTED_TAG: &str = "[battle-tested]";

/// Picks an installed AI engine different from `worker_agent` so review does not share the same
/// model family's blind spots. Returns `None` if no alternative engine is installed.
pub fn pick_redteam_agent(worker_agent: AgentKind, installed: &[AgentKind]) -> Option<AgentKind> {
    let preference: [AgentKind; 2] = match worker_agent {
        AgentKind::Claude => [AgentKind::Codex, AgentKind::Agy],
        AgentKind::Codex => [AgentKind::Claude, AgentKind::Agy],
        AgentKind::Agy => [AgentKind::Claude, AgentKind::Codex],
    };
    preference.into_iter().find(|cand| installed.contains(cand))
}

/// Probes locally installed agent CLIs via `PATH`.
pub fn detect_installed_agents() -> Vec<AgentKind> {
    AgentKind::ALL
        .into_iter()
        .filter(|a| {
            let bin = match a {
                AgentKind::Claude => "claude",
                AgentKind::Codex => "codex",
                AgentKind::Agy => "agy",
            };
            moe_acp::which(bin).is_some()
        })
        .collect()
}

/// Checks whether a card's note indicates it passed cross-model adversarial review.
pub fn is_battle_tested(note: Option<&str>) -> bool {
    note.is_some_and(|n| n.contains(BATTLE_TESTED_TAG))
}

/// Builds the adversarial prompt for the cross-model Red-Team reviewer.
pub fn redteam_prompt(card: &Card, base: &str, epoch: i64, worker_agent: AgentKind) -> String {
    format!(
        "You are a Cross-Model Red-Team Reviewer (Devil's Advocate) for Moe card #{id} \"{title}\".\n\
The implementation was built by {builder} and already passed initial gates. Your job is to TRY TO BREAK IT.\n\
\n\
The card spec:\n\
{spec}\n\
\n\
How to Red-Team:\n\
1. Inspect `git diff {base}...HEAD` and the touched files thoroughly.\n\
2. Hunt specifically for:\n\
   - Edge cases, boundary inputs, off-by-one errors, panics, or unvalidated nulls/empty values\n\
   - Concurrency / race conditions / stale locks or resource leaks\n\
   - Security flaws (injection, traversal, privilege escalation, auth bypass)\n\
   - Broken callers, missing error propagation, or silent regressions\n\
3. If you suspect a real flaw, write a focused reproduction test and run it to PROVE the bug:\n\
   - If the test FAILS (you broke it): call `board_move` with card={id}, lane=\"building\", epoch={epoch}, and a concise note describing the exact failure and failing test so the worker fixes it.\n\
   - If your probe passes or no flaw exists: remove any temporary test/scratch files if they add no lasting value (or keep valuable regression tests if clean and passing) and call `board_move` with card={id}, lane=\"ready\", epoch={epoch}, and a note including `{tag}` summarizing what you tested.\n\
\n\
Strict rule: Never guess. Only reject with concrete, verified flaws. Stay clean and deterministic.",
        id = card.id,
        title = card.title,
        builder = worker_agent.name(),
        spec = if card.spec.trim().is_empty() { "(no extra spec)" } else { card.spec.trim() },
        tag = BATTLE_TESTED_TAG,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_redteam_prefers_distinct_installed_engine() {
        let all = [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy];
        assert_eq!(pick_redteam_agent(AgentKind::Claude, &all), Some(AgentKind::Codex));
        assert_eq!(pick_redteam_agent(AgentKind::Codex, &all), Some(AgentKind::Claude));
        assert_eq!(pick_redteam_agent(AgentKind::Agy, &all), Some(AgentKind::Claude));

        // Falls back to the third engine if the primary alternative isn't installed.
        assert_eq!(
            pick_redteam_agent(AgentKind::Claude, &[AgentKind::Claude, AgentKind::Agy]),
            Some(AgentKind::Agy)
        );

        // Returns None when only the worker's own engine is installed.
        assert_eq!(pick_redteam_agent(AgentKind::Claude, &[AgentKind::Claude]), None);
        assert_eq!(pick_redteam_agent(AgentKind::Codex, &[]), None);
    }

    #[test]
    fn prompt_and_battle_tested_tag_format_cleanly() {
        let card = Card {
            id: 42,
            project: "/repo".into(),
            title: "Verify JWT rotation".into(),
            spec: "Reject expired signing keys".into(),
            lane: "validating".into(),
            lease_epoch: 7,
            ..Default::default()
        };
        let prompt = redteam_prompt(&card, "main", 7, AgentKind::Claude);
        assert!(prompt.contains("#42"));
        assert!(prompt.contains("Claude Code"));
        assert!(prompt.contains("git diff main...HEAD"));
        assert!(prompt.contains("epoch=7"));
        assert!(prompt.contains(BATTLE_TESTED_TAG));

        assert!(is_battle_tested(Some("All edge cases verified [battle-tested]")));
        assert!(!is_battle_tested(Some("LGTM")));
        assert!(!is_battle_tested(None));
    }
}

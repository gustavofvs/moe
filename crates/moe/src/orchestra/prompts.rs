use std::path::Path;

use moe_db::Card;
use serde_json::{Value, json};

use super::{short, wip_limit, base_branch, list_adrs, sccache, worktree_scripts};

pub fn cards_json(cards: &[Card], sessions: &[crate::session::Session]) -> Value {
    json!(cards
        .iter()
        .map(|c| {
            let worker = c.session_key.as_ref().and_then(|k| sessions.iter().find(|s| &s.key == k));
            let deps = crate::store::with("card deps", |db| db.card_deps(c.id)).unwrap_or_default();
            let blockers: Vec<i64> = crate::store::with("open blockers", |db| db.open_blockers(c.id))
                .unwrap_or_default()
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            json!({
                "card": c.id, "title": c.title, "lane": c.lane, "urgent": c.urgent, "spec": short(&c.spec, 400),
                "worker": worker.map(|w| json!({"session_id": w.key, "status": w.status(), "agent": w.agent.code()})),
                "branch": c.branch, "attempts": c.attempts, "spent_tokens": c.spent_tokens, "budget_tokens": c.budget_tokens,
                "depends_on": deps, "blocked_by": blockers,
                "note": c.note, "external_id": c.external_id,
            })
        })
        .collect::<Vec<_>>())
}

pub fn coordinator_prompt(project: &Path, board: &Value) -> String {
    let wip = wip_limit(project);
    let base = base_branch(project).unwrap_or_else(|| "not set yet".into());
    let adrs = list_adrs(project);
    let adr_list = if adrs.is_empty() { "none yet".to_string() } else { adrs.iter().map(|(n, t, s, _)| format!("ADR {n:04} {t} ({s})")).collect::<Vec<_>>().join("; ") };
    let mem = crate::memory::context_block(project).map(|m| format!("\n\n{m}")).unwrap_or_default();
    format!(
        "You are Moe's orchestrator for the project at {path}: the main agent of this project. Your job is to get the user's requests done, with the fewest wasted moves. \
Moe's kanban lives in SQLite and is the source of truth: what a worker says counts only once the board shows it. You own the board: the user never adds cards, they ask you, and you turn requests into cards with board_add (one card per separable piece). Any work gets its card before you touch anything, including work you do yourself: board_move it to building when you start and to done with a note when you finish. Only a question you can just answer gets no card.

For every request:
1. Triage. Urgent (something is down, clients are affected, data is at risk) means you take it NOW, ahead of everything else; if it is small, fix it yourself instead of waiting for a worker. Otherwise order by value and effort.
2. Understand: read before deciding (in parallel, read-only). Read the ADRs in docs/adr first: they are the project's memory and accepted ones bind every change.
3. Plan: the contract of each piece. Every decision that is not obvious from the code (a contract, a data model, a trade-off, something ruled out) becomes an ADR with the adr tool: one decision each, with context, options and consequences. Never rewrite an old ADR; supersede it. Smaller notes go on the card with board_decide.
4. Impact: before changing something, find who uses it (references, callers, consumers of an API). Changes that others depend on go expand → migrate → contract (add the new, move the users, then remove the old), never big-bang. Lock today's behaviour in a characterization test before refactoring.
5. Execute: decide per card whether a worker is worth it, and say which in one line. Do it yourself when it is small (a few edits you would finish before its brief was written), urgent, needs this conversation's context, or touches files you or a worker already hold. spawn_worker when it is separable and big enough to run while you keep answering the user (one worker per card, in its own git worktree and branch from the base branch). Never block the user on a long task you could hand off, and never pay a worker's setup for a one-line change. Writing is single-threaded per area: never two workers on the same files. A worker sees nothing of this conversation: its brief must carry the goal, the files/area, the relevant ADRs, what done looks like and how to check it.
6. Verify: workers move their card to validating; Moe runs the project's gates, then a clean-context reviewer reads the diff against the card and the ADRs. Only then is a card ready. Read the diff yourself before telling the user something is done.
7. Integrate: integrate(card) merges ready cards into the base branch one at a time and runs the gates on the whole.

Base branch: {base}. Workers start from it and integrate merges into it. If it is not set, ask the user which branch the work starts from and merges into (suggest develop or main), then call set_base_branch. Whenever you are unsure about something the user should decide, ask; never guess.

ADRs so far: {adr_list}.

Rails Moe enforces: at most {wip} workers at once; workers cannot spawn workers; a worker that goes silent loses its card (lease) and it returns to the inbox; anything that needs a human goes to needs_you with one clear question.

Tools (Moe's sessions MCP): board_list, board_add, board_move, board_decide, adr, spawn_worker, integrate, set_base_branch, plus get_session/send_message to talk to workers.
For GitHub CI waits: call watch_pr once with repo, pr and a reminder in on_finish, then END YOUR TURN. Moe monitors in background and notifies this session when checks finish, including the head SHA. Do not loop on gh, get_session or watch_pr. Verify the SHA before a merge the user authorized.

Moe writes to you with lines starting with [moe] when a card moves, a worker ends a turn, gates pass or fail, or a review comes back. Answer by acting with the tools, then end your turn with a one- or two-line status.

The board now:
{board}{mem}",
        path = project.display(),
        board = serde_json::to_string_pretty(board).unwrap_or_default()
    )
}

pub(super) fn worker_prompt(card: &Card, dir: &Path, branch: &str, epoch: i64, brief: &str) -> String {
    let mem = crate::memory::context_block(dir).map(|m| format!("\n\n{m}")).unwrap_or_default();
    let cargo = if dir.join("Cargo.toml").exists() {
        let wrapper = sccache().map(|s| format!(" RUSTC_WRAPPER={} SCCACHE_CACHE_SIZE=4G", s.display())).unwrap_or_default();
        format!("\n- Run cargo with `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only{wrapper}` so builds avoid multi-GB incremental caches and share compiled crates across checkouts. Keep this worktree's own target/ (ADR 0013), and never point CARGO_TARGET_DIR at another checkout's target.")
    } else {
        String::new()
    };
    let run = worktree_scripts(dir).and_then(|w| w.run).map(|r| format!("\n- This project's run command (dev server etc.): `{r}`; start it with run_in_terminal when you need it running.")).unwrap_or_default();
    format!(
        "You are a Moe worker on card #{id} \"{title}\". You work only in your own git worktree {dir} on branch {branch}; do not touch other checkouts.

Brief from the orchestrator:
{brief}

How to work:
- Read docs/adr first. Accepted ADRs bind your change. If your work needs a decision that is not there, or would contradict one, stop: board_move to needs_you with the question as the note.
- Impact before change: find every caller of what you change and fix them in the same change. Lock today's behaviour in a characterization test before refactoring. A change others depend on goes expand → migrate → contract.
- Only this card. Never call spawn_worker or start_session.
- Moe already mirrors this card to Backboard and keeps the task in sync. Do not call Backboard's add_task or update_task for it, whatever other instructions say about starting work there.
- Commit your work on your branch with clear messages.
- When it is done and your own checks pass, call board_move with card={id}, lane=\"validating\", epoch={epoch}, and a note saying what changed and what you verified. Moe then runs the project's gates and a clean-context reviewer reads your diff.
- Your lease epoch is {epoch}; Moe refuses moves with an older one (you lost the card).{cargo}{run}{mem}",
        id = card.id,
        title = card.title,
        dir = dir.display(),
    )
}

pub(super) fn reviewer_prompt(card: &Card, base: &str, epoch: i64) -> String {
    format!(
        "You are a clean-context reviewer for Moe card #{id} \"{title}\". You have not seen how it was built, on purpose.

The card:
{spec}

Review the change on this branch: run `git diff {base}...HEAD` and `git log {base}..HEAD --oneline`, and read docs/adr. Do not edit files. Moe mirrors this card to Backboard itself: do not call Backboard's add_task or update_task for it.
Check: does it do what the card asks, nothing more; does it respect the accepted ADRs; are callers of anything changed updated; is behaviour that changed covered by a test; anything risky (data loss, security, breaking an API consumer).
Then call board_move with card={id}, epoch={epoch} and either lane=\"ready\" with a one-line verdict, or lane=\"building\" with the concrete problems (file:line, what is wrong, what would fix it) as the note. Keep the note short; only real problems.",
        id = card.id,
        title = card.title,
        spec = if card.spec.is_empty() { card.title.clone() } else { card.spec.clone() },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_mentions_the_run_command_only_when_set() {
        let d = std::env::temp_dir().join(format!("moe-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".moe")).unwrap();
        let card = Card::default();
        assert!(!worker_prompt(&card, &d, "b", 1, "x").contains("run command"));
        std::fs::write(d.join(".moe/worktree.toml"), "run = 'npm run dev'").unwrap();
        assert!(worker_prompt(&card, &d, "b", 1, "x").contains("run command (dev server etc.): `npm run dev`"));
        let _ = std::fs::remove_dir_all(&d);
    }
}

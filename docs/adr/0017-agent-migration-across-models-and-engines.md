# Agent migration across models and engines

Status: accepted
Date: 2026-11-30
Card: #76

## Context

When a model or provider hits its usage quota (for example, Claude's 5-hour session cap), active conversations, orchestrators, and workers stall. Restarting from scratch loses the visible history, the card lease, the worktree association, the plan, and queued messages. Users need a safe, reversible way to move a single session, just the orchestrator, or a whole batch of sessions to another model or engine (such as switching Opus → Sonnet, or Claude → Codex / Antigravity) without losing work.

## Decision

### 1. In-place migration preserves session identity
A migrated session keeps its `Session` identity (`id`, `key`, `cwd`, `branch_name`, `worktree`, `card_id`, `role`, `parent`, `queued`, and `t.items`). Because `session_key` never changes, a worker's card lease stays intact and no second agent is ever spawned in the same worktree.

### 2. Same engine vs. cross-engine
- **Same engine, different model**: when the target engine equals `s.agent` and the engine supports switching models in-session (Claude Code and Codex both accept a new model on the next turn), Moe updates `s.model` directly and appends `Item::Migrated { from, to }` to the transcript without stopping the process or generating a handoff.
- **Cross-engine (or engine without live model switch)**:
  1. Stop the old agent safely first: cancel any active turn, stop the holder/process (`stop_agent`), and clear `client`, `acp_id`, and `t.resume` (a Claude session ID cannot resume in Codex or Antigravity).
  2. Append a visible divider `Item::Migrated { from, to }` to `s.t.items` so the conversation clearly shows where the engine changed.
  3. Switch `s.agent`, `s.models`, `s.model`, and clear `s.effort`.
  4. Build a structured handoff (`moe_core::migrate::build_handoff`) purely from the transcript, optional card brief/spec (for workers/reviewers), and current git branch/status (`git status --short`), covering: goal, plan status, recent decisions/summaries, files touched, git state, card spec, and the last user request.
  5. Deliver the handoff to the new engine (`send_system(..., "migrate")`) so it immediately picks up the context.

### 3. Reversible
Migrating back to the original model or engine once quota recovers uses the exact same flow in reverse (in-place switch on the same engine, or a fresh handoff across engines). No separate undo state is needed.

### 4. Scopes & triggers
- **Scopes** (`moe_core::migrate::BatchScope`): a single session, the project's orchestrator only (which also updates the project's `orch_agent`/`orch_model`), active workers of a project, or all non-archived sessions of a project/engine.
- **Manual triggers**: "Migrate to…" submenu in the session context menu and the orchestrator context menu (single, orchestrator only, active workers, or all project sessions).
- **Automatic suggestion**: when `limits.rs` observes a saturated quota (5h utilization ≥ 99%) or an adapter returns a rate-limit error in `turn_done`, Moe raises an app toast (`Moe::notify`) offering a one-click batch migration of affected sessions to an available alternate engine (e.g., Codex).

## Consequences

Quota limits become a one-click or automatic-toast recovery instead of a hard stop. Transcript history stays continuous with clear migration dividers, worktrees never suffer concurrent writers, and the pure handoff builder and batch selector are unit-tested without spawning external CLIs.

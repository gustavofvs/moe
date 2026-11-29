# Moe as a work engine: plan, contracts, decision log

Follows the harness whiteboard (https://claude.ai/artifact/S8KAuhSK9qK4pUhTRmTXwm):
**parallel to read, serial to write, impact before change.**

## Pipeline Moe's orchestrator runs per project

1. **Triage** each demand (kanban card): urgent (something is down, clients affected) →
   the coordinator takes it at once, ahead of everything; otherwise it waits its turn.
2. **Understand**: parallel read-only explorers.
3. **Plan**: contracts + a decision log (`card_events` kind `decision`).
4. **Impact**: who uses what will change (usage registry, later in SQLite).
5. **Execute**: the coordinator decides to do a small card itself or to spawn a worker.
   Workers write in isolated git worktrees on their own branch.
6. **Verify**: project gates (build/tests) + a clean-context reviewer.
7. **Integrate**: serial merge of worker branches, gates again on the whole.

Guardrails for every worker: WIP limit 3–5 writers; spawn depth 1 (a worker never
spawns); token/turn/time budget per card; lease + heartbeat + fencing (a lost worker's
card goes back to the inbox and its old epoch can no longer write); workers return a
pointer (artifact/row in the DB + short summary); **the DB is the truth**, not what an
agent says.

## Contracts

- `moe-db` (crates/moe-db): `Db` over `~/Library/Application Support/Moe/moe.db` (WAL,
  shared by app, plugin host and MCP). Tables: `sessions`, `settings`, `cards`,
  `card_events`. Lanes: inbox, building, validating, needs_you, ready, done.
- Restart without killing agents: each agent runs under `moe hold`, a detached holder
  that owns the agent process, journals its output with sequence numbers and replays
  from a given sequence to whichever Moe attaches. Sessions store `acp_id` and
  `last_seq` so a restarted Moe reattaches.
- Plugins see the kanban through a WIT `board` interface (list/upsert/move) and get a
  `card-moved` event; Backboard syncs through it.
- Project icons: Orca's discovery order (conventional files → icon href in index.html
  and root routes → GitHub owner avatar), cached.

## Decision log

The decisions now live as ADRs in [docs/adr](adr/) (one file per decision). The list below is the original log.

- 2026-11-29: SQLite (rusqlite, bundled) replaces the JSON files; JSON sessions are
  imported once on first launch and left on disk.
- 2026-11-29: per-session holder processes instead of one daemon: no single point of
  failure, the app stays the only UI, and an old holder keeps running its own binary
  when Moe updates itself.
- 2026-11-29: kanban lanes follow Orchestrator.inc's board (building, validating,
  needs review → needs_you, ready, done) plus an inbox for untriaged demands.

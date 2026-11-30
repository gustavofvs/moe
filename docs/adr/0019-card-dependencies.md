# Card dependencies on the project board

Status: accepted
Date: 2026-11-30
Card: #45

Extends [ADR 0002](0002-project-board-and-orchestrator.md).

## Context

Complex work often splits into ordered cards (e.g. `#38` depends on `#34`). Without first-class dependency tracking in SQLite, the orchestrator has to remember ordering in prose, workers can be spawned on cards whose prerequisites are not yet merged, and integrating out of order causes unnecessary merge conflicts.

## Decision

### 1. Data model (`moe-db`)
A join table stores directed edges `card_id` depends on `depends_on`:

```sql
CREATE TABLE IF NOT EXISTS card_deps(
  card_id INTEGER NOT NULL,
  depends_on INTEGER NOT NULL,
  PRIMARY KEY (card_id, depends_on)
);
CREATE INDEX IF NOT EXISTS card_deps_dep ON card_deps(depends_on);
```

`Db::set_card_deps(card_id, &[dep_ids])` validates that:
- No card depends on itself (`card_id == dep_id`).
- No cycle is introduced (BFS from each candidate `dep_id` along existing `card_deps` must never reach `card_id`).
- Deleting a card removes its edges from `card_deps`.

Helper queries:
- `card_deps(card_id) -> Vec<i64>` — direct dependencies of `card_id`.
- `open_blockers(card_id) -> Vec<(i64, String)>` — dependencies whose lane is not `"done"`.
- `card_dependents(card_id) -> Vec<i64>` — cards that depend on `card_id`.

### 2. Enforcement in the orchestrator & MCP
- `board_add` and `board_move` accept an optional `depends_on: [id, ...]` array.
- `board_list` includes `depends_on` and `blocked_by` on every card object.
- `spawn_worker(card)` refuses to start a worker if `open_blockers(card)` is non-empty.
- `integrate(card)` refuses to merge if `open_blockers(card)` is non-empty, guaranteeing merges follow dependency order.
- Moving a card back to `building` (e.g. after review rejection or gate failure) logs a note on any active dependent cards and notifies the project's coordinator.

### 3. Board UI
Cards with open dependencies render an amber badge (`Waits for #34` / `Espera #34`) on the Kanban board so blocked work is visible at a glance.

## Consequences

Ordering constraints become durable, enforceable facts in SQLite instead of prompt memory. Workers and integrations cannot race ahead of prerequisites, and cycles are rejected at write time.

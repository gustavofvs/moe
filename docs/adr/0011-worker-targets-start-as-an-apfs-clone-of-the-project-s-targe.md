# Worker targets start as an APFS clone of the project's target

Status: superseded by [ADR 0013](0013-projects-declare-worktree-setup-run-archive-scripts-in-moe-w.md)
Date: 2026-11-29 (superseded 2026-11-30)

The APFS clone and `.fingerprint` cleanup described here are no longer hardcoded in Moe; projects declare them as a `setup` script in `.moe/worktree.toml` (this repo uses `scripts/worktree-setup.sh`).

## Context

Each worker worktree compiled its own target from scratch (ADR 0008), and with three workers building gpui at once the disk filled up (ENOSPC): workers stopped, and so did Claude Code's own temp files. A plain shared CARGO_TARGET_DIR is ruled out by ADR 0008: the project's path crates get the same artifact hash in every checkout, so one worker would pick up another's build.

## Decision

When Moe creates a worker worktree for a cargo project, it clones the project's target/ into it with `cp -cRp` (APFS clonefile: copy-on-write, mtimes kept), off the UI thread, and only then sends the worker its brief. In the clone it deletes the `.fingerprint` entries of the project's path packages (workspace members, plus the members of each path dependency's workspace, from `cargo metadata --no-deps --offline`), so cargo rebuilds those from the worktree's sources and reuses every compiled dependency. If the names can't be read or the clone fails, the worker builds from scratch as before. ADR 0008 still holds: each worktree has its own target.

## Options considered

Shared target with a per-worktree salt (a unique codegen-units for the project's crates in a worktree-local .cargo/config.toml): real sharing, but it hacks profiles and makes builds wait on cargo's lock. Plain shared target: brings back ADR 0008's bug. Separate lean targets (no debuginfo, sccache): correct, but every worker still compiles gpui once. The user proposed the APFS clone; it is correct and almost free in disk.

## Consequences

A new worker starts warm (the 9.6 GB of dependencies are already built) and uses disk only for what it rebuilds. The clone takes about a minute for an 11 GB target (82k files), so the brief arrives late by that much. It only works on APFS and on the same volume, which holds for ~/git and ~/Library/Application Support. Its freshness depends on the project's target: a cold or deleted target/ just means a cold worker. Stale variants in target/debug/deps get copied too (clones are free, but the file count slows the clone), so pruning the project's target now and then keeps spawns fast.

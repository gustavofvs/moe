# Projects declare worktree setup/run/archive scripts in .moe/worktree.toml

Status: accepted
Date: 2026-11-29

Supersedes [ADR 0011](0011-worker-targets-start-as-an-apfs-clone-of-the-project-s-targe.md): Moe no longer hardcodes Cargo's `clone_target`; projects declare their own worktree warm-start in `.moe/worktree.toml` (`setup`).

## Context

ADR 0011 hardcodes one preparation for new worker worktrees: an APFS clone of a cargo project's target/. Other stacks (node_modules, Elixir _build and deps) have the same need, and each project knows best what is worth cloning. Orca solves it with per-project setup/run/archive scripts.

## Decision

A project commits `.moe/worktree.toml` with optional keys `setup`, `run`, `archive` (shell snippets) and `timeout` (seconds, default 600; unknown keys are rejected so typos show up). Moe reads it from the new worktree.

- `setup` runs once, when a worker worktree is created (not when a respawn reuses it, so it can't overwrite the worker's own build state; the default `clone_target` is idempotent and still runs); the worker's brief waits for it, as it did for the clone.
- `archive` runs before the worktree is removed (after integration).
- `run` is a command the worker or user can start (a dev server). Moe does not start it: it adds it to the worker's brief.
- Scripts run via `/bin/sh -c` in their own process group, cwd = the worktree, off the UI thread, with MOE_PROJECT (main checkout), MOE_WORKTREE, MOE_BRANCH and MOE_CARD; stdout/stderr go to tracing. On timeout the whole group is killed.
- A failing or timed-out setup is logged and noted on the card, and the worker starts anyway. A failing archive is logged and the worktree is removed anyway.
- With no `setup` (no file, invalid file, or no key) no extra preparation runs and the worktree starts clean. ADR 0008 still holds.

Example `setup` scripts:

- Rust: `cp -cRp "$MOE_PROJECT/target" .` Caveat from ADR 0011: path crates get the same artifact hash in every checkout, so delete their `.fingerprint/<name>-*` entries from the clone, or the worker may reuse another checkout's build. The default `clone_target` does this; a custom Rust setup must too (or just omit `setup`).
- Node: `cp -cRp "$MOE_PROJECT/node_modules" .` (then `npm ci` if the lockfile differs).
- Elixir: `cp -cRp "$MOE_PROJECT/_build" "$MOE_PROJECT/deps" .`

## Options considered

One executable per script (.moe/setup, .moe/run, .moe/archive): needs no parser, but has no place for a timeout or other settings, and exec bits get lost on some checkouts. A TOML file keeps all three in one place with room for settings, at the cost of the `toml` crate (already in the lockfile). Storing scripts in Moe's settings instead of the repo was rejected: the scripts belong to the project and should be reviewed and versioned with it.

## Consequences

Non-cargo projects get warm worktrees, and Moe's core stays stack-agnostic. Scripts from the repo run unsandboxed with the user's rights on spawn, like any build script of the project, so only projects the user already trusts should have them. This repo ships `.moe/worktree.toml` with `setup = "sh scripts/worktree-setup.sh"`, implementing the APFS `target/` clone and path-package `.fingerprint` cleanup from ADR 0011.

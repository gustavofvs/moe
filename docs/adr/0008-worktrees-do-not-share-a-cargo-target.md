# Worktrees never share a cargo target dir

Status: accepted
Date: 2026-11-29

## Context

A shared CARGO_TARGET_DIR across worktrees of the same workspace made checkouts overwrite each other's artifacts (same-named path crates get the same hash), producing false compile errors.

## Decision

Each worktree keeps its own target; compiled crates are shared through sccache (RUSTC_WRAPPER) when it is installed.

## Consequences

Correct builds; disk use grows per worktree, so worker worktrees are removed after integration.

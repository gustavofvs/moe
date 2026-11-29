# Orchestrator mode: coordinator, workers, board

Status: accepted
Date: 2026-11-29

## Context

Moe's main job is to get work done across a project, not one chat at a time (harness whiteboard; Anthropic's and Cognition's multi-agent write-ups).

## Decision

Each project has a coordinator session that owns the kanban (inbox, building, validating, needs_you, ready, done). It triages (urgent first), plans with ADRs, and either works itself or spawns workers, each in its own git worktree from the base branch. Moe enforces the rails: a WIP limit per project, spawn depth 1, a lease per card renewed while the worker is active with fencing epochs, gates run by Moe, a clean-context reviewer before ready, and serial integration onto the base branch.

## Consequences

Reading is parallel, writing is single-threaded per area. A worker's claim is not trusted until the gates and the reviewer pass.

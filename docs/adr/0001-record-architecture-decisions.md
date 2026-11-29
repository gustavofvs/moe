# Record architecture decisions

Status: accepted
Date: 2026-11-29

## Context

Decisions in Moe were scattered across chats, commit messages and a plan document. Agents working on Moe (and on projects Moe orchestrates) need the project's memory in the repo, in a form they read before changing things.

## Decision

Every decision that is not obvious from the code gets an ADR in docs/adr, one decision per file, numbered, in the MADR layout (context, decision, options, consequences). Old ADRs are never rewritten: a new one supersedes them. Moe's orchestrator does the same in the projects it runs (its `adr` tool).

## Consequences

A short log next to the code instead of a wiki; reading docs/adr is the first step of any planning. Superseded ADRs stay as history.

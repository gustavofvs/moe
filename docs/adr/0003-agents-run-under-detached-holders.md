# Agents run under detached holders

Status: accepted
Date: 2026-11-29

## Context

Moe must restart (updates, crashes, rebuilding itself) without killing the coding agents working in the background.

## Decision

Each agent runs under its own `moe hold`, a detached process (own process group) that owns the agent, journals its output with sequence numbers and replays from a given sequence to whichever Moe attaches over a Unix socket. Sessions store the ACP session id and the last applied sequence. Idle agents stop after a TTL (30 min in Moe, 2 h in the holder when no Moe is attached) and resume on the next message.

## Consequences

Restarts are safe; a turn that ends while Moe is away completes on reattach. Per-session holders instead of one daemon: no single point of failure. Holders must be stopped explicitly (delete, archive, TTL).

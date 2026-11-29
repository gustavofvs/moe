# Moe ships its own ACP adapters

Status: accepted
Date: 2026-11-29

## Context

Claude Code and Codex speak their own protocols; third-party npm ACP adapters add Node and lag behind the CLIs.

## Decision

`moe acp claude` drives `claude -p` with stream-json and the control protocol Claude Desktop uses; `moe acp codex` drives `codex app-server`. Antigravity speaks ACP itself.

## Consequences

No Node dependency; Moe can use desktop-only features (thinking display, plugin UI render, permission modes) as soon as the CLIs have them.

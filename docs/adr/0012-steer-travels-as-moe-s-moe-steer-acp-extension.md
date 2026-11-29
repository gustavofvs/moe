# Steer travels as Moe's _moe/steer ACP extension

Status: accepted
Date: 2026-11-29
Card: #23

## Context

send_message (card #23), and the composer steer that comes next (card #11), must deliver a message into a turn that is already running, the way Claude Desktop does. Reverse engineering (research/claude-desktop-ui.md, item B) showed that Claude Desktop writes a plain stream-json user message with `priority: "next"` to the Claude Code process; there is no control_request for it, and Stop sends an interrupt. ACP itself has no way to add input to a running prompt.

## Decision

Moe adds a client→agent ACP request, `_moe/steer {sessionId, prompt}`, served by Moe's own adapters (ADR 0004). The Claude adapter writes a stream-json user message with `priority: "next"` and its own uuid, and replies once the CLI echoes it; the Codex adapter maps it to `turn/steer`; agents that can't steer (agy, plain ACP) answer with an error, and Moe then queues the message (Session.queued) for when the turn ends. Stop sends the CLI's interrupt with `cancel_queued: true`, so unread steers are dropped instead of starting a turn nobody waits for, and a cancelled turn never waits on a steer.

## Options considered

Queue only (deliver when the turn ends): simpler and works with any agent, but it is not what Claude does, and an orchestrator's correction would arrive too late. A control_request: does not exist in Claude Code. Interrupting and re-prompting: loses the running turn's work.

## Consequences

Workers get orders mid-turn and send_message never fails with "busy". The `_` prefix keeps the method out of ACP's namespace. Risks to watch: the Claude path relies on the CLI echoing a late steer, which is still unverified live; a steer dropped by Stop in the gap after `result` gets no further result; Session.queued lives only in memory, so a queued message is lost if Moe quits before the turn ends. Card #11 reuses this for the composer.

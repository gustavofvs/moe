# Plugins run allowed commands through an exec interface

Status: accepted
Date: 2026-11-29
Card: #2

## Context

The Deploy plugin (card #2) has to drive the `deploy` CLI (ls, status, history, plan, deploy, promote, rollback). Under ADR 0005 a plugin's only way out of the sandbox to a program is an MCP server (mcp.call), so every CLI would need its own MCP wrapper. The user chose a direct capability instead.

## Decision

Add an `exec` interface to wit/moe-plugin.wit: `run(command, args, cwd) -> result<output, string>` (exit code, stdout, stderr), gated by an `exec:<command prefix>` permission in plugin.json, just as `mcp:` already is. The host runs the program directly (no shell; args stay an argv list), with a timeout and capped output, and logs every call with plugin, command and exit code. The sandbox stays the default: a plugin with no `exec:` permission still cannot start processes.

## Options considered

MCP server bundled with the plugin: keeps the WIT unchanged, but every CLI needs its own wrapper process and code outside the sandbox anyway. `deploy mcp` in app.deploy: cleaner for Deploy and Claude Code would get it too, but it is work in another (company) repo and does not help the next CLI. Both were turned down by the user.

## Consequences

Easier: any CLI-backed plugin (Deploy first) is a few host calls. Harder: an `exec:` permission is as strong as that program, so the plugin manager in Settings must show it clearly, and prefixes must be exact paths (e.g. `exec:~/.cargo/bin/deploy`), never a bare name or a shell. Next: the WIT, host and SDK changes land with card #2; the Deploy plugin is the first user. Per the user's choice, agents may deploy, promote and roll back too: they already reach `deploy` through their own shell, so the plugin adds no agent tools, and the deploy rule (only when the user asks) lives in the agents' instructions, not the sandbox.

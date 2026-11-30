# Plugin permissions are approved by enabling, and plugin resources are capped

Status: accepted
Date: 2026-11-30
Card: #54

## Context

ADR 0005 makes plugins untrusted sandboxed WebAssembly; ADR 0010 and 0014 add `exec:`, `mcp:`, `open:` and toasts. The repo is public, and an audit found that the sandbox leaked: any folder dropped in `~/Library/Application Support/Moe/plugins/` ran at once with whatever its plugin.json declared; prefix grants were string prefixes (`read:~/git/x` also granted `~/git/x-secrets`, `open:https://github.com` granted `https://github.com.evil.com`) and followed symlinks; exec time was refunded without a cap, so a loop never hit the 30 s event budget; and memory, MCP waits, drain joins and host-side maps had no limit.

## Decision

Approval. Built-in plugins keep their `enabled_by_default`. A user plugin always starts disabled (`enabled_by_default` in its plugin.json is ignored). Turning it on in Settings is the approval of the permissions its card lists: the app stores that exact list next to the enable override (`plugin_approved` in settings). At load the plugin runs only if it is on and its current permissions equal (as a set) the approved list; if they changed, it stays off until the user enables it again.

Grants. `read:`/`open:` paths compare by path component after resolving symlinks (a missing file is resolved through its parent; if that fails the call is refused). URLs match when the prefix ends at a `/` boundary or at the end of the string.

Limits. Per store: 512 MB of linear memory, tables of at most 100 000 elements, 16 instances/tables/memories. Per event: 30 s of epoch budget plus at most 120 s handed back for `exec.run` and `mcp.call` time (no free tick per call), reset at dispatch. `mcp.call` waits at most 30 s and kills the server; `exec.run` waits 2 s after the program exits for its pipes and keeps what it read. Per plugin: at most 32 bands, 32 panels, 32 views and 32 live toast ids; a new key past the cap returns an error to the plugin. A plugin that traps (epoch interrupt included) has a poisoned store: it is dropped from the running set and its error is shown in Settings until the host restarts. The epoch ticker thread stops when the plugin thread ends.

## Consequences

Safer: dropping a folder in plugins/ grants nothing until the user clicks the toggle with the permissions in view. Harder: a plugin update that adds a permission needs a manual re-enable (Settings shows the plugin off). Toast ids of toasts that expire by themselves stay counted until dismissed.

<p align="center"><img src="assets/moe-mark.png" width="128" alt="Moe"></p>

# Moe

Moe is a desktop app, written in Rust with GPUI, that runs coding agents such as Claude Code and Codex over the Agent Client Protocol (ACP). An orchestrator splits work into cards on a kanban board, workers run each card in its own git worktree, and sandboxed WebAssembly plugins extend the app.

## Requirements

- macOS (Apple Silicon) or Windows (x86_64 MSVC)
- Rust (stable toolchain)
- [bun](https://bun.sh), to build the plugins
- The agent CLIs you want to use (for example `claude` and `codex`), installed and signed in

## Build and run

```sh
./bundle.sh        # macOS: builds dist/Moe.app (debug profile by default)
open dist/Moe.app
```

`PROFILE=release ./bundle.sh` builds an optimized bundle on macOS. `cargo run` starts the app directly on macOS and Windows.

Logs are written to `~/Library/Logs/Moe/moe.log` on macOS and `%LOCALAPPDATA%\Moe\logs\moe.log` on Windows (`MOE_LOG=debug` for more). Settings, projects and the database live in `~/Library/Application Support/Moe/` on macOS and `%LOCALAPPDATA%\Moe\` on Windows.

## Architecture

| Crate | Role |
|---|---|
| `moe` | The app: windows, views, orchestrator. The only crate that depends on GPUI. |
| `moe-acp` | ACP client over stdio; agents run as subprocesses. |
| `moe-adapters` | `moe acp claude\|codex`: Moe's own ACP adapters for those CLIs. |
| `moe-core` | Transcript folding and the orchestrator's decision logic. No UI. |
| `moe-db` | SQLite store, the source of truth for sessions, cards and decisions. |
| `moe-mcp` | `moe mcp`: the MCP server that lets agents see and drive Moe sessions and the board. |
| `moe-plugins` | wasmtime host for WIT plugins, with per-call permissions. |
| `moe-i18n` | Fluent strings (en, pt-BR). |
| `moe-term` | Terminal backend for the side panel. |
| `moe-web` | Embedded WebView. |
| `moe-bench` | `moe bench`: benchmark of agent setups on small coding tasks. |

The interface plugins implement is in [`wit/moe-plugin.wit`](wit/moe-plugin.wit). Design decisions are recorded as ADRs in [`docs/adr`](docs/adr).

## Plugins

Plugins are TypeScript compiled to WebAssembly components and run in a sandbox; every call that leaves it needs a permission in the plugin's `plugin.json`. See [`plugins/README.md`](plugins/README.md) for the SDK, the permission table and the bundled plugins.

## Status

Early, and a personal project: interfaces and on-disk formats change without notice. Issues and pull requests are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[AGPL-3.0-only](LICENSE).

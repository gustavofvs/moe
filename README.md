# Moe

Native macOS desktop (Rust, GPUI + gpui-component) for producing software with coding agents —
Claude Code, Codex and Antigravity — over ACP, with an orchestrator, sandboxed plugins and
Backboard sync. Layout follows Claude Desktop's Code tab (docs/claude-desktop-rendering-re.md)
with Antigravity's best ideas (docs/antigravity-ui-re.md).

```
crates/
├── moe            the app (only crate with GPUI): view, settings window, startup screen
├── moe-acp        ACP client over stdio (agents as subprocesses)
├── moe-adapters   `moe acp claude|codex`: Moe's own ACP adapters (Claude stream-json, codex app-server)
├── moe-core       transcript folding + orchestrator (verify / fix now / next step / loop stop)
├── moe-mcp        sessions MCP (`moe mcp`): start_session, list/get, update_plan, wrap_up…
├── moe-plugins    wasmtime host for WIT plugins (wit/moe-plugin.wit), per-call permissions
└── moe-i18n       Fluent strings (en, pt-BR)
plugins/           TypeScript plugin SDK + CLI (`moe-plugin`), built-ins: backboard, stats-band
docs/              reverse-engineering notes and workflow findings
```

```sh
cargo run                      # dev
cargo test --workspace         # tests
./scripts/build-plugins.sh     # TS plugins → assets/plugins/*.wasm
./bundle.sh                    # dist/Moe.app (PROFILE=debug for a fast debug bundle)
```

Logs: `~/Library/Logs/Moe/moe.log` (`MOE_LOG=debug` for more). Settings, projects and plugin
toggles: `~/Library/Application Support/Moe/settings.json`.

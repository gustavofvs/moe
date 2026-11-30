# Moe plugins

Plugins are sandboxed WebAssembly components written in TypeScript.

```
plugins/
├── sdk/            @moe/plugin-sdk: typed API, `moe-plugin` CLI, project template
├── backboard/      built-in: Backboard sync (MCP, kanban cards <-> tasks, "now" panel)
├── scm/            built-in: the repo's PRs/MRs and CI runs, GitHub (gh) or GitLab (glab) picked from the remote
└── stats-band/     example: a status band with the session's numbers
```

## Write one

```sh
bunx moe-plugin new my-plugin    # scaffolds plugins/my-plugin
cd my-plugin && bun run build     # check types, bundle, componentize → dist/plugin.wasm
bun run install-plugin            # copies it to ~/Library/Application Support/Moe/plugins/my-plugin
```

```ts
import { definePlugin, ui, mcp, exec, fs, app, log } from "@moe/plugin-sdk";

export default definePlugin({
  load() { log.info("hello"); },
  turnEnd({ session, decision }) {
    ui.band("status", { metrics: [{ label: "last", value: decision }] });
  },
});
```

Every call that leaves the sandbox needs a permission in `plugin.json`:

| call | permission |
|---|---|
| `log.*`, `i18n.*`, `app.lang()`, `app.home()` | always |
| `ui.band`, `ui.panel`, `ui.view`, `ui.openView` | `ui` |
| `app.send`, `app.copy` | `send`, `copy` |
| `app.open` | `open:<path prefix>` |
| `fs.readText`, `fs.readJson`, `fs.exists` | `read:<path prefix>` |
| `mcp.register`, `mcp.call` | `mcp:<command prefix>` |
| `exec.run` | `exec:<command prefix>` (an exact path, e.g. `exec:~/.cargo/bin/deploy`; no shell) |
| `board.list`, `board.upsert`, `board.link`, `board.move`, `cardMoved` event | `board` |

## Localization (Fluent `.ftl`)

Put Fluent files in `locales/en.ftl`, `locales/pt-BR.ftl`, etc. inside your plugin folder — `moe-plugin build` bundles them automatically and the host also loads any `<plugin>/locales/*.ftl` files on disk (or call `i18n.addFtl(lang, source)` dynamically). Format messages with `i18n.t("key", { n: 2 })` and react to live language switches in `langChanged(lang)`.

A denied call throws `MoeError` with the permission it needs. The contract underneath is
`wit/moe-plugin.wit`.

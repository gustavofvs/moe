# Moe plugins

Plugins are sandboxed WebAssembly components written in TypeScript.

```
plugins/
├── sdk/            @moe/plugin-sdk: typed API, `moe-plugin` CLI, project template
├── backboard/      built-in: Backboard sync (MCP, kanban cards <-> tasks, "now" panel)
├── deploy/            built-in: Deploy deploys (matrix panel, status band, plan/deploy/rollback via exec)
└── stats-band/     example: a status band with the session's numbers
```

## Write one

```sh
npx moe-plugin new my-plugin     # scaffolds plugins/my-plugin
cd my-plugin && npm run build     # check types, bundle, componentize → dist/plugin.wasm
npm run install-plugin            # copies it to ~/Library/Application Support/Moe/plugins/my-plugin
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
| `log.*`, `app.lang()`, `app.home()` | always |
| `ui.band`, `ui.panel` | `ui` |
| `app.send`, `app.copy` | `send`, `copy` |
| `app.open` | `open:<path prefix>` |
| `fs.readText`, `fs.readJson`, `fs.exists` | `read:<path prefix>` |
| `mcp.register`, `mcp.call` | `mcp:<command prefix>` |
| `exec.run` | `exec:<command prefix>` (an exact path, e.g. `exec:~/.cargo/bin/deploy`; no shell) |
| `board.list`, `board.upsert`, `board.link`, `board.move`, `cardMoved` event | `board` |

A denied call throws `MoeError` with the permission it needs. The contract underneath is
`wit/moe-plugin.wit`.

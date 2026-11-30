# Moe plugins

Plugins are sandboxed WebAssembly components written in TypeScript.

```
plugins/
├── sdk/            @moe/plugin-sdk: typed API, `moe-plugin` CLI, project template
├── backboard/      built-in: Backboard sync (MCP, kanban cards <-> tasks, "now" panel); optional ~/Library/Application Support/Moe/backboard.json maps projects to boards
├── scm/            built-in: the repo's PRs/MRs and CI runs, GitHub (gh) or GitLab (glab) picked from the remote; for a self-hosted forge add `open:https://your.host/` to its `plugin.json`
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
| `ui.band`, `ui.panel`, `ui.view`, `ui.openView`, `ui.notify`, `ui.dismiss` | `ui` |
| `app.send`, `app.copy` | `send`, `copy` |
| `app.open` | `open:<path prefix>` |
| `fs.readText`, `fs.readJson`, `fs.exists` | `read:<path prefix>` |
| `mcp.register`, `mcp.call` | `mcp:<command prefix>` |
| `exec.run` | `exec:<command prefix>` (an exact path, e.g. `exec:~/.cargo/bin/mytool`; no shell) |
| `board.list`, `board.upsert`, `board.link`, `board.move`, `cardMoved` event | `board` |

## API version

The plugin API is the version of the WIT package (`wit/moe-plugin.wit`, `moe:plugin@0.1.0`), and `@moe/plugin-sdk` follows it: a breaking WIT change is a MAJOR bump, an additive one a MINOR bump. It is independent of the app's `YYYY.MM.PATCH.MINOR` version (ADR 0016). Declare the API you were written for in `plugin.json`:

```json
{ "name": "my-plugin", "api": "^0.1" }
```

Moe refuses a plugin whose MAJOR differs from its own or whose MINOR is higher (Settings shows "needs plugin API ..."). Without `api` the host assumes its current MAJOR and logs a warning.

## Notifications (toasts)

`ui.notify(id, { title, body?, color?, progress?, sticky?, buttons? })` shows a toast in the corner of the window; calling it again with the same `id` updates it in place. `ui.dismiss(id)` removes it. Needs `ui`.

```ts
ui.notify("deploy", { title: "Deploying app → prod", progress: "indeterminate" });   // stays while it has progress
ui.notify("deploy", { title: "Deployed v1.2.3", color: "green" });                    // fades after ~6 s
ui.notify("deploy", { title: "Deploy failed", color: "red", sticky: true, buttons: [{ label: "View", action: "open-view" }] });
```

- `progress`: omitted = none, `"indeterminate"` (animated bar) or a fraction 0–1. A toast with progress never fades; update it without progress to let it go.
- `sticky: true` stays until dismissed (by the user's ×, or `ui.dismiss`). Otherwise it fades after ~6 s.
- `buttons` clicks come back through the `action` event, like band buttons. A click does not close the toast.
- Up to 4 show at once, newest on top, then "+N more". `color` is `accent` (default), `red`, `amber`, `green` or `muted`.

## Localization (Fluent `.ftl`)

Put Fluent files in `locales/en.ftl`, `locales/pt-BR.ftl`, etc. inside your plugin folder — `moe-plugin build` bundles them automatically and the host also loads any `<plugin>/locales/*.ftl` files on disk (or call `i18n.addFtl(lang, source)` dynamically). Format messages with `i18n.t("key", { n: 2 })` and react to live language switches in `langChanged(lang)`.

A denied call throws `MoeError` with the permission it needs. The contract underneath is
`wit/moe-plugin.wit`.

## Backboard configuration

By default every project goes to the `personal` board. To route projects to other boards, create `~/Library/Application Support/Moe/backboard.json`:

```json
{ "defaultBoard": "personal", "boards": { "work": ["Api", "Web"] } }
```

Projects are matched by name, case-insensitively, and use the spelling listed here as their Backboard project.

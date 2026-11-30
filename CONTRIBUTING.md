# Contributing

## Build and test

```sh
cargo build --workspace
cargo test --workspace
```

Plugins are TypeScript and have their own checks:

```sh
cd plugins && bun install
cd backboard && bunx tsc -p tsconfig.json && node logic.test.mjs
cd ../scm && bunx tsc -p tsconfig.json && node logic.test.mjs
```

`./scripts/build-plugins.sh` builds the plugins into `assets/plugins`, where `bundle.sh` picks them up.

## Changes

- Keep a change to one concern, with a test for new behaviour.
- Commit messages are short and imperative, with a scope prefix when it helps: `fix(tray): count WIP cards like the board`, `feat(tray): menu bar item with Moe's state`.
- Decisions that are not obvious from the code get an ADR in [`docs/adr`](docs/adr): one decision per file, numbered, with status, context, decision and consequences. Accepted ADRs are not rewritten; a new one supersedes them.

## License

Contributions are licensed under AGPL-3.0-only, like the rest of the project.

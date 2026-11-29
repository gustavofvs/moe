# Plugins are sandboxed WebAssembly components

Status: accepted
Date: 2026-11-29

## Context

Plugins (Backboard, bands) run inside a development tool that holds code and credentials: sandboxing is mandatory.

## Decision

Plugins are WebAssembly components with a WIT API (wit/moe-plugin.wit) run by wasmtime with per-call permissions from plugin.json; they are written in TypeScript and componentized with jco.

## Consequences

Strong isolation and a typed API; components are large (~12 MB, StarlingMonkey). WASI 0.3 async may simplify the host later.

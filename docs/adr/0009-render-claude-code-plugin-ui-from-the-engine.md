# Claude Code plugin UI comes from its engine

Status: accepted
Date: 2026-11-29

## Context

Claude Code plugins (e.g. ponytail's band) draw UI in Claude Desktop; Moe users want the same.

## Decision

Moe asks the CLI's plugin engine for the AbovePrompt tree with the desktop's control requests (ui_render, ui_press, ui_invalidate) and draws Box/Text/Button/Svg natively.

## Consequences

Any Claude Code plugin band works without per-plugin code; the protocol is undocumented and may change with the CLI.

## Amendment (card #13)

One per-plugin exception, copied from Claude Desktop: the band keeps the "you-should-know" plugin's main buttons in view and moves its dimmed ones into a ⋯ menu, as Desktop's `keepsButtonsInView` does (crates/moe/src/view.rs `ui_note`). Any other per-plugin rule needs its own ADR.

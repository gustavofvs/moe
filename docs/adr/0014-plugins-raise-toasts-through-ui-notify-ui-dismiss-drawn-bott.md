# Plugins raise toasts through ui.notify/ui.dismiss, drawn bottom-right by the app

Status: accepted
Date: 2026-11-29
Card: #39

## Context

Plugins such as a private deploy plugin need to show long-running progress (a deploy) and its outcome without opening a pane. Bands and panels are persistent surfaces, not transient events.

## Decision

The WIT `ui` interface gains `notify(id, notification)` and `dismiss(id)` under the existing "ui" permission. A notification has title, optional body, color, progress (none | indeterminate | fraction), sticky and buttons; the same (plugin, id) updates in place and restarts its lifetime. The host queues changes as `NoteOp`s in `Shared.notes`; the app drains them every pump (250 ms) into a pure `Toasts` model (crates/moe/src/toast.rs) and draws a stack anchored bottom-right above the composer. Non-sticky toasts without progress fade after 6 s; sticky ones and anything with progress stay until dismissed or updated. Newest on top, max 4 shown, then "+N more". Button clicks reuse the `action` event; they do not close the toast. Moe raises its own toasts with `Moe::notify` (owner name "Moe"). The scm plugin proves it with a sticky indeterminate "CI running" toast that turns green/red when the run ends.

## Options considered

Top-right: collides with the title bar and the inspector. Reusing bands: no expiry, no stacking, sits in the chat column. A new permission: ui already covers drawing, so no. Bottom-right above the composer won: it is where the eye is while typing and clears the chrome.

## Consequences

Plugins get toasts for free with "ui". App-side toasts have no button actions yet (clicks are routed to plugins). Expiry resolution is the 250 ms pump. Toasts are in-memory only and vanish on restart.

# SQLite is the source of truth

Status: accepted
Date: 2026-11-29

## Context

Sessions lived in one JSON file each, settings in another file; the orchestrator needs cards, leases and a decision history that several processes (app, plugin host, sessions MCP) read and write.

## Decision

One SQLite database (crates/moe-db, rusqlite bundled, WAL, busy timeout) holds sessions, settings, kanban cards and card events. What an agent says counts only once it is written there. Old JSON files are imported once and left on disk.

## Consequences

Atomic writes and shared access across processes. Transcripts are stored as JSON blobs (compression later if they grow, like Zed's zstd move).

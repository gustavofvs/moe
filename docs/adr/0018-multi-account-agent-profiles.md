# Multi-account agent profiles (isolated config directories)

Status: proposed
Date: 2026-11-30
Card: #92

Extends [ADR 0017](0017-agent-migration-across-models-and-engines.md).

## Context

Users often have more than one subscription or account for the same coding agent (for example, two Claude accounts or separate personal and work Codex accounts). Today Moe launches every CLI with the user's default home environment (`~/.claude`, `~/.codex`), so only one account per engine is usable at a time, and hitting a 5-hour or 7-day quota forces switching to a completely different engine even when another account of the same engine has unused quota.

## Decision

### 1. Profile model
Each agent has an implicit **Default** profile (`config_dir = None`, using the user's standard CLI directory) plus zero or more named extra profiles persisted in SQLite `settings` under `agent_profiles`:

```
AgentProfile {
    id: String,            // stable slug, e.g. "claude-2"
    agent: AgentKind,      // Claude, Codex, ...
    label: String,         // user-visible name, e.g. "Work" or "Account 2"
    config_dir: PathBuf,   // <moe_data_dir>/profiles/<agent>/<id>
}
```

### 2. Isolation via official CLI environment variables
Moe never stores or refreshes OAuth tokens itself; each CLI manages its own auth inside the profile's directory:
- **Claude Code**: `CLAUDE_CONFIG_DIR=<config_dir>` (isolates `.claude.json`, settings, sessions, and the macOS Keychain entry hashed from `CLAUDE_CONFIG_DIR`).
- **Codex**: `CODEX_HOME=<config_dir>` (isolates `auth.json`, `config.toml`, `models_cache.json`, and `sessions/`).
- **Antigravity**: stays on its default profile until `agy` exposes a dedicated config-directory override.

`moe-acp` accepts optional extra environment pairs when spawning a holder so the holder, `moe acp`, and the underlying CLI all inherit the profile's config dir.

### 3. Onboarding and display in Settings
In **Settings → Agents**, each engine lists its Default account plus any extra profiles, showing the detected email/plan (`accounts::agent_account_in(agent, config_dir)`) and a **"+ Add account"** action. Adding an account creates `<moe_data_dir>/profiles/<agent>/<id>` and launches the CLI's native login (`claude auth login` with `CLAUDE_CONFIG_DIR`, or `codex login` with `CODEX_HOME`), refreshing the account display once login finishes.

### 4. Per-profile limits and session binding
- `Session` stores `profile_id: Option<String>` (`None` = Default). Project preferences (`orch_profile`, `worker_profile`) work alongside `orch_agent` / `worker_agent`.
- Usage limits (`limits.rs`) are keyed by `(AgentKind, Option<String>)`:
  - Claude profiles read the OAuth token for that `CLAUDE_CONFIG_DIR` and query `/api/oauth/usage`.
  - Codex profiles read `<config_dir>/sessions/*/*/*/*.jsonl` for `rate_limits`.
- The composer context popover and inspector show the limits of the active session's `(agent, profile)`.

### 5. Migration across accounts
Migrating a session from `Claude (Default)` to `Claude (Account 2)` follows ADR 0017's cross-engine flow (stop old holder, clear `t.resume` because session IDs are scoped to the account's config dir, append `Item::Migrated { from, to }`, and deliver the compacted handoff to a new holder spawned with the target profile's env). When a profile hits its 5h/7d limit, the quota toast prefers another logged-in profile of the **same engine** with available quota before suggesting a different engine.

## Consequences

Multiple accounts per engine work cleanly with zero custom OAuth or secret storage in Moe. Users can keep their preferred engine when one account hits its quota by failing over to a second account with one click. Existing single-account setups require no configuration and behave identically via the implicit Default profile.

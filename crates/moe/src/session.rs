//! One chat with one agent: its transcript plus the live connection state.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use moe_acp::{AgentKind, Client};
use moe_core::{Level, Transcript};
use serde_json::Value;

pub struct Session {
    pub id: u64,
    pub agent: AgentKind,
    pub cwd: PathBuf,
    pub title: String,
    pub t: Transcript,
    /// The saved transcript could not be read: `store::save` must never overwrite the real row with an empty one.
    pub transcript_unreadable: bool,
    pub client: Option<Arc<Client>>,
    pub acp_id: Option<String>,
    pub connecting: bool,
    pub running: bool,
    pub turn_started: Option<Instant>,
    /// Orchestrator follow-ups sent since the user's last own message.
    pub rounds: u32,
    pub level: Level,
    /// Prompts typed before the agent finished connecting.
    pub queue: Vec<Vec<Value>>,
    /// Session that spawned this one through the sessions MCP.
    pub parent: Option<u64>,
    /// Git branch at creation (sidebar groups by it), and whether cwd is the repo's main checkout.
    pub branch_name: Option<String>,
    /// Models the agent offers (from session/new).
    pub models: Vec<ModelOpt>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The model/effort changed since the last prompt: send it with the next one.
    pub choice_dirty: bool,
    pub last_activity: std::time::SystemTime,
    /// The last turn or connection failed.
    pub failed: bool,
    /// File name in the sessions folder.
    pub key: String,
    /// Hidden from the sidebar (Archive).
    pub archived: bool,
    /// Agent history being replayed by session/load: drop it, we have ours.
    pub replaying: bool,
    /// Forked: the first message carries the earlier conversation.
    pub fork_context: bool,
    /// default, acceptEdits, plan, auto or bypassPermissions.
    pub perm_mode: String,
    /// chat, coordinator (a project's orchestrator) or worker (holds a kanban card).
    pub role: String,
    /// The kanban card a worker holds.
    pub card_id: Option<i64>,
    /// A worker's own git worktree.
    pub worktree: Option<PathBuf>,
    /// Last agent output line applied (holder journal sequence), for reattaching.
    pub last_seq: u64,
    /// Messages waiting locally or waiting for the agent to confirm it read them.
    pub queued: Vec<PendingMessage>,
    pub queue_collapsed: bool,
    /// Sent ahead of the next user message, not shown in its bubble.
    pub preamble: Option<String>,
    /// Last `last_activity` timestamp for which idle compaction already ran.
    pub idle_compacted_at: Option<std::time::SystemTime>,
    /// True while a background idle `/compact` turn is running (hides TurnEnd/user-bubble noise).
    pub idle_compacting: bool,
    /// Optional agent account profile id (ADR 0018); `None` = default CLI directory.
    pub profile_id: Option<String>,
}

/// Default minimum context tokens before idle compaction arms (matches Claude Code `lss = 200_000`).
pub const IDLE_COMPACT_MIN_TOKENS: u64 = 200_000;
/// Floor for `CLAUDE_CODE_IDLE_COMPACT_MIN_TOKENS` (matches Claude Code `wVn = 100_000`).
pub const IDLE_COMPACT_FLOOR_TOKENS: u64 = 100_000;
/// Fraction of the 1h prompt cache TTL at which idle compaction fires (0.9 × 60m = 54m).
pub const IDLE_COMPACT_FRACTION: f64 = 0.9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleCompactState {
    /// Armed: will run `/compact` at `SystemTime` (before the 1h prompt cache expires).
    Scheduled(std::time::SystemTime),
    /// Currently running idle compaction.
    Running,
    /// Enabled for this Claude session; will arm once context reaches `min_tokens`.
    BelowThreshold { min_tokens: u64 },
    /// Paused because Claude's 5h or 7d usage limit is >= 90%.
    NearLimit,
    /// Already compacted while idle since the last user turn.
    Done,
    /// Explicitly disabled in `~/.claude/settings.json` or env.
    Disabled,
    /// Not applicable (non-Claude, 5m cache, busy, or cache already expired).
    Inactive,
}

pub fn idle_compact_min_tokens() -> u64 {
    std::env::var("CLAUDE_CODE_IDLE_COMPACT_MIN_TOKENS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(IDLE_COMPACT_MIN_TOKENS)
        .max(IDLE_COMPACT_FLOOR_TOKENS)
}

/// Mirrors Claude Code's `autoCompactEnabled` & `idleCompaction` checks (default true).
pub fn idle_compaction_enabled() -> bool {
    let env_off = |k: &str| {
        std::env::var(k).is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
    };
    if env_off("DISABLE_COMPACT") || env_off("DISABLE_AUTO_COMPACT") {
        return false;
    }
    let home = moe_db::home_dir();
    if home.as_os_str().is_empty() {
        return true;
    }
    let Ok(text) = std::fs::read_to_string(home.join(".claude/settings.json")) else {
        return true;
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return true };
    v["autoCompactEnabled"].as_bool() != Some(false) && v["idleCompaction"].as_bool() != Some(false)
}

pub struct PendingMessage {
    pub id: u64,
    pub text: String,
    pub images: Vec<moe_core::Img>,
    pub system: Option<String>,
    pub steering: bool,
    pub changing: bool,
    pub take_back_failed: bool,
}

impl PendingMessage {
    pub fn new(text: String, images: Vec<moe_core::Img>, system: Option<&str>) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Holder processes can outlive the UI and still emit receipts from an earlier launch.
        let id = moe_core::now_ms().saturating_mul(1_000) + NEXT.fetch_add(1, Ordering::Relaxed);
        Self { id, text, images, system: system.map(str::to_string), steering: false, changing: false, take_back_failed: false }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelOpt {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
}

/// Models listed before a session exists; the real list replaces it on connect.
pub fn default_models(agent: AgentKind) -> Vec<ModelOpt> {
    let all = ["low", "medium", "high", "xhigh", "max"].map(String::from).to_vec();
    let m = |id: &str, name: &str, efforts: &[String]| ModelOpt { id: id.into(), name: name.into(), efforts: efforts.to_vec() };
    match agent {
        AgentKind::Claude => vec![m("opus", "Opus", &all), m("sonnet", "Sonnet", &all), m("haiku", "Haiku", &[])],
        AgentKind::Codex => vec![m("default", "Codex", &["low", "medium", "high", "xhigh"].map(String::from))],
        AgentKind::Agy => vec![m("default", "Gemini", &[])],
    }
}

/// True when `models` is empty or just the single `"default"` placeholder from `default_models`.
pub fn is_placeholder_models(models: &[ModelOpt]) -> bool {
    models.is_empty() || (models.len() == 1 && models[0].id == "default")
}

/// "Orchestrator's choice" for a worker's model is only valid when the worker runs the same agent as the orchestrator.
pub fn allow_orch_choice_for_worker_model(orch_agent: AgentKind, worker_agent: Option<AgentKind>) -> bool {
    worker_agent == Some(orch_agent)
}

/// Parses Codex's `~/.codex/models_cache.json` (or a `model/list` payload) into `ModelOpt`s.
pub fn parse_codex_models_cache(v: &Value) -> Vec<ModelOpt> {
    let list = v["models"].as_array().or(v["data"].as_array()).cloned().unwrap_or_default();
    list.iter()
        .filter(|m| m["hidden"] != true && m["visibility"].as_str() != Some("hide"))
        .filter_map(|m| {
            let id = m["slug"].as_str().or(m["model"].as_str()).or(m["id"].as_str())?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            let name = m["display_name"].as_str().or(m["displayName"].as_str()).unwrap_or(&id).to_string();
            let efforts: Vec<String> = m["supported_reasoning_levels"]
                .as_array()
                .or(m["supportedReasoningEfforts"].as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|e| e["effort"].as_str().or(e["reasoningEffort"].as_str()).or(e.as_str()))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Some(ModelOpt { id, name, efforts })
        })
        .collect()
}

/// Reads Codex's local model cache (`~/.codex/models_cache.json`), if present.
pub fn codex_cached_models() -> Vec<ModelOpt> {
    let home = moe_db::home_dir();
    if home.as_os_str().is_empty() {
        return vec![];
    }
    let Ok(bytes) = std::fs::read(home.join(".codex/models_cache.json")) else { return vec![] };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else { return vec![] };
    parse_codex_models_cache(&v)
}

/// Parses `agy models` stdout (`<id>\t<display name>` per line).
pub fn parse_agy_models_output(stdout: &str) -> Vec<ModelOpt> {
    stdout
        .lines()
        .filter_map(|line| {
            let (id, name) = line.split_once('\t')?;
            let (id, name) = (id.trim(), name.trim());
            (!id.is_empty() && !name.is_empty()).then(|| ModelOpt { id: id.to_string(), name: name.to_string(), efforts: vec![] })
        })
        .collect()
}

/// Queries `agy models` to discover the user's available Antigravity models.
pub fn discover_agy_models() -> Vec<ModelOpt> {
    let Some(bin) = moe_acp::which("agy") else { return vec![] };
    let Ok(out) = std::process::Command::new(bin).arg("models").output() else { return vec![] };
    if !out.status.success() {
        return vec![];
    }
    parse_agy_models_output(&String::from_utf8_lossy(&out.stdout))
}

/// ACP-like `models` from a session/new result.
pub fn parse_models(v: &Value) -> (Vec<ModelOpt>, Option<String>) {
    let list = v["models"]["availableModels"].as_array().cloned().unwrap_or_default();
    let models = list
        .iter()
        .map(|m| ModelOpt {
            id: m["modelId"].as_str().unwrap_or_default().to_string(),
            name: m["name"].as_str().or(m["modelId"].as_str()).unwrap_or_default().to_string(),
            efforts: m["efforts"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
        })
        .filter(|m| !m.id.is_empty())
        .collect();
    (models, v["models"]["currentModelId"].as_str().map(str::to_string))
}

/// Current branch of a folder, if it is a git checkout.
pub fn git_branch(dir: &std::path::Path) -> Option<String> {
    // symbolic-ref also works in a repo with no commits yet (rev-parse fails there).
    let out = std::process::Command::new("git").args(["symbolic-ref", "--short", "HEAD"]).current_dir(dir).output().ok()?;
    let b = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && !b.is_empty() {
        return Some(b);
    }
    let out = std::process::Command::new("git").args(["rev-parse", "--short", "HEAD"]).current_dir(dir).output().ok()?;
    let b = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !b.is_empty()).then_some(b)
}

/// "<1m", "18m", "11h", "3d" since `t` (avoids ticking seconds like a running timer).
pub fn ago(t: std::time::SystemTime) -> String {
    let s = t.elapsed().map_or(0, |d| d.as_secs());
    match s {
        0..60 => "<1m".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

impl Session {
    pub fn new(id: u64, agent: AgentKind, cwd: PathBuf, level: Level) -> Self {
        Session {
            id,
            agent,
            cwd,
            title: String::new(),
            t: Transcript::default(),
            transcript_unreadable: false,
            client: None,
            acp_id: None,
            connecting: false,
            running: false,
            turn_started: None,
            rounds: 0,
            level,
            queue: vec![],
            parent: None,
            branch_name: None,
            models: default_models(agent),
            model: None,
            effort: None,
            choice_dirty: false,
            last_activity: std::time::SystemTime::now(),
            failed: false,
            key: crate::store::new_key(),
            archived: false,
            replaying: false,
            fork_context: false,
            perm_mode: "default".into(),
            role: "chat".into(),
            card_id: None,
            worktree: None,
            last_seq: 0,
            preamble: None,
            idle_compacted_at: None,
            idle_compacting: false,
            queued: vec![],
            queue_collapsed: false,
            profile_id: None,
        }
    }

    pub fn idle_compact_state(&self, enabled: bool, limits: Option<&crate::limits::PlanLimits>, now: std::time::SystemTime) -> IdleCompactState {
        if self.agent != AgentKind::Claude {
            return IdleCompactState::Inactive;
        }
        if self.idle_compacting {
            return IdleCompactState::Running;
        }
        if !enabled {
            return IdleCompactState::Disabled;
        }
        let used = self.t.context.as_ref().map(|c| c.total).filter(|&t| t > 0).unwrap_or(self.t.usage.ctx_used);
        if self.idle_compacted_at == Some(self.last_activity) {
            return IdleCompactState::Done;
        }
        if self.client.is_none() && used == 0 {
            return IdleCompactState::Inactive;
        }
        let min_tokens = idle_compact_min_tokens();
        if used < min_tokens {
            return if used > 0 || self.t.usage.turns > 0 { IdleCompactState::BelowThreshold { min_tokens } } else { IdleCompactState::Inactive };
        }
        let has_pending_perm = self.t.items.iter().any(|it| matches!(it, moe_core::Item::Permission(p) if p.answer.is_none()));
        if self.client.is_none() || self.running || self.connecting || self.t.awake.is_some() || self.t.tasks_running() || !self.queued.is_empty() || has_pending_perm {
            return IdleCompactState::Inactive;
        }
        if limits.is_some_and(crate::limits::PlanLimits::near_limit) {
            return IdleCompactState::NearLimit;
        }
        // Only schedule when a 1h prompt cache is confirmed warm on this live process (matches Claude Code).
        match idle_compact_schedule(self.t.cache_ttl_secs, self.last_activity, now) {
            Some(at) => IdleCompactState::Scheduled(at),
            None => IdleCompactState::Inactive,
        }
    }
}

/// Computes the idle-compaction fire time (90% of a 1h prompt cache TTL = 54 min after activity),
/// returning `None` if TTL is not 1h or the cache has already expired.
pub fn idle_compact_schedule(cache_ttl_secs: Option<u64>, last_activity: std::time::SystemTime, now: std::time::SystemTime) -> Option<std::time::SystemTime> {
    let ttl = cache_ttl_secs.filter(|&t| t >= 3600)?;
    let expires_at = last_activity + std::time::Duration::from_secs(ttl);
    if now >= expires_at {
        return None;
    }
    let fire_secs = ((ttl as f64) * IDLE_COMPACT_FRACTION).round() as u64;
    Some(last_activity + std::time::Duration::from_secs(fire_secs))
}

impl Session {

    pub fn display_title(&self) -> &str {
        self.t.title.as_deref().filter(|s| !s.is_empty()).unwrap_or(&self.title)
    }

    /// True once the session has real conversation/activity (not a freshly opened or cleared empty shell).
    pub fn has_activity(&self) -> bool {
        self.running
            || self.connecting
            || self.t.awake.is_some()
            || self.t.items.iter().any(|it| !matches!(it, moe_core::Item::User { system: Some(_), .. }))
    }

    pub fn accept_steer(&mut self, id: u64) {
        if let Some(i) = self.queued.iter().position(|m| m.id == id && m.steering) {
            let message = self.queued.remove(i);
            self.t.items.push(moe_core::Item::User {
                text: message.text,
                images: message.images,
                at: moe_db::now() as u64,
                system: message.system,
            });
        }
    }

    pub fn status(&self) -> &'static str {
        if self.connecting {
            "connecting"
        } else if self.running {
            "running"
        } else if self.client.is_some() {
            "idle"
        } else {
            "closed"
        }
    }

    pub fn folder(&self) -> String {
        self.cwd.file_name().map_or_else(|| self.cwd.display().to_string(), |n| n.to_string_lossy().into_owned())
    }

    /// `repo:branch` for plugins like Backboard, when the folder is a git checkout.
    pub fn branch(&self) -> Option<String> {
        self.branch_name.as_ref().map(|b| format!("{}:{b}", self.folder()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steer_receipts_match_by_id_and_preserve_attachments() {
        let mut s = Session::new(1, AgentKind::Claude, ".".into(), Level::Off);
        let a = PendingMessage::new("same text".into(), vec![], None);
        let mut b = PendingMessage::new("same text".into(), vec![moe_core::Img::new("image/png", vec![1, 2, 3])], None);
        b.steering = true;
        let id = b.id;
        s.queued.extend([a, b]);

        s.accept_steer(id);
        s.accept_steer(id);
        assert_eq!(s.queued.len(), 1);
        assert!(matches!(s.t.items.as_slice(), [moe_core::Item::User { images, .. }] if images.len() == 1));
    }

    #[test]
    fn idle_compact_schedule_fires_at_90_pct_of_1h_cache() {
        let t0 = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        // 5m cache never schedules idle compaction.
        assert_eq!(idle_compact_schedule(Some(300), t0, t0 + std::time::Duration::from_secs(60)), None);
        assert_eq!(idle_compact_schedule(None, t0, t0 + std::time::Duration::from_secs(60)), None);
        // 1h cache schedules at 54m (3240s) while still warm.
        let at = idle_compact_schedule(Some(3600), t0, t0 + std::time::Duration::from_secs(600)).unwrap();
        assert_eq!(at, t0 + std::time::Duration::from_secs(3240));
        // Past cache expiry (60m), returns None (cache lapsed).
        assert_eq!(idle_compact_schedule(Some(3600), t0, t0 + std::time::Duration::from_secs(3600)), None);
    }

    #[test]
    fn idle_compact_state_tracks_threshold_and_disabled() {
        let mut s = Session::new(1, AgentKind::Claude, ".".into(), Level::Off);
        let now = std::time::SystemTime::now();
        s.t.usage.ctx_used = 18_500;
        assert_eq!(s.idle_compact_state(false, None, now), IdleCompactState::Disabled);
        assert_eq!(
            s.idle_compact_state(true, None, now),
            IdleCompactState::BelowThreshold { min_tokens: idle_compact_min_tokens() }
        );
        s.idle_compacting = true;
        assert_eq!(s.idle_compact_state(true, None, now), IdleCompactState::Running);
    }

    #[test]
    fn parses_codex_cache_and_agy_models_and_guards_orch_choice() {
        let codex = serde_json::json!({
            "models": [
                {"slug": "gpt-6.2-sol", "display_name": "GPT-6.2-Sol", "visibility": "list", "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}]},
                {"slug": "gpt-hidden", "display_name": "Hidden", "visibility": "hide"},
                {"id": "gpt-legacy", "displayName": "Legacy", "hidden": true}
            ]
        });
        let cm = parse_codex_models_cache(&codex);
        assert_eq!(cm.len(), 1);
        assert_eq!(cm[0].id, "gpt-6.2-sol");
        assert_eq!(cm[0].name, "GPT-6.2-Sol");
        assert_eq!(cm[0].efforts, vec!["low", "high"]);

        let agy = parse_agy_models_output("Fetching available models...\ngemini-4-neon-high\tGemini 4 Neon (High)\ngemini-4-carbon-medium\tGemini 4 Carbon (Medium)\n");
        assert_eq!(agy.len(), 2);
        assert_eq!(agy[0].id, "gemini-4-neon-high");
        assert_eq!(agy[0].name, "Gemini 4 Neon (High)");

        assert!(is_placeholder_models(&default_models(AgentKind::Codex)));
        assert!(is_placeholder_models(&default_models(AgentKind::Agy)));
        assert!(!is_placeholder_models(&default_models(AgentKind::Claude)));
        assert!(!is_placeholder_models(&cm));

        assert!(allow_orch_choice_for_worker_model(AgentKind::Claude, Some(AgentKind::Claude)));
        assert!(!allow_orch_choice_for_worker_model(AgentKind::Claude, Some(AgentKind::Codex)));
        assert!(!allow_orch_choice_for_worker_model(AgentKind::Claude, Some(AgentKind::Agy)));
        assert!(!allow_orch_choice_for_worker_model(AgentKind::Claude, None));
    }
}

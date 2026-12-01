//! Reads the currently signed-in account metadata for each supported agent CLI
//! (Claude Code, Codex, Antigravity) from local non-secret fields for display in Settings.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use moe_acp::AgentKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const AGY_LOG_TAIL_BYTES: u64 = 65_536;

/// An isolated extra account profile for a coding agent (ADR 0018).
/// Each profile uses its own config directory passed via `CLAUDE_CONFIG_DIR` or `CODEX_HOME`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProfile {
    /// Stable slug, e.g. `"claude-2"`, `"codex-2"`.
    pub id: String,
    /// Agent code (`"claude"`, `"codex"`).
    pub agent: String,
    /// User-visible label, e.g. `"Account 2"` or `"Work"`.
    pub label: String,
    /// Isolated config directory on disk (`<moe_data_dir>/profiles/<agent>/<id>`).
    pub config_dir: PathBuf,
}

impl AgentProfile {
    pub fn agent_kind(&self) -> Option<AgentKind> {
        AgentKind::from_code(&self.agent)
    }

    /// Environment variable that isolates this agent's config directory, if supported.
    pub fn env_var(agent: AgentKind) -> Option<&'static str> {
        match agent {
            AgentKind::Claude => Some("CLAUDE_CONFIG_DIR"),
            AgentKind::Codex => Some("CODEX_HOME"),
            AgentKind::Agy => None,
        }
    }

    /// `(ENV_VAR, path)` pair to inject when spawning a holder or CLI for this profile.
    pub fn env_pair(&self) -> Option<(String, String)> {
        let var = Self::env_var(self.agent_kind()?)?;
        Some((var.to_string(), self.config_dir.display().to_string()))
    }
}

pub fn profiles_dir() -> PathBuf {
    crate::settings::data_dir().join("profiles")
}

pub fn load_profiles() -> Vec<AgentProfile> {
    crate::store::with("load agent profiles", |db| db.setting("agent_profiles"))
        .flatten()
        .and_then(|s| serde_json::from_str::<Vec<AgentProfile>>(&s).ok())
        .unwrap_or_default()
}

pub fn save_profiles(profiles: &[AgentProfile]) {
    if let Ok(json) = serde_json::to_string(profiles) {
        crate::store::with("save agent profiles", |db| db.set_setting("agent_profiles", &json));
    }
}

/// Builds a new unique profile for `agent` under `base_dir` (`<base_dir>/<agent>/<id>`).
pub fn next_profile_in(base_dir: &Path, agent: AgentKind, existing: &[AgentProfile], label: Option<String>) -> Option<AgentProfile> {
    AgentProfile::env_var(agent)?;
    let code = agent.code();
    let mut n = 2usize;
    while existing.iter().any(|p| p.id == format!("{code}-{n}")) {
        n += 1;
    }
    let id = format!("{code}-{n}");
    let label = label.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| format!("Account {n}"));
    let config_dir = base_dir.join(code).join(&id);
    Some(AgentProfile { id, agent: code.to_string(), label, config_dir })
}

/// Creates a new profile directory on disk under Moe's `profiles/` dir.
pub fn create_profile(agent: AgentKind, existing: &[AgentProfile], label: Option<String>) -> Option<AgentProfile> {
    let profile = next_profile_in(&profiles_dir(), agent, existing, label)?;
    let _ = std::fs::create_dir_all(&profile.config_dir);
    Some(profile)
}

/// Opens macOS Terminal to run the CLI's native login flow inside `profile.config_dir`.
pub fn launch_profile_login(profile: &AgentProfile) -> std::io::Result<()> {
    let _ = std::fs::create_dir_all(&profile.config_dir);
    let Some(kind) = profile.agent_kind() else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "unknown agent"));
    };
    let Some((var, dir)) = profile.env_pair() else {
        return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "agent does not support config dir profiles"));
    };
    let (bin, login_args) = match kind {
        AgentKind::Claude => ("claude", "auth login"),
        AgentKind::Codex => ("codex", "login"),
        AgentKind::Agy => return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "agy profiles unsupported")),
    };
    let exe = moe_acp::which(bin).map_or_else(|| bin.to_string(), |p| p.display().to_string());
    let esc_sq = |s: &str| s.replace('\'', "'\\''");
    let sh_cmd = format!("{var}='{}' '{}' {login_args}", esc_sq(&dir), esc_sq(&exe));
    let apple_cmd = sh_cmd.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("tell application \"Terminal\"\nactivate\ndo script \"{apple_cmd}\"\nend tell");
    std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .spawn()?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentAccount {
    /// Primary identifier (usually email, or "API key" / "Signed in").
    pub label: String,
    /// Optional secondary tag (e.g. plan tier, auth method, or org).
    pub detail: Option<String>,
}

impl AgentAccount {
    pub fn display(&self) -> String {
        match &self.detail {
            Some(d) if !d.is_empty() => format!("{} · {d}", self.label),
            _ => self.label.clone(),
        }
    }
}

fn home_dir() -> Option<PathBuf> {
    Some(moe_db::home_dir()).filter(|p| !p.as_os_str().is_empty())
}

/// Parses Claude Code's `~/.claude.json` `oauthAccount` metadata.
pub fn parse_claude_account(v: &Value) -> Option<AgentAccount> {
    let oa = v.get("oauthAccount")?;
    let email = oa["emailAddress"].as_str().map(str::trim).filter(|s| !s.is_empty())?;
    let detail = oa["organizationName"]
        .as_str()
        .or(oa["seatTier"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some(AgentAccount { label: email.to_string(), detail })
}

/// Parses Codex's `~/.codex/auth.json` (JWT `id_token` email + `ChatGPT` plan, or API key).
pub fn parse_codex_account(v: &Value) -> Option<AgentAccount> {
    if let Some(id_token) = v["tokens"]["id_token"].as_str()
        && let Some(payload) = decode_jwt_payload(id_token)
        && let Some(email) = payload["email"].as_str().map(str::trim).filter(|s| !s.is_empty())
    {
        let plan = payload["https://api.openai.com/auth"]["chatgpt_plan_type"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(title_case);
        return Some(AgentAccount { label: email.to_string(), detail: plan });
    }
    if v["OPENAI_API_KEY"].as_str().is_some_and(|k| !k.trim().is_empty())
        || v["auth_mode"].as_str() == Some("api_key")
    {
        return Some(AgentAccount { label: "API key".into(), detail: None });
    }
    None
}

/// Extracts the latest `applyAuthResult: email=..., authMethod=...` from Antigravity's `cli.log`.
pub fn parse_agy_log_account(log: &str) -> Option<AgentAccount> {
    for line in log.lines().rev() {
        let Some(rest) = line.split("applyAuthResult:").nth(1) else { continue };
        let mut email = None;
        let mut method = None;
        for part in rest.split(',') {
            let Some((k, v)) = part.trim().split_once('=') else { continue };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            match k.trim() {
                "email" => email = Some(v.to_string()),
                "authMethod" => method = Some(title_case(v)),
                _ => {}
            }
        }
        if let Some(label) = email {
            return Some(AgentAccount { label, detail: method });
        }
    }
    None
}

fn decode_jwt_payload(jwt: &str) -> Option<Value> {
    let seg = jwt.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(seg)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(seg))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Reads at most the final `max_bytes` of `path` so huge CLI logs never stall account lookup.
fn read_tail(path: &Path, max_bytes: u64) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > max_bytes {
        let offset = i64::try_from(max_bytes).unwrap_or(i64::MAX);
        file.seek(SeekFrom::End(-offset)).ok()?;
    }
    let cap = usize::try_from(len.min(max_bytes)).unwrap_or(65_536);
    let mut buf = Vec::with_capacity(cap);
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Detects the currently signed-in account for `agent` from local CLI state files.
pub fn agent_account(agent: AgentKind) -> Option<AgentAccount> {
    agent_account_in(agent, None)
}

/// Detects the signed-in account for `agent`, optionally scoped to an isolated `config_dir`
/// (`CLAUDE_CONFIG_DIR` for Claude Code, `CODEX_HOME` for Codex).
pub fn agent_account_in(agent: AgentKind, config_dir: Option<&Path>) -> Option<AgentAccount> {
    match agent {
        AgentKind::Claude => {
            let path = match config_dir {
                Some(dir) => dir.join(".claude.json"),
                None => home_dir()?.join(".claude.json"),
            };
            if let Ok(bytes) = std::fs::read(&path)
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && let Some(acc) = parse_claude_account(&v)
            {
                return Some(acc);
            }
            if config_dir.is_none() && std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|v| !v.is_empty()) {
                return Some(AgentAccount { label: "API key".into(), detail: None });
            }
            None
        }
        AgentKind::Codex => {
            let path = match config_dir {
                Some(dir) => dir.join("auth.json"),
                None => home_dir()?.join(".codex/auth.json"),
            };
            if let Ok(bytes) = std::fs::read(&path)
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && let Some(acc) = parse_codex_account(&v)
            {
                return Some(acc);
            }
            if config_dir.is_none() && std::env::var_os("OPENAI_API_KEY").is_some_and(|v| !v.is_empty()) {
                return Some(AgentAccount { label: "API key".into(), detail: None });
            }
            None
        }
        AgentKind::Agy => {
            let home = home_dir()?;
            if let Ok(bytes) = std::fs::read(home.join(".gemini/google_accounts.json"))
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && let Some(email) = v["active"].as_str().map(str::trim).filter(|s| !s.is_empty())
            {
                return Some(AgentAccount { label: email.to_string(), detail: None });
            }
            if let Some(log) = read_tail(&home.join(".gemini/antigravity-cli/cli.log"), AGY_LOG_TAIL_BYTES)
                && let Some(acc) = parse_agy_log_account(&log)
            {
                return Some(acc);
            }
            if let Ok(bytes) = std::fs::read(home.join(".gemini/antigravity-cli/cache/onboarding.json"))
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && v["onboardingComplete"] == true
            {
                return Some(AgentAccount { label: "Google".into(), detail: None });
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_claude_codex_and_antigravity_accounts() {
        let claude = serde_json::json!({
            "oauthAccount": {"emailAddress": "alice@example.com", "organizationName": "Acme"}
        });
        assert_eq!(
            parse_claude_account(&claude),
            Some(AgentAccount { label: "alice@example.com".into(), detail: Some("Acme".into()) })
        );

        let payload = serde_json::json!({
            "email": "bob@example.com",
            "https://api.openai.com/auth": {"chatgpt_plan_type": "plus"}
        });
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string());
        let codex = serde_json::json!({"tokens": {"id_token": format!("hdr.{b64}.sig")}});
        assert_eq!(
            parse_codex_account(&codex),
            Some(AgentAccount { label: "bob@example.com".into(), detail: Some("Plus".into()) })
        );
        assert_eq!(
            parse_codex_account(&serde_json::json!({"OPENAI_API_KEY": "sk-test"})),
            Some(AgentAccount { label: "API key".into(), detail: None })
        );

        let log = "I1130 09:00:00 1 server_oauth.go:221] applyAuthResult: email=old@example.com, authMethod=consumer, quotaProject=\n\
                   I1130 09:58:43 1 server_oauth.go:221] applyAuthResult: email=carol@example.com, authMethod=enterprise, quotaProject=\n";
        assert_eq!(
            parse_agy_log_account(log),
            Some(AgentAccount { label: "carol@example.com".into(), detail: Some("Enterprise".into()) })
        );

        let dir = std::env::temp_dir().join(format!("moe-accounts-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("cli.log");
        let mut content = "x".repeat(120_000);
        content.push('\n');
        content.push_str(log);
        std::fs::write(&big, &content).unwrap();
        let tail = read_tail(&big, AGY_LOG_TAIL_BYTES).unwrap();
        assert!(tail.len() <= AGY_LOG_TAIL_BYTES as usize + 4);
        assert_eq!(
            parse_agy_log_account(&tail),
            Some(AgentAccount { label: "carol@example.com".into(), detail: Some("Enterprise".into()) })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profiles_generate_env_and_read_isolated_dirs() {
        let base = std::env::temp_dir().join(format!("moe-profiles-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let p2 = next_profile_in(&base, AgentKind::Claude, &[], None).unwrap();
        assert_eq!(p2.id, "claude-2");
        assert_eq!(p2.label, "Account 2");
        assert_eq!(p2.env_pair(), Some(("CLAUDE_CONFIG_DIR".into(), p2.config_dir.display().to_string())));

        let p3 = next_profile_in(&base, AgentKind::Claude, std::slice::from_ref(&p2), Some("Work".into())).unwrap();
        assert_eq!(p3.id, "claude-3");
        assert_eq!(p3.label, "Work");
        assert!(next_profile_in(&base, AgentKind::Agy, &[], None).is_none());

        std::fs::create_dir_all(&p2.config_dir).unwrap();
        std::fs::write(
            p2.config_dir.join(".claude.json"),
            r#"{"oauthAccount":{"emailAddress":"work@example.com","organizationName":"WorkOrg"}}"#,
        )
        .unwrap();
        let acc = agent_account_in(AgentKind::Claude, Some(&p2.config_dir)).unwrap();
        assert_eq!(acc.display(), "work@example.com · WorkOrg");
        let _ = std::fs::remove_dir_all(&base);
    }
}

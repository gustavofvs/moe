//! Reads the currently signed-in account metadata for each supported agent CLI
//! (Claude Code, Codex, Antigravity) from local non-secret fields for display in Settings.

use std::path::PathBuf;

use base64::Engine as _;
use moe_acp::AgentKind;
use serde_json::Value;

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

/// Detects the currently signed-in account for `agent` from local CLI state files.
pub fn agent_account(agent: AgentKind) -> Option<AgentAccount> {
    let home = home_dir()?;
    match agent {
        AgentKind::Claude => {
            if let Ok(bytes) = std::fs::read(home.join(".claude.json"))
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && let Some(acc) = parse_claude_account(&v)
            {
                return Some(acc);
            }
            if std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|v| !v.is_empty()) {
                return Some(AgentAccount { label: "API key".into(), detail: None });
            }
            None
        }
        AgentKind::Codex => {
            if let Ok(bytes) = std::fs::read(home.join(".codex/auth.json"))
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && let Some(acc) = parse_codex_account(&v)
            {
                return Some(acc);
            }
            if std::env::var_os("OPENAI_API_KEY").is_some_and(|v| !v.is_empty()) {
                return Some(AgentAccount { label: "API key".into(), detail: None });
            }
            None
        }
        AgentKind::Agy => {
            if let Ok(bytes) = std::fs::read(home.join(".gemini/google_accounts.json"))
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && let Some(email) = v["active"].as_str().map(str::trim).filter(|s| !s.is_empty())
            {
                return Some(AgentAccount { label: email.to_string(), detail: None });
            }
            if let Ok(log) = std::fs::read_to_string(home.join(".gemini/antigravity-cli/cli.log"))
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
    }
}

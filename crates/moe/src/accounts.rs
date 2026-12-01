//! Reads the currently signed-in account metadata for each supported agent CLI
//! (Claude Code, Codex, Antigravity) from local non-secret fields for display in Settings.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use moe_acp::AgentKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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

    /// Whether Moe supports creating additional isolated profiles for `agent`.
    pub fn supports_profiles(agent: AgentKind) -> bool {
        matches!(agent, AgentKind::Claude | AgentKind::Codex | AgentKind::Agy)
    }

    /// Environment variables to inject when spawning a holder or CLI for this profile.
    pub fn extra_env(&self) -> Vec<(String, String)> {
        match self.agent_kind() {
            Some(AgentKind::Claude | AgentKind::Codex) => self.env_pair().into_iter().collect(),
            Some(AgentKind::Agy) => {
                if let Some(k) = load_agy_profile_api_key(&self.config_dir) {
                    vec![("GEMINI_API_KEY".into(), k)]
                } else if has_agy_profile_adc(&self.config_dir) {
                    vec![
                        ("AGY_ADC_AUTH".into(), "true".into()),
                        ("GOOGLE_APPLICATION_CREDENTIALS".into(), agy_adc_credentials_path(&self.config_dir).display().to_string()),
                    ]
                } else {
                    vec![]
                }
            }
            None => vec![],
        }
    }

    /// Extra CLI arguments required to isolate this profile when spawning the agent.
    pub fn extra_args(&self) -> Vec<String> {
        match self.agent_kind() {
            Some(AgentKind::Agy) => vec!["--gemini-dir".into(), self.config_dir.display().to_string()],
            _ => vec![],
        }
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

/// Persists a Gemini API key and `"modelProvider": "gemini"` config inside an isolated
/// `--gemini-dir` directory so extra Antigravity profiles run concurrently without touching `~/.gemini`.
pub fn save_agy_profile_api_key(config_dir: &Path, api_key: &str) -> std::io::Result<()> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty API key"));
    }
    let cli_dir = config_dir.join("antigravity-cli");
    std::fs::create_dir_all(&cli_dir)?;
    let settings_path = cli_dir.join("settings.json");
    let mut obj = std::fs::read(&settings_path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    obj.insert("modelProvider".into(), Value::String("gemini".into()));
    let settings_json = serde_json::to_string_pretty(&Value::Object(obj))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    std::fs::write(&settings_path, settings_json)?;

    let key_path = config_dir.join("gemini_key.json");
    let key_json = serde_json::json!({ "api_key": key }).to_string();
    std::fs::write(&key_path, key_json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
    }
    let _ = std::fs::remove_file(agy_adc_credentials_path(config_dir));
    Ok(())
}

/// Path to isolated Google Cloud Application Default Credentials for an Antigravity profile.
pub fn agy_adc_credentials_path(config_dir: &Path) -> PathBuf {
    config_dir.join("application_default_credentials.json")
}

/// Whether this Antigravity `--gemini-dir` profile has an isolated ADC browser login saved.
pub fn has_agy_profile_adc(config_dir: &Path) -> bool {
    agy_adc_credentials_path(config_dir).is_file()
}

/// Opens a browser-based Google Cloud ADC sign-in (`gcloud auth application-default login`)
/// scoped to `CLOUDSDK_CONFIG=<profile.config_dir>` so extra Antigravity accounts can sign in
/// via browser without an API key and without disturbing the main Google OAuth session.
pub fn launch_agy_adc_login(profile: &AgentProfile) -> std::io::Result<()> {
    if profile.agent_kind() != Some(AgentKind::Agy) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not an Antigravity profile"));
    }
    std::fs::create_dir_all(&profile.config_dir)?;
    let _ = std::fs::remove_file(profile.config_dir.join("gemini_key.json"));
    let settings_path = profile.config_dir.join("antigravity-cli/settings.json");
    if let Ok(bytes) = std::fs::read(&settings_path)
        && let Ok(mut v) = serde_json::from_slice::<Value>(&bytes)
        && let Some(obj) = v.as_object_mut()
        && obj.remove("modelProvider").is_some()
        && let Ok(json) = serde_json::to_string_pretty(&v)
    {
        let _ = std::fs::write(&settings_path, json);
    }
    let Some(gcloud_bin) = moe_acp::which("gcloud") else {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "gcloud CLI not found in PATH"));
    };
    let dir = profile.config_dir.display().to_string();
    let exe = gcloud_bin.display().to_string();
    spawn_terminal_command(Some(("CLOUDSDK_CONFIG", &dir)), &exe, &["auth", "application-default", "login"])
}

/// Reads the saved Gemini API key from an isolated Antigravity profile directory.
pub fn load_agy_profile_api_key(config_dir: &Path) -> Option<String> {
    let bytes = std::fs::read(config_dir.join("gemini_key.json")).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    v["api_key"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Masks an API key for display in Settings (`AIzaSy…6789`).
pub fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    let count = trimmed.chars().count();
    if count <= 10 {
        return "••••".into();
    }
    let prefix: String = trimmed.chars().take(6).collect();
    let suffix: String = trimmed.chars().skip(count - 4).collect();
    format!("{prefix}…{suffix}")
}

/// Builds a new unique profile for `agent` under `base_dir` (`<base_dir>/<agent>/<id>`).
pub fn next_profile_in(base_dir: &Path, agent: AgentKind, existing: &[AgentProfile], label: Option<String>) -> Option<AgentProfile> {
    if !AgentProfile::supports_profiles(agent) {
        return None;
    }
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

fn spawn_terminal_command(env: Option<(&str, &str)>, exe: &str, args: &[&str]) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let esc_ps = |s: &str| s.replace('\'', "''");
        let quoted_args = args
            .iter()
            .map(|a| format!("'{}'", esc_ps(a)))
            .collect::<Vec<_>>()
            .join(" ");
        let run = format!("& '{}' {quoted_args}", esc_ps(exe));
        let ps_cmd = match env {
            Some((k, v)) => format!("$env:{k}='{}'; {run}", esc_ps(v)),
            None => run,
        };
        std::process::Command::new("cmd")
            .args(["/C", "start", "Moe Account Login", "powershell", "-NoExit", "-Command", &ps_cmd])
            .spawn()?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        let esc_sq = |s: &str| s.replace('\'', "'\\''");
        let joined_args = args.iter().map(|a| format!("'{}'", esc_sq(a))).collect::<Vec<_>>().join(" ");
        let sh_cmd = match env {
            Some((k, v)) => format!("{k}='{}' '{}' {joined_args}", esc_sq(v), esc_sq(exe)),
            None => format!("'{}' {joined_args}", esc_sq(exe)),
        };
        let apple_cmd = sh_cmd.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("tell application \"Terminal\"\nactivate\ndo script \"{apple_cmd}\"\nend tell");
        std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .spawn()?;
        return Ok(());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let esc_sq = |s: &str| s.replace('\'', "'\\''");
        let joined_args = args.iter().map(|a| format!("'{}'", esc_sq(a))).collect::<Vec<_>>().join(" ");
        let sh_cmd = match env {
            Some((k, v)) => format!("{k}='{}' '{}' {joined_args}", esc_sq(v), esc_sq(exe)),
            None => format!("'{}' {joined_args}", esc_sq(exe)),
        };
        for (term, prefix) in [
            ("x-terminal-emulator", vec!["-e", "sh", "-lc"]),
            ("gnome-terminal", vec!["--", "sh", "-lc"]),
            ("konsole", vec!["-e", "sh", "-lc"]),
            ("alacritty", vec!["-e", "sh", "-lc"]),
            ("kitty", vec!["sh", "-lc"]),
            ("xterm", vec!["-e", "sh", "-lc"]),
        ] {
            if let Some(tbin) = moe_acp::which(term)
                && std::process::Command::new(tbin).args(&prefix).arg(&sh_cmd).spawn().is_ok()
            {
                return Ok(());
            }
        }
        Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no supported terminal emulator found"))
    }
}

/// Opens a native terminal window to run the CLI's interactive login flow inside `profile.config_dir`.
pub fn launch_profile_login(profile: &AgentProfile) -> std::io::Result<()> {
    let _ = std::fs::create_dir_all(&profile.config_dir);
    let Some(kind) = profile.agent_kind() else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "unknown agent"));
    };
    let Some((var, dir)) = profile.env_pair() else {
        return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "agent does not support config dir login"));
    };
    let (bin, login_args): (&str, &[&str]) = match kind {
        AgentKind::Claude => ("claude", &["auth", "login"]),
        AgentKind::Codex => ("codex", &["login"]),
        AgentKind::Agy => return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "agy profiles use API keys")),
    };
    let exe = moe_acp::which(bin).map_or_else(|| bin.to_string(), |p| p.display().to_string());
    spawn_terminal_command(Some((&var, &dir)), &exe, login_args)
}

/// Opens a native terminal running `agy acp --login` so the user can switch their default Google account.
pub fn launch_agy_account_switch() -> std::io::Result<()> {
    let exe = moe_acp::which("agy").map_or_else(|| "agy".to_string(), |p| p.display().to_string());
    spawn_terminal_command(None, &exe, &["acp", "--login"])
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
            if let Some(dir) = config_dir {
                if let Some(key) = load_agy_profile_api_key(dir) {
                    return Some(AgentAccount {
                        label: "Gemini API key".into(),
                        detail: Some(mask_api_key(&key)),
                    });
                }
                if has_agy_profile_adc(dir) {
                    let project = std::fs::read(agy_adc_credentials_path(dir))
                        .ok()
                        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                        .and_then(|v| v["quota_project_id"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string));
                    return Some(AgentAccount { label: "Google ADC".into(), detail: project });
                }
                if let Ok(log) = std::fs::read_to_string(dir.join("antigravity-cli/cli.log"))
                    && let Some(acc) = parse_agy_log_account(&log)
                {
                    return Some(acc);
                }
                return None;
            }
            let home = home_dir()?;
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
        let agy2 = next_profile_in(&base, AgentKind::Agy, &[], None).unwrap();
        assert_eq!(agy2.id, "agy-2");
        assert_eq!(
            agy2.extra_args(),
            vec!["--gemini-dir".to_string(), agy2.config_dir.display().to_string()]
        );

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

    #[test]
    fn agy_profiles_isolate_gemini_dir_and_api_key() {
        let base = std::env::temp_dir().join(format!("moe-agy-prof-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let prof = next_profile_in(&base, AgentKind::Agy, &[], Some("Studio Work".into())).unwrap();
        assert_eq!(prof.id, "agy-2");
        assert_eq!(prof.label, "Studio Work");
        assert!(agent_account_in(AgentKind::Agy, Some(&prof.config_dir)).is_none());

        save_agy_profile_api_key(&prof.config_dir, "AIzaSyTestKey123456789").unwrap();
        let settings: Value = serde_json::from_str(
            &std::fs::read_to_string(prof.config_dir.join("antigravity-cli/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(settings["modelProvider"], "gemini");
        assert_eq!(prof.extra_env(), vec![("GEMINI_API_KEY".into(), "AIzaSyTestKey123456789".into())]);
        assert_eq!(mask_api_key("AIzaSyTestKey123456789"), "AIzaSy…6789");
        let acc = agent_account_in(AgentKind::Agy, Some(&prof.config_dir)).unwrap();
        assert_eq!(acc.display(), "Gemini API key · AIzaSy…6789");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn agy_profiles_support_adc_browser_login_isolation() {
        let base = std::env::temp_dir().join(format!("moe-agy-adc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let prof = next_profile_in(&base, AgentKind::Agy, &[], Some("Cloud Browser".into())).unwrap();
        std::fs::create_dir_all(&prof.config_dir).unwrap();
        let adc_path = agy_adc_credentials_path(&prof.config_dir);
        std::fs::write(&adc_path, r#"{"type":"authorized_user","quota_project_id":"my-gcp-proj"}"#).unwrap();

        assert!(has_agy_profile_adc(&prof.config_dir));
        assert_eq!(
            prof.extra_env(),
            vec![
                ("AGY_ADC_AUTH".into(), "true".into()),
                ("GOOGLE_APPLICATION_CREDENTIALS".into(), adc_path.display().to_string()),
            ]
        );
        let acc = agent_account_in(AgentKind::Agy, Some(&prof.config_dir)).unwrap();
        assert_eq!(acc.display(), "Google ADC · my-gcp-proj");

        // Switching the same profile to API key cleans up the ADC credentials file.
        save_agy_profile_api_key(&prof.config_dir, "AIzaSySwitchKey987654321").unwrap();
        assert!(!has_agy_profile_adc(&prof.config_dir));
        assert_eq!(prof.extra_env(), vec![("GEMINI_API_KEY".into(), "AIzaSySwitchKey987654321".into())]);
        let _ = std::fs::remove_dir_all(&base);
    }
}

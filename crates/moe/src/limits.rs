//! Claude plan usage / rate limits (5-hour session, 7-day weekly, model-scoped, extra usage),
//! matching Claude Desktop's `ccdPlanUsage` (`/api/oauth/usage`) and live `rate_limit_event` stream.

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct LimitWindow {
    /// 0.0..=1.0
    pub utilization: f32,
    /// Unix timestamp in seconds when this window resets, if known.
    pub resets_at: Option<i64>,
    /// Optional status from `rate_limit_event` ("allowed", `allowed_warning`, "rejected").
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanLimits {
    pub subscription: Option<String>,
    pub five_hour: Option<LimitWindow>,
    pub seven_day: Option<LimitWindow>,
    pub seven_day_opus: Option<LimitWindow>,
    pub seven_day_sonnet: Option<LimitWindow>,
    pub extra_used: Option<f64>,
    pub extra_limit: Option<f64>,
    pub extra_currency: Option<String>,
}

impl PlanLimits {
    pub fn is_empty(&self) -> bool {
        self.five_hour.is_none() && self.seven_day.is_none() && self.seven_day_opus.is_none() && self.seven_day_sonnet.is_none()
    }

    /// True when Claude's 5h or 7d quota is near or at the limit (mirrors Claude Code's `near_limit` guard for idle compaction).
    pub fn near_limit(&self) -> bool {
        let hot = |w: Option<&LimitWindow>| {
            w.is_some_and(|w| w.utilization >= 0.90 || w.status.as_deref() == Some("rejected"))
        };
        hot(self.five_hour.as_ref()) || hot(self.seven_day.as_ref())
    }

    /// Merges a live `rate_limit_info` object from Claude Code's `rate_limit_event`.
    pub fn apply_event(&mut self, info: &Value) {
        let Some(kind) = info["rateLimitType"].as_str().or_else(|| info["rate_limit_type"].as_str()) else { return };
        let status = info["status"].as_str().map(str::to_string);
        let resets_at = parse_timestamp(&info["resetsAt"]).or_else(|| parse_timestamp(&info["resets_at"]));
        let util = info["utilization"].as_f64().map(norm_util).or_else(|| {
            (status.as_deref() == Some("rejected")).then_some(1.0)
        });
        let Some(utilization) = util else { return };
        let win = LimitWindow { utilization, resets_at, status };
        match kind {
            "five_hour" => self.five_hour = Some(win),
            "seven_day" => self.seven_day = Some(win),
            "seven_day_opus" => self.seven_day_opus = Some(win),
            "seven_day_sonnet" => self.seven_day_sonnet = Some(win),
            _ => {}
        }
    }
}

fn norm_util(raw: f64) -> f32 {
    let f = if raw > 1.0 { raw / 100.0 } else { raw };
    (f as f32).clamp(0.0, 1.0)
}

fn parse_window(v: &Value) -> Option<LimitWindow> {
    if !v.is_object() {
        return None;
    }
    let utilization = v["utilization"].as_f64().map(norm_util)?;
    let resets_at = parse_timestamp(&v["resets_at"]).or_else(|| parse_timestamp(&v["resetsAt"]));
    let status = v["status"].as_str().map(str::to_string);
    Some(LimitWindow { utilization, resets_at, status })
}

/// Parses unix seconds, unix millis, or an RFC3339 UTC timestamp (`2026-11-30T00:00:00Z` / `+00:00`).
pub fn parse_timestamp(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return Some(if n > 10_000_000_000 { n / 1000 } else { n });
    }
    if let Some(f) = v.as_f64() {
        let n = f as i64;
        return Some(if n > 10_000_000_000 { n / 1000 } else { n });
    }
    let s = v.as_str()?.trim();
    parse_rfc3339_secs(s)
}

/// Minimal RFC3339 parser (`YYYY-MM-DDTHH:MM:SS(.frac)?(Z|±HH:MM)`), no chrono crate needed.
fn parse_rfc3339_secs(s: &str) -> Option<i64> {
    let (date, rest) = s.split_once(['T', 't', ' '])?;
    let mut dp = date.split('-');
    let y: i64 = dp.next()?.parse().ok()?;
    let m: i64 = dp.next()?.parse().ok()?;
    let d: i64 = dp.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let (time_part, tz_offset) = if let Some(t) = rest.strip_suffix(['Z', 'z']) {
        (t, 0_i64)
    } else if let Some(idx) = rest.rfind(['+', '-']) {
        let (t, off) = rest.split_at(idx);
        let sign = if off.starts_with('-') { -1 } else { 1 };
        let (oh, om) = off[1..].split_once(':')?;
        let oh: i64 = oh.parse().ok()?;
        let om: i64 = om.parse().ok()?;
        (t, sign * (oh * 3600 + om * 60))
    } else {
        (rest, 0)
    };
    let time_no_frac = time_part.split('.').next()?;
    let mut tp = time_no_frac.split(':');
    let hh: i64 = tp.next()?.parse().ok()?;
    let mm: i64 = tp.next()?.parse().ok()?;
    let ss: i64 = tp.next().unwrap_or("0").parse().ok()?;
    // Howard Hinnant's civil_from_days inverse (days since 1970-01-01).
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss - tz_offset)
}

pub fn parse_oauth_usage(body: &str, subscription: Option<String>) -> Option<PlanLimits> {
    let v: Value = serde_json::from_str(body).ok()?;
    if !v.is_object() {
        return None;
    }
    let extra = v.get("extra_usage").filter(|e| e["is_enabled"].as_bool().unwrap_or(false));
    let limits = PlanLimits {
        subscription,
        five_hour: parse_window(&v["five_hour"]),
        seven_day: parse_window(&v["seven_day"]),
        seven_day_opus: parse_window(&v["seven_day_opus"]),
        seven_day_sonnet: parse_window(&v["seven_day_sonnet"]),
        extra_used: extra.and_then(|e| e["used_credits"].as_f64()),
        extra_limit: extra.and_then(|e| e["monthly_limit"].as_f64()),
        extra_currency: extra.and_then(|e| e["currency"].as_str().map(str::to_string)),
    };
    (!limits.is_empty()).then_some(limits)
}

/// Human-friendly reset countdown (e.g. `"2h 14m"` / `"3d 4h"` / `"18m"`).
pub fn format_reset_in(resets_at: i64, now_secs: i64) -> Option<String> {
    let diff = resets_at - now_secs;
    if diff <= 0 {
        return None;
    }
    let mins = (diff + 30) / 60;
    if mins < 60 {
        return Some(format!("{}m", mins.max(1)));
    }
    let hours = mins / 60;
    let rem_m = mins % 60;
    if hours < 24 {
        return Some(if rem_m > 0 { format!("{hours}h {rem_m}m") } else { format!("{hours}h") });
    }
    let days = hours / 24;
    let rem_h = hours % 24;
    Some(if rem_h > 0 { format!("{days}d {rem_h}h") } else { format!("{days}d") })
}

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Minimal SHA-256 (FIPS 180-4) used to match Claude Code's `CLAUDE_CONFIG_DIR` Keychain suffix.
#[cfg(any(target_os = "macos", test))]
fn sha256_prefix8(input: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    format!("{:08x}", h[0])
}

/// Keychain service name Claude Code uses for `config_dir` (`None` = default).
#[cfg(any(target_os = "macos", test))]
pub fn claude_keychain_service(config_dir: Option<&std::path::Path>) -> String {
    match config_dir {
        None => "Claude Code-credentials".into(),
        Some(dir) => {
            let s = dir.to_string_lossy();
            format!("Claude Code-credentials-{}", sha256_prefix8(s.as_bytes()))
        }
    }
}

fn read_claude_oauth_in(config_dir: Option<&std::path::Path>) -> Option<(String, Option<String>)> {
    let credentials = || {
        let path = match config_dir {
            Some(dir) => dir.join(".credentials.json"),
            None => moe_db::home_dir().join(".claude/.credentials.json"),
        };
        std::fs::read_to_string(path).ok()
    };
    #[cfg(target_os = "macos")]
    let raw = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", &claude_keychain_service(config_dir), "-w"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .or_else(credentials)?;
    #[cfg(not(target_os = "macos"))]
    let raw = credentials()?;
    let v: Value = serde_json::from_str(raw.trim()).ok()?;
    let oauth = &v["claudeAiOauth"];
    let token = oauth["accessToken"].as_str()?.trim();
    if token.is_empty() {
        return None;
    }
    // Skip clearly expired tokens.
    if let Some(exp) = oauth["expiresAt"].as_i64() {
        let exp_s = if exp > 10_000_000_000 { exp / 1000 } else { exp };
        if exp_s > 0 && exp_s < now_secs() {
            return None;
        }
    }
    let sub = oauth["subscriptionType"].as_str().map(str::to_string);
    Some((token.to_string(), sub))
}

/// Fetches Claude's OAuth plan usage (`/api/oauth/usage`) off the UI thread.
pub fn fetch_claude_limits() -> Option<PlanLimits> {
    fetch_claude_limits_in(None)
}

/// Fetches Claude's OAuth plan usage for a specific `CLAUDE_CONFIG_DIR` (`None` = default).
/// Passes the bearer token via curl stdin (`--config -`) so it never appears in process args.
pub fn fetch_claude_limits_in(config_dir: Option<&std::path::Path>) -> Option<PlanLimits> {
    let (token, sub) = read_claude_oauth_in(config_dir)?;
    #[cfg(unix)]
    let curl = "/usr/bin/curl";
    #[cfg(windows)]
    let curl = "curl.exe";
    let mut cmd = Command::new(curl);
    cmd.args(["--silent", "--show-error", "--fail", "--max-time", "8", "--config", "-", "https://api.anthropic.com/api/oauth/usage"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::platform::configure_background_command(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = writeln!(stdin, "header = \"Authorization: Bearer {token}\"");
        let _ = writeln!(stdin, "header = \"anthropic-beta: oauth-2025-04-20\"");
    }
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        tracing::debug!(code = ?out.status.code(), "claude oauth usage fetch failed");
        return None;
    }
    let body = String::from_utf8(out.stdout).ok()?;
    parse_oauth_usage(&body, sub)
}

/// Parses a Codex `rate_limits` object (`primary` = 5h window, `secondary` = 7d window).
pub fn parse_codex_rate_limits(v: &Value) -> Option<PlanLimits> {
    let parse_win = |w: &Value| -> Option<LimitWindow> {
        let pct = w["used_percent"].as_f64()? as f32;
        Some(LimitWindow {
            utilization: (pct / 100.0).clamp(0.0, 1.0),
            resets_at: w["resets_at"].as_i64(),
            status: None,
        })
    };
    let lim = PlanLimits {
        subscription: v["plan_type"].as_str().map(str::to_string),
        five_hour: v.get("primary").and_then(parse_win),
        seven_day: v.get("secondary").and_then(parse_win),
        ..PlanLimits::default()
    };
    (!lim.is_empty()).then_some(lim)
}

/// Reads the latest Codex `rate_limits` snapshot from `~/.codex/sessions`.
pub fn fetch_codex_limits() -> Option<PlanLimits> {
    fetch_codex_limits_in(None)
}

/// Reads the latest Codex `rate_limits` snapshot from `<config_dir>/sessions` (`None` = `~/.codex/sessions`).
pub fn fetch_codex_limits_in(config_dir: Option<&std::path::Path>) -> Option<PlanLimits> {
    let root = match config_dir {
        Some(dir) => dir.join("sessions"),
        None => moe_db::home_dir().join(".codex/sessions"),
    };
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl")
                && let Ok(meta) = entry.metadata()
                && let Ok(mtime) = meta.modified()
            {
                files.push((mtime, path));
            }
        }
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, path) in files.into_iter().take(5) {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for line in text.lines().rev() {
            if !line.contains("rate_limits") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            let rl = v["payload"].get("rate_limits").or_else(|| v.get("rate_limits"));
            if let Some(lim) = rl.and_then(parse_codex_rate_limits) {
                return Some(lim);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_oauth_usage_and_live_events() {
        let body = r#"{
            "five_hour": {"utilization": 42.5, "resets_at": "2026-11-30T03:00:00Z"},
            "seven_day": {"utilization": 18.0, "resets_at": "2026-12-05T12:00:00+00:00"},
            "seven_day_opus": null
        }"#;
        let mut lim = parse_oauth_usage(body, Some("max".into())).unwrap();
        assert_eq!(lim.subscription.as_deref(), Some("max"));
        assert!((lim.five_hour.as_ref().unwrap().utilization - 0.425).abs() < 1e-4);
        assert!((lim.seven_day.as_ref().unwrap().utilization - 0.18).abs() < 1e-4);
        assert!(lim.five_hour.as_ref().unwrap().resets_at.is_some());

        lim.apply_event(&json!({"rateLimitType": "five_hour", "status": "allowed_warning", "utilization": 0.85, "resetsAt": 1_796_000_000}));
        assert!((lim.five_hour.as_ref().unwrap().utilization - 0.85).abs() < 1e-4);
        assert_eq!(lim.five_hour.as_ref().unwrap().resets_at, Some(1_796_000_000));
    }

    #[test]
    fn formats_reset_countdowns() {
        assert_eq!(format_reset_in(1000, 1000), None);
        assert_eq!(format_reset_in(1000 + 45 * 60, 1000).as_deref(), Some("45m"));
        assert_eq!(format_reset_in(1000 + 2 * 3600 + 15 * 60, 1000).as_deref(), Some("2h 15m"));
        assert_eq!(format_reset_in(1000 + 3 * 86_400 + 4 * 3600, 1000).as_deref(), Some("3d 4h"));
    }

    #[test]
    fn parses_codex_rate_limits_payload() {
        let v = json!({
            "plan_type": "plus",
            "primary": {"used_percent": 2.0, "window_minutes": 300, "resets_at": 1_796_064_873},
            "secondary": {"used_percent": 16.0, "window_minutes": 10080, "resets_at": 1_796_576_223}
        });
        let lim = parse_codex_rate_limits(&v).unwrap();
        assert_eq!(lim.subscription.as_deref(), Some("plus"));
        assert!((lim.five_hour.as_ref().unwrap().utilization - 0.02).abs() < 1e-4);
        assert!((lim.seven_day.as_ref().unwrap().utilization - 0.16).abs() < 1e-4);
        assert_eq!(lim.five_hour.as_ref().unwrap().resets_at, Some(1_796_064_873));
    }

    #[test]
    fn claude_keychain_service_hashes_custom_config_dir() {
        assert_eq!(sha256_prefix8(b"abc"), "ba7816bf");
        assert_eq!(claude_keychain_service(None), "Claude Code-credentials");
        let custom = claude_keychain_service(Some(std::path::Path::new("/tmp/claude-work")));
        assert!(custom.starts_with("Claude Code-credentials-"));
        assert_eq!(custom.len(), "Claude Code-credentials-".len() + 8);
    }
}

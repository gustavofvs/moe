//! GitHub check waits run by Moe, without spending an agent turn on each poll.

use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const LIMIT: usize = 16;
pub const INTERVAL: Duration = Duration::from_secs(30);
const MAX_AGE: i64 = 24 * 60 * 60;
const SETTING: &str = "github_check_watches";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Watch {
    pub id: String,
    pub session: String,
    pub repo: String,
    pub pr: u64,
    pub on_finish: String,
    pub started: i64,
    pub errors: u8,
    pub result: Option<String>,
}

impl Watch {
    pub fn new(session: String, repo: &str, pr: u64, on_finish: &str) -> Result<Self, String> {
        let parts: Vec<_> = repo.split('/').collect();
        if parts.len() != 2 || parts.iter().any(|p| p.is_empty() || p.len() > 100 || p.starts_with('-') || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))) {
            return Err("repo must be owner/repository on GitHub".into());
        }
        if pr == 0 || pr > i64::MAX as u64 {
            return Err("pr must be a positive pull request number".into());
        }
        if on_finish.chars().count() > 1000 {
            return Err("on_finish must be at most 1000 characters".into());
        }
        Ok(Self { id: crate::store::new_key(), session, repo: repo.into(), pr, on_finish: on_finish.into(), started: moe_db::now(), errors: 0, result: None })
    }

    pub fn apply(&mut self, outcome: Result<Option<String>, String>) {
        if self.result.is_some() { return; }
        match outcome {
            Ok(result) => { self.errors = 0; self.result = result; }
            Err(error) => {
                self.errors = self.errors.saturating_add(1);
                if self.errors >= 3 {
                    self.result = Some(format!("Monitoring stopped after 3 failed queries: {}", short(&error, 500)));
                }
            }
        }
    }

    pub fn message(&self) -> String {
        format!("[moe] GitHub checks monitor {}: {}#{}\n{}\n{}", self.id, self.repo, self.pr, self.result.as_deref().unwrap_or_default(), self.on_finish)
    }
}

pub fn load() -> Vec<Watch> {
    crate::store::with("load check monitors", |db| db.setting(SETTING)).flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(watches: &[Watch]) -> Result<(), String> {
    let text = serde_json::to_string(watches).map_err(|e| e.to_string())?;
    crate::store::with("save check monitors", |db| db.set_setting(SETTING, &text)).ok_or_else(|| "could not save check monitors".into())
}

pub fn probe(watch: &Watch) -> Result<Option<String>, String> {
    if moe_db::now().saturating_sub(watch.started) >= MAX_AGE {
        return Ok(Some("Monitoring expired after 24 hours. Checks were not confirmed successful.".into()));
    }
    let gh = moe_acp::which("gh").ok_or("gh is not installed; install and authenticate GitHub CLI")?;
    let mut command = Command::new(gh);
    command.args(["pr", "view", &watch.pr.to_string(), "--repo", &watch.repo, "--json", "headRefOid,state,url,statusCheckRollup"])
        .env("GH_PROMPT_DISABLED", "1").env("GH_PAGER", "cat");
    let (status, stdout, stderr) = crate::platform::run_in_process_group(command, "GitHub check monitor", Duration::from_secs(20))?;
    if !status.success() { return Err(short(&stderr, 500)); }
    let value = serde_json::from_str(&stdout).map_err(|e| format!("GitHub returned invalid JSON: {e}"))?;
    snapshot(&value)
}

fn short(s: &str, n: usize) -> String { s.chars().take(n).collect() }

fn snapshot(pr: &Value) -> Result<Option<String>, String> {
    let head = pr["headRefOid"].as_str().filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())).ok_or("GitHub returned no valid head SHA")?;
    let state = pr["state"].as_str().ok_or("GitHub returned no PR state")?;
    let link = pr["url"].as_str().unwrap_or_default();
    if state == "CLOSED" || state == "MERGED" {
        return Ok(Some(format!("PR is {state}. Head: {head}. {link}")));
    }
    if state != "OPEN" { return Err(format!("Unknown PR state: {state}")); }
    let checks = pr["statusCheckRollup"].as_array().ok_or("GitHub returned no check list")?;
    if checks.is_empty() { return Ok(None); }
    let mut pending = false;
    let mut failed = vec![];
    for check in checks {
        let conclusion = if check["status"].as_str() == Some("COMPLETED") {
            check["conclusion"].as_str().unwrap_or_default()
        } else if let Some(state) = check["state"].as_str() { state }
        else { pending = true; continue };
        match conclusion {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => {}
            "FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" | "STALE" => {
                let name = check["name"].as_str().or(check["context"].as_str()).unwrap_or("check");
                failed.push(format!("{:?}: {conclusion}", short(name, 160)));
            }
            "PENDING" | "EXPECTED" | "" => pending = true,
            other => return Err(format!("Unknown check conclusion: {other}")),
        }
    }
    if !failed.is_empty() {
        return Ok(Some(format!("Checks failed: {}. Head: {head}. {link}", failed.into_iter().take(16).collect::<Vec<_>>().join("; "))));
    }
    Ok((!pending).then(|| format!("All {} checks passed (success, neutral or skipped). Head: {head}. {link}", checks.len())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pr(checks: Value) -> Value {
        json!({"state":"OPEN", "headRefOid":"1234567890123456789012345678901234567890", "url":"https://github.com/o/r/pull/1", "statusCheckRollup":checks})
    }

    #[test]
    fn waits_for_every_check_and_never_calls_an_empty_list_successful() {
        assert_eq!(snapshot(&pr(json!([]))).unwrap(), None);
        assert_eq!(snapshot(&pr(json!([{"status":"COMPLETED","conclusion":"SUCCESS"},{"status":"IN_PROGRESS"}]))).unwrap(), None);
        let done = snapshot(&pr(json!([{"status":"COMPLETED","conclusion":"SUCCESS"},{"state":"SUCCESS"}]))).unwrap().unwrap();
        assert!(done.contains("All 2 checks passed"));
        assert!(done.contains("1234567890123456789012345678901234567890"));
    }

    #[test]
    fn failures_wake_the_agent_even_while_other_checks_are_pending() {
        for conclusion in ["FAILURE", "CANCELLED", "ACTION_REQUIRED", "TIMED_OUT"] {
            let result = snapshot(&pr(json!([{"name":"Windows","status":"COMPLETED","conclusion":conclusion},{"status":"QUEUED"}]))).unwrap().unwrap();
            assert!(result.contains("Checks failed"));
            assert!(result.contains(conclusion));
        }
        let mut closed = pr(json!([]));
        closed["state"] = json!("CLOSED");
        assert!(snapshot(&closed).unwrap().unwrap().contains("CLOSED"));
        assert!(snapshot(&json!({})).is_err());
    }

    #[test]
    fn validates_inputs_retries_transient_errors_and_preserves_the_wait_on_restart() {
        assert!(Watch::new("key".into(), "--repo", 1, "").is_err());
        assert!(Watch::new("key".into(), "o/r", 0, "").is_err());
        let mut watch = Watch::new("stable-key".into(), "o/r", 1, "Finish review").unwrap();
        watch.apply(Err("offline".into()));
        watch.apply(Err("offline".into()));
        assert!(watch.result.is_none());
        let mut restored: Watch = serde_json::from_str(&serde_json::to_string(&watch).unwrap()).unwrap();
        restored.apply(Ok(None));
        assert_eq!(restored.errors, 0);
        for _ in 0..3 { restored.apply(Err("offline".into())); }
        assert!(restored.result.is_some());
        restored.apply(Ok(None));
        assert!(restored.result.is_some());
        assert!(restored.message().contains("Finish review"));
        assert_eq!(restored.session, "stable-key");
        assert_eq!(restored.id, watch.id);
    }
}

//! Sessions on disk: one JSON file per session in ~/Library/Application Support/Moe/sessions,
//! written after each turn and on renames/archives, read back at launch.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use moe_acp::AgentKind;
use moe_core::{Level, Transcript};
use serde_json::{Value, json};

use crate::session::Session;
use crate::settings::data_dir;

fn dir() -> PathBuf {
    data_dir().join("sessions")
}

/// A unique, sortable file key for a new session.
pub fn new_key() -> String {
    let n = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{n:x}")
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn save(s: &Session, parent_key: Option<&str>) {
    let v = json!({
        "key": s.key, "agent": s.agent.code(), "cwd": s.cwd, "title": s.title, "level": s.level,
        "model": s.model, "effort": s.effort, "branch": s.branch_name, "parent": parent_key,
        "archived": s.archived, "perm_mode": s.perm_mode, "last_activity": secs(s.last_activity), "transcript": s.t,
    });
    let path = dir().join(format!("{}.json", s.key));
    let r = std::fs::create_dir_all(dir()).and_then(|()| std::fs::write(&path, serde_json::to_vec(&v).unwrap_or_default()));
    match r {
        Ok(()) => tracing::debug!(key = %s.key, "session saved"),
        Err(e) => tracing::warn!(key = %s.key, error = %e, "session not saved"),
    }
}

pub fn delete(key: &str) {
    if let Err(e) = std::fs::remove_file(dir().join(format!("{key}.json"))) {
        tracing::warn!(key, error = %e, "session file not removed");
    }
}

/// Saved sessions, oldest first, with ids from `next_id` on. Parents are linked by key.
pub fn load_all(mut next_id: impl FnMut() -> u64) -> Vec<Session> {
    let Ok(rd) = std::fs::read_dir(dir()) else { return vec![] };
    let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    files.sort();
    let mut out: Vec<(Session, Option<String>)> = vec![];
    for f in files {
        let parsed = std::fs::read(&f).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()));
        let v = match parsed {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(file = %f.display(), error = %e, "session file unreadable; skipped");
                continue;
            }
        };
        let Some(agent) = v["agent"].as_str().and_then(AgentKind::from_code) else { continue };
        let cwd = PathBuf::from(v["cwd"].as_str().unwrap_or_default());
        let level: Level = serde_json::from_value(v["level"].clone()).unwrap_or_default();
        let mut s = Session::new(next_id(), agent, cwd, level);
        s.key = v["key"].as_str().unwrap_or_default().to_string();
        s.title = v["title"].as_str().unwrap_or_default().to_string();
        s.model = v["model"].as_str().map(str::to_string);
        s.effort = v["effort"].as_str().map(str::to_string);
        s.branch_name = v["branch"].as_str().map(str::to_string).or_else(|| crate::session::git_branch(&s.cwd));
        s.archived = v["archived"].as_bool().unwrap_or(false);
        if let Some(m) = v["perm_mode"].as_str() {
            s.perm_mode = m.to_string();
        }
        s.last_activity = UNIX_EPOCH + std::time::Duration::from_secs(v["last_activity"].as_u64().unwrap_or(0));
        match serde_json::from_value::<Transcript>(v["transcript"].clone()) {
            Ok(mut t) => {
                // A prompt left unanswered belonged to a process that is gone; nothing could answer it.
                t.items.retain(|it| !matches!(it, moe_core::Item::Permission(p) if p.answer.is_none()));
                s.t = t;
            }
            Err(e) => tracing::warn!(key = %s.key, error = %e, "transcript unreadable; session kept without history"),
        }
        let parent = v["parent"].as_str().map(str::to_string);
        out.push((s, parent));
    }
    let keys: Vec<(String, u64)> = out.iter().map(|(s, _)| (s.key.clone(), s.id)).collect();
    tracing::info!(count = out.len(), "sessions loaded");
    out.into_iter()
        .map(|(mut s, parent)| {
            s.parent = parent.and_then(|p| keys.iter().find(|(k, _)| *k == p).map(|(_, id)| *id));
            s
        })
        .collect()
}

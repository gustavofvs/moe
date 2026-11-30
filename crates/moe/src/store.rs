//! Sessions in SQLite (moe-db), the single source of truth. The JSON files of earlier
//! versions (one per session in ~/Library/Application Support/Moe/sessions) are
//! imported once on first launch and left on disk.

use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use moe_acp::AgentKind;
use moe_core::{Level, Transcript};
use moe_db::{Db, SessionRow};
use serde_json::Value;

use crate::session::Session;
use crate::settings::data_dir;

static DB: LazyLock<Mutex<Option<Db>>> = LazyLock::new(|| {
    Mutex::new(match Db::open_default() {
        Ok(db) => Some(db),
        Err(e) => {
            tracing::error!(error = %e, "database unavailable; nothing will be saved");
            None
        }
    })
});

/// Runs `f` on the app's connection; logs and returns None on failure.
pub fn with<T>(what: &str, f: impl FnOnce(&mut Db) -> moe_db::Result<T>) -> Option<T> {
    let mut g = DB.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let db = g.as_mut()?;
    match f(db) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::warn!(what, error = %e, "database operation failed");
            None
        }
    }
}

/// A unique, sortable key for a new session.
pub fn new_key() -> String {
    let n = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{n:x}")
}

fn secs(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

pub fn save(s: &Session, parent_key: Option<&str>) {
    let Some(row) = row_of(s, parent_key) else {
        tracing::warn!(key = %s.key, "transcript was unreadable at load; not saving this session so the stored row is kept");
        return;
    };
    if with("save session", |db| db.save_session(&row)).is_some() {
        tracing::debug!(key = %s.key, "session saved");
    }
}

/// The row to store; None for a session whose saved transcript could not be read.
fn row_of(s: &Session, parent_key: Option<&str>) -> Option<SessionRow> {
    if s.transcript_unreadable {
        return None;
    }
    Some(SessionRow {
        key: s.key.clone(),
        agent: s.agent.code().into(),
        cwd: s.cwd.display().to_string(),
        title: s.title.clone(),
        level: Some(s.level.code().into()),
        model: s.model.clone(),
        effort: s.effort.clone(),
        branch: s.branch_name.clone(),
        parent: parent_key.map(str::to_string),
        archived: s.archived,
        perm_mode: s.perm_mode.clone(),
        last_activity: secs(s.last_activity),
        role: s.role.clone(),
        card_id: s.card_id,
        worktree: s.worktree.as_ref().map(|w| w.display().to_string()),
        acp_id: s.acp_id.clone(),
        // Saved together with the transcript: a reattach replays exactly what came after.
        last_seq: s.last_seq as i64,
        profile_id: s.profile_id.clone(),
        transcript: serde_json::to_string(&s.t).unwrap_or_else(|_| "{}".into()),
    })
}

pub fn delete(key: &str) {
    with("delete session", |db| db.delete_session(key));
}

/// The sidebar order, first to last.
pub fn set_order(keys: &[String]) {
    with("session order", |db| db.set_order(keys));
}

/// Earlier versions' JSON session files → rows (once).
fn import_json() {
    if with("import flag", |db| db.setting("imported_json")).flatten().is_some() {
        return;
    }
    let dir = data_dir().join("sessions");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect()).unwrap_or_default();
    files.sort();
    let mut n = 0;
    for f in files {
        let v = match std::fs::read(&f).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string())) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(file = %f.display(), error = %e, "old session file unreadable; not imported");
                continue;
            }
        };
        let s = |k: &str| v[k].as_str().map(str::to_string);
        let level: Level = serde_json::from_value(v["level"].clone()).unwrap_or_default();
        let row = SessionRow {
            key: s("key").unwrap_or_default(),
            agent: s("agent").unwrap_or_default(),
            cwd: s("cwd").unwrap_or_default(),
            title: s("title").unwrap_or_default(),
            level: Some(level.code().into()),
            model: s("model"),
            effort: s("effort"),
            branch: s("branch"),
            parent: s("parent"),
            archived: v["archived"].as_bool().unwrap_or(false),
            perm_mode: s("perm_mode").unwrap_or_else(|| "default".into()),
            last_activity: v["last_activity"].as_i64().unwrap_or(0),
            role: "chat".into(),
            transcript: v["transcript"].to_string(),
            ..Default::default()
        };
        if !row.key.is_empty() && with("import session", |db| db.save_session(&row)).is_some() {
            n += 1;
        }
    }
    with("import flag", |db| db.set_setting("imported_json", "1"));
    tracing::info!(count = n, from = %dir.display(), "old JSON sessions imported into SQLite");
}

/// Saved sessions in sidebar order, with ids from `next_id` on. Parents are linked by key.
pub fn load_all(mut next_id: impl FnMut() -> u64) -> Vec<Session> {
    import_json();
    let rows = with("load sessions", |db| db.sessions()).unwrap_or_default();
    let mut out: Vec<(Session, Option<String>)> = vec![];
    for r in rows {
        let Some(agent) = AgentKind::from_code(&r.agent) else { continue };
        let level = r.level.as_deref().and_then(|l| Level::ALL.into_iter().find(|x| x.code() == l)).unwrap_or_default();
        let mut s = Session::new(next_id(), agent, PathBuf::from(&r.cwd), level);
        s.key = r.key;
        s.title = r.title;
        s.model = r.model;
        s.effort = r.effort;
        s.branch_name = r.branch.or_else(|| crate::session::git_branch(&s.cwd));
        s.archived = r.archived;
        s.perm_mode = r.perm_mode;
        s.role = r.role;
        s.card_id = r.card_id;
        s.worktree = r.worktree.map(PathBuf::from);
        s.acp_id = r.acp_id;
        s.last_seq = r.last_seq.max(0) as u64;
        s.profile_id = r.profile_id;
        s.last_activity = UNIX_EPOCH + std::time::Duration::from_secs(r.last_activity.max(0) as u64);
        match serde_json::from_str::<Transcript>(&r.transcript) {
            Ok(mut t) => {
                // An unanswered prompt can still be answered when its agent lives on under its
                // holder; otherwise its process is gone and nothing could answer it.
                if !moe_acp::hold::alive(&s.key) {
                    t.items.retain(|it| !matches!(it, moe_core::Item::Permission(p) if p.answer.is_none()));
                }
                // Saved before Moe marked its own messages: recognize them by their opening.
                for it in &mut t.items {
                    if let moe_core::Item::User { text, system: system @ None, .. } = it {
                        *system = if text.starts_with("You are Moe's orchestrator") {
                            Some("orchestrator".into())
                        } else if text.starts_with("You are a Moe worker") {
                            Some("worker".into())
                        } else if text.starts_with("[moe] ") {
                            Some("note".into())
                        } else {
                            None
                        };
                    }
                }
                s.t = t;
            }
            Err(e) => {
                match backup_unreadable_transcript(&data_dir().join("corrupt-transcripts"), &s.key, &r.transcript) {
                    Ok(path) => {
                        tracing::error!(key = %s.key, error = %e, backup = %path.display(), "transcript unreadable; backed up original and continuing so new turns are saved");
                    }
                    Err(be) => {
                        tracing::error!(key = %s.key, error = %e, backup_error = %be, "transcript unreadable and backup failed; session kept without history and never saved over the stored row");
                        s.transcript_unreadable = true;
                    }
                }
            }
        }
        out.push((s, r.parent));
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

/// Saves a copy of an unreadable transcript so the original data is never lost, allowing the
/// session to continue saving new turns normally.
fn backup_unreadable_transcript(dir: &std::path::Path, key: &str, raw: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let safe_key: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let ts = secs(SystemTime::now());
    let path = dir.join(format!("{safe_key}-{ts}.json"));
    std::fs::write(&path, raw)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_with_an_unreadable_transcript_is_never_saved() {
        let mut s = Session::new(1, AgentKind::Claude, PathBuf::from("/tmp"), Level::default());
        assert!(row_of(&s, None).is_some());
        s.transcript_unreadable = true;
        assert!(row_of(&s, None).is_none(), "saving would write {{}} over the real transcript");
    }

    #[test]
    fn unreadable_transcript_backup_preserves_original_and_allows_new_turns() {
        let dir = std::env::temp_dir().join(format!("moe-corrupt-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let raw = r#"{"items": [broken json"#;
        let path = backup_unreadable_transcript(&dir, "abc/123", raw).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        let mut s = Session::new(1, AgentKind::Claude, PathBuf::from("/tmp"), Level::default());
        s.t.items.push(moe_core::Item::User { text: "new turn".into(), images: vec![], at: 0, system: None });
        let row = row_of(&s, None).expect("backed-up session saves new turns");
        assert!(row.transcript.contains("new turn"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

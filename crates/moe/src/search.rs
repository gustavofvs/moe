//! Conversation search helpers (card #68):
//! - Sidebar filter by title, branch, and transcript content
//! - In-chat `⌘F` match indexing across virtualized `transcript_rows`
//! - Global search across all loaded/archived sessions with context snippets

use moe_core::Item;

use crate::session::Session;

/// One matching session returned by global/sidebar search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionHit {
    pub sid: u64,
    pub title: String,
    pub snippet: Option<String>,
    pub archived: bool,
    pub match_count: usize,
}

/// Extracts searchable plain text from a transcript item.
pub fn item_text(it: &Item) -> Option<String> {
    match it {
        Item::User { text, system: None, .. } | Item::Agent { text, .. } | Item::Thought { text } | Item::Error { text } => {
            (!text.is_empty()).then(|| text.clone())
        }
        Item::Tool(t) => {
            let mut parts = vec![t.title.as_str()];
            if let Some(cmd) = t.command.as_deref() {
                parts.push(cmd);
            }
            if !t.output.is_empty() {
                parts.push(t.output.as_str());
            }
            let joined = parts.join("\n");
            (!joined.is_empty()).then_some(joined)
        }
        _ => None,
    }
}

/// Returns the indices into `rows` (from `transcript_rows`) that contain `query` (case-insensitive).
pub fn matching_rows(items: &[Item], rows: &[(usize, usize)], query: &str) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    rows.iter()
        .enumerate()
        .filter_map(|(row_idx, &(start, end))| {
            let hit = items
                .get(start..end)
                .into_iter()
                .flatten()
                .filter_map(item_text)
                .any(|txt| txt.to_lowercase().contains(&q));
            hit.then_some(row_idx)
        })
        .collect()
}

/// Extracts a compact single-line snippet around the first case-insensitive match of `query`.
pub fn snippet(text: &str, query: &str, radius: usize) -> Option<String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    let byte_pos = lower.find(&q)?;
    let char_pos = lower[..byte_pos].chars().count();
    let chars: Vec<char> = text.chars().collect();
    let start = char_pos.saturating_sub(radius);
    let end = (char_pos + q.chars().count() + radius).min(chars.len());
    let slice: String = chars[start..end]
        .iter()
        .map(|&c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();
    let trimmed = slice.trim();
    let prefix = if start > 0 { "…" } else { "" };
    let suffix = if end < chars.len() { "…" } else { "" };
    Some(format!("{prefix}{trimmed}{suffix}"))
}

/// Searches all sessions (active + archived) by title, branch, folder, and message content.
pub fn search_sessions(sessions: &[Session], query: &str, limit: usize) -> Vec<SessionHit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    let mut hits = vec![];
    for s in sessions {
        if s.role == "side" {
            continue;
        }
        let title = s.display_title().to_string();
        let title_hit = title.to_lowercase().contains(&q)
            || s.branch_name.as_deref().is_some_and(|b| b.to_lowercase().contains(&q))
            || s.folder().to_lowercase().contains(&q);
        let mut match_count = 0usize;
        let mut first_snip: Option<String> = None;
        for it in &s.t.items {
            if let Some(txt) = item_text(it)
                && txt.to_lowercase().contains(&q)
            {
                match_count += 1;
                if first_snip.is_none() {
                    first_snip = snippet(&txt, &q, 32);
                }
            }
        }
        if title_hit || match_count > 0 {
            hits.push(SessionHit {
                sid: s.id,
                title,
                snippet: first_snip,
                archived: s.archived,
                match_count,
            });
            if hits.len() >= limit {
                break;
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use moe_acp::AgentKind;
    use moe_core::Level;

    use super::*;

    #[test]
    fn matching_rows_finds_case_insensitive_hits_and_snippets() {
        let items = vec![
            Item::User { text: "Hello World".into(), images: vec![], at: 0, system: None },
            Item::Agent { text: "Here is the SQLite query for FTS5 search".into(), images: vec![] },
            Item::User { text: "Thanks!".into(), images: vec![], at: 0, system: None },
        ];
        let rows = vec![(0, 1), (1, 2), (2, 3)];
        assert_eq!(matching_rows(&items, &rows, "sqlite"), vec![1]);
        assert_eq!(matching_rows(&items, &rows, ""), Vec::<usize>::new());
        let sn = snippet("prefix text SQLite query suffix", "sqlite", 8).unwrap();
        assert!(sn.contains("SQLite"));
    }

    #[test]
    fn search_sessions_matches_title_and_transcript_content() {
        let mut s1 = Session::new(1, AgentKind::Claude, PathBuf::from("/tmp/app"), Level::default());
        s1.title = "Fix auth bug".into();
        let mut s2 = Session::new(2, AgentKind::Codex, PathBuf::from("/tmp/app"), Level::default());
        s2.title = "Refactor parser".into();
        s2.t.items.push(Item::Agent { text: "Updated OAuth token refresh".into(), images: vec![] });
        s2.archived = true;

        let hits = search_sessions(&[s1, s2], "oauth", 20);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].sid, 2);
        assert!(hits[0].archived);
        assert!(hits[0].snippet.as_deref().unwrap().contains("OAuth"));
    }
}

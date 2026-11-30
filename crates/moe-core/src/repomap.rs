//! Lightweight, pure-Rust symbol map of a project (Rust, TS/JS, Python, Go, SQL).
//! Built on demand from `mention::list`-filtered paths and capped in length so prompts
//! and dialogs stay bounded.

use std::collections::HashSet;
use std::path::Path;

const MAX_FILE_BYTES: u64 = 128 * 1024;
const MAX_SYMBOLS_PER_FILE: usize = 24;
const MAX_SIG_CHARS: usize = 100;

/// Truncates `s` cleanly on a UTF-8 char boundary.
fn clip(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in s.chars().take(max_chars) {
        out.push(ch);
    }
    if out.len() < s.len() {
        out.push('…');
    }
    out
}

fn clean_sig(line: &str) -> String {
    let mut s = line.trim();
    if let Some((before, _)) = s.split_once('{') {
        s = before.trim();
    }
    if let Some(stripped) = s.strip_suffix(':') {
        s = stripped.trim();
    }
    let collapsed: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&collapsed, MAX_SIG_CHARS)
}

fn is_ignored_path(rel: &str) -> bool {
    if rel.ends_with('/') {
        return true;
    }
    let lower = rel.to_ascii_lowercase();
    let name = lower.rsplit(['/', '\\']).next().unwrap_or(&lower);
    if matches!(
        name,
        "cargo.lock" | "package-lock.json" | "bun.lock" | "bun.lockb" | "yarn.lock" | "pnpm-lock.yaml"
    ) || name.ends_with(".min.js")
        || name.ends_with(".min.css")
    {
        return true;
    }
    !matches!(
        Path::new(name).extension().and_then(|e| e.to_str()),
        Some("rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "sql")
    )
}

/// Extracts top-level / exported symbol declarations from a source file.
pub fn extract_symbols(rel_path: &str, content: &str) -> Vec<String> {
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for raw in content.lines() {
        let trimmed = raw.trim_start();
        let unindented = raw.len() == trimmed.len();
        let hit = match ext.as_str() {
            "rs" => [
                "pub fn ",
                "pub async fn ",
                "pub unsafe fn ",
                "pub(crate) fn ",
                "pub(crate) async fn ",
                "pub struct ",
                "pub enum ",
                "pub trait ",
                "pub type ",
                "pub mod ",
            ]
            .iter()
            .any(|p| trimmed.starts_with(p)),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => [
                "export function ",
                "export async function ",
                "export class ",
                "export interface ",
                "export type ",
                "export const ",
                "export enum ",
                "export default function ",
                "export default class ",
            ]
            .iter()
            .any(|p| trimmed.starts_with(p)),
            "py" => unindented && ["def ", "async def ", "class "].iter().any(|p| trimmed.starts_with(p)),
            "go" => unindented && (trimmed.starts_with("func ") || trimmed.starts_with("type ")),
            "sql" => {
                let low = trimmed.to_ascii_lowercase();
                low.starts_with("create table ")
                    || low.starts_with("create unique index ")
                    || low.starts_with("create index ")
            }
            _ => false,
        };
        if !hit {
            continue;
        }
        let sig = clean_sig(trimmed);
        if !sig.is_empty() && seen.insert(sig.clone()) {
            out.push(sig);
            if out.len() >= MAX_SYMBOLS_PER_FILE {
                break;
            }
        }
    }
    out
}

/// Builds a compact symbol map from `files` relative to `root`, capped at `max_chars`.
pub fn build_map(root: &Path, files: &[String], max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut sorted: Vec<&String> = files.iter().filter(|f| !is_ignored_path(f)).collect();
    sorted.sort();

    let mut out = String::new();
    let mut truncated = false;

    for rel in sorted {
        let full = root.join(rel);
        let Ok(meta) = std::fs::metadata(&full) else { continue };
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&full) else { continue };
        let syms = extract_symbols(rel, &text);
        if syms.is_empty() {
            continue;
        }
        let mut section = format!("{rel}\n");
        for sym in syms {
            section.push_str("  - ");
            section.push_str(&sym);
            section.push('\n');
        }
        if out.len() + section.len() > max_chars {
            truncated = true;
            break;
        }
        out.push_str(&section);
    }

    if truncated && !out.is_empty() {
        out.push_str("… (truncated)\n");
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_symbols_across_languages() {
        let rs = "fn priv() {}\npub struct User {\n    id: i64,\n}\npub(crate) async fn load_user(id: i64) -> Option<User> {\n    None\n}\n";
        assert_eq!(extract_symbols("src/lib.rs", rs), ["pub struct User", "pub(crate) async fn load_user(id: i64) -> Option<User>"]);

        let ts = "const local = 1;\nexport interface Config {\n  port: number;\n}\nexport async function startServer(c: Config) {\n}\n";
        assert_eq!(extract_symbols("src/server.ts", ts), ["export interface Config", "export async function startServer(c: Config)"]);

        let py = "class Worker:\n    def inner(self):\n        pass\n\nasync def run_job(x):\n    pass\n";
        assert_eq!(extract_symbols("worker.py", py), ["class Worker", "async def run_job(x)"]);

        let go = "func helper() {}\ntype Server struct {\n}\n";
        assert_eq!(extract_symbols("main.go", go), ["func helper()", "type Server struct"]);

        let sql = "CREATE TABLE IF NOT EXISTS cards(id INT);\nCREATE INDEX idx_cards ON cards(id);\n";
        assert_eq!(extract_symbols("schema.sql", sql), ["CREATE TABLE IF NOT EXISTS cards(id INT);", "CREATE INDEX idx_cards ON cards(id);"]);
    }

    #[test]
    fn build_map_respects_filters_and_max_chars() {
        let dir = std::env::temp_dir().join(format!("moe-repomap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "pub fn alpha() {}\npub fn beta() {}\n").unwrap();
        std::fs::write(dir.join("src/b.ts"), "export function gamma() {}\n").unwrap();
        std::fs::write(dir.join("Cargo.lock"), "pub fn ignored() {}\n").unwrap();

        let files = vec![
            "src/".into(),
            "Cargo.lock".into(),
            "src/b.ts".into(),
            "src/a.rs".into(),
        ];
        let full = build_map(&dir, &files, 4000);
        assert!(full.contains("src/a.rs\n  - pub fn alpha()\n  - pub fn beta()"));
        assert!(full.contains("src/b.ts\n  - export function gamma()"));
        assert!(!full.contains("Cargo.lock"));

        let cut = build_map(&dir, &files, 55);
        assert!(cut.contains("src/a.rs"));
        assert!(cut.contains("truncated"));
        assert!(!cut.contains("src/b.ts"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

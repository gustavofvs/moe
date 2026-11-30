//! Persistent project memory in `.moe/memory.md` (conventions, learned fixes, rules).

use std::io;
use std::path::{Path, PathBuf};

/// Cap injected memory so prompts stay fast and focused.
pub const MAX_MEMORY_CHARS: usize = 6_000;

pub fn memory_path(project: &Path) -> PathBuf {
    project.join(".moe").join("memory.md")
}

/// Reads `.moe/memory.md` trimmed; returns `None` when missing or whitespace-only.
pub fn read_memory(project: &Path, max_chars: usize) -> Option<String> {
    let text = std::fs::read_to_string(memory_path(project)).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() || max_chars == 0 {
        return None;
    }
    if trimmed.chars().count() <= max_chars {
        return Some(trimmed.to_string());
    }
    let cut: String = trimmed.chars().take(max_chars).collect();
    Some(format!("{cut}\n…"))
}

/// Appends `- <rule>` to `.moe/memory.md`, creating the file if missing.
/// Returns `Ok(true)` if inserted, `Ok(false)` if empty or already recorded.
pub fn append_rule(project: &Path, rule: &str) -> io::Result<bool> {
    let clean: String = rule.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return Ok(false);
    }
    let path = memory_path(project);
    let existing = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let needle = clean.to_lowercase();
    let duplicate = existing.lines().any(|line| {
        let l = line.trim().trim_start_matches('-').trim_start_matches('*').trim();
        !l.is_empty() && l.to_lowercase() == needle
    });
    if duplicate {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut next = if existing.trim().is_empty() {
        "# Project Memory\n\n".to_string()
    } else if existing.ends_with('\n') {
        existing
    } else {
        format!("{existing}\n")
    };
    next.push_str("- ");
    next.push_str(&clean);
    next.push('\n');
    std::fs::write(&path, next)?;
    Ok(true)
}

/// Prompt section ready to inject into sessions and workers when `.moe/memory.md` is non-empty.
pub fn context_block(project: &Path) -> Option<String> {
    let mem = read_memory(project, MAX_MEMORY_CHARS)?;
    Some(format!("[Project Memory (.moe/memory.md)]\n{mem}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_deduplicates_and_reads_memory() {
        let dir = std::env::temp_dir().join(format!("moe-mem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert_eq!(read_memory(&dir, MAX_MEMORY_CHARS), None);
        assert!(append_rule(&dir, "Use moe_db::home_dir() instead of HOME").unwrap());
        assert!(!append_rule(&dir, "  use   moe_db::home_dir() instead of HOME ").unwrap());
        assert!(append_rule(&dir, "Never unwrap in production paths").unwrap());
        assert!(!append_rule(&dir, "   ").unwrap());

        let mem = read_memory(&dir, MAX_MEMORY_CHARS).unwrap();
        assert!(mem.contains("- Use moe_db::home_dir() instead of HOME"));
        assert!(mem.contains("- Never unwrap in production paths"));
        assert!(context_block(&dir).unwrap().starts_with("[Project Memory (.moe/memory.md)]"));

        let short = read_memory(&dir, 16).unwrap();
        assert!(short.ends_with('…'));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

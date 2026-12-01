//! Blast Radius impact analyzer: extracts changed symbols from a git diff, identifies
//! downstream callers across the repository, and flags high-risk mutations (schemas, auth,
//! new dependencies, env/config edits, or weakened test assertions).

use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskLevel {
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RiskFlag {
    DependencyChanged,
    MigrationOrSchema,
    AuthOrSecurity,
    EnvOrConfig,
    TestsWeakened,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImpactNode {
    pub path: String,
    pub added: u64,
    pub removed: u64,
    pub symbols: Vec<String>,
    pub callers: Vec<String>,
    pub risks: Vec<RiskFlag>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlastReport {
    pub nodes: Vec<ImpactNode>,
    pub total_callers: usize,
    pub risk_level: RiskLevel,
    pub summary_flags: Vec<RiskFlag>,
}

impl BlastReport {
    /// Builds a concise prompt asking the active agent to verify downstream callers and risk flags.
    pub fn audit_prompt(&self) -> String {
        let mut lines = vec![format!(
            "Audit the Blast Radius of these changes (Risk: {:?}, {} downstream file references):",
            self.risk_level, self.total_callers
        )];
        for n in self.nodes.iter().take(15) {
            let syms = if n.symbols.is_empty() { String::new() } else { format!(" [{}]", n.symbols.join(", ")) };
            let callers = if n.callers.is_empty() {
                "no external callers detected".to_string()
            } else {
                format!("called by: {}", n.callers.join(", "))
            };
            lines.push(format!("- {}{} (+{}/-{}) -> {callers}", n.path, syms, n.added, n.removed));
        }
        lines.push("Verify every caller handles updated behavior/types cleanly and no risk flags introduce regressions.".into());
        lines.join("\n")
    }
}

fn clean_ident(raw: &str) -> Option<String> {
    let ident: String = raw
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if ident.len() < 3 || matches!(ident.as_str(), "new" | "main" | "default" | "tests" | "test" | "render" | "fmt") {
        return None;
    }
    Some(ident)
}

fn extract_symbol_from_line(line: &str) -> Option<String> {
    let t = line.trim();
    if t.is_empty() || t.starts_with("//") || t.starts_with('#') || t.starts_with('*') {
        return None;
    }
    for kw in ["fn ", "struct ", "enum ", "trait ", "function ", "class ", "def ", "func ", "type ", "const ", "export function ", "export class ", "export const ", "export async function "] {
        if let Some(rest) = t.strip_prefix(kw) {
            return clean_ident(rest.trim_start());
        }
        if let Some(idx) = t.find(&format!(" {kw}")) {
            let after = &t[idx + 1 + kw.len()..];
            return clean_ident(after.trim_start());
        }
    }
    None
}

fn split_diff_sections(unified_diff: &str) -> HashMap<String, String> {
    let mut sections: HashMap<String, String> = HashMap::new();
    let mut cur_file: Option<String> = None;
    let mut buf = String::new();
    for line in unified_diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(prev) = cur_file.take() {
                sections.insert(prev, std::mem::take(&mut buf));
            }
            let path = rest
                .split(" b/")
                .nth(1)
                .unwrap_or(rest)
                .trim()
                .trim_matches('"')
                .to_string();
            cur_file = Some(path);
        } else if cur_file.is_some() {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if let Some(prev) = cur_file {
        sections.insert(prev, buf);
    }
    sections
}

/// Extracts changed symbol definitions per file from a unified `git diff`.
pub fn extract_diff_symbols(unified_diff: &str) -> HashMap<String, Vec<String>> {
    let sections = split_diff_sections(unified_diff);
    let mut out = HashMap::new();
    for (file, body) in sections {
        let mut syms = Vec::new();
        for line in body.lines() {
            let code = if let Some(rest) = line.strip_prefix('+') {
                if rest.starts_with("++") {
                    continue;
                }
                rest
            } else if let Some(rest) = line.strip_prefix("@@") {
                rest.rsplit("@@").next().unwrap_or("")
            } else {
                continue;
            };
            if let Some(sym) = extract_symbol_from_line(code)
                && !syms.contains(&sym)
            {
                syms.push(sym);
            }
        }
        if !syms.is_empty() {
            out.insert(file, syms);
        }
    }
    out
}

/// Detects structural or safety risk flags from a file path and its diff hunk text.
pub fn detect_risk_flags(path: &str, diff_section: &str) -> Vec<RiskFlag> {
    let mut flags = Vec::new();
    let lower_path = path.to_ascii_lowercase();
    let file_name = Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if matches!(
        file_name.as_str(),
        "cargo.toml" | "cargo.lock" | "package.json" | "pnpm-lock.yaml" | "yarn.lock" | "pyproject.toml" | "requirements.txt" | "go.mod"
    ) {
        flags.push(RiskFlag::DependencyChanged);
    }
    if lower_path.contains("migration") || lower_path.ends_with(".sql") || diff_section.contains("CREATE TABLE") || diff_section.contains("ALTER TABLE") {
        flags.push(RiskFlag::MigrationOrSchema);
    }
    if lower_path.contains("auth") || lower_path.contains("perm") || lower_path.contains("security") || lower_path.contains("token") {
        flags.push(RiskFlag::AuthOrSecurity);
    }
    if file_name.starts_with(".env") || lower_path.contains("config.") || lower_path.ends_with(".toml") && file_name != "cargo.toml" {
        flags.push(RiskFlag::EnvOrConfig);
    }

    let mut weakened = false;
    let mut removed_asserts = 0usize;
    let mut added_asserts = 0usize;
    for line in diff_section.lines() {
        if let Some(added) = line.strip_prefix('+') {
            if added.starts_with("++") {
                continue;
            }
            if added.contains("#[ignore]")
                || added.contains(".skip(")
                || added.contains("xit(")
                || added.contains("xdescribe(")
                || added.contains("@ts-ignore")
                || added.contains("@ts-expect-error")
                || added.contains("pytest.mark.skip")
            {
                weakened = true;
            }
            if added.contains("assert") || added.contains("expect(") {
                added_asserts += 1;
            }
        } else if let Some(removed) = line.strip_prefix('-') {
            if removed.starts_with("--") {
                continue;
            }
            if removed.contains("assert") || removed.contains("expect(") {
                removed_asserts += 1;
            }
        }
    }
    if weakened || removed_asserts >= added_asserts + 2 {
        flags.push(RiskFlag::TestsWeakened);
    }
    flags.sort();
    flags.dedup();
    flags
}

fn is_source_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str(),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "java" | "kt" | "swift" | "c" | "cpp" | "h"
    )
}

fn collect_source_files(root: &Path, cur: &Path, limit: usize, out: &mut Vec<(String, std::path::PathBuf)>) {
    if out.len() >= limit {
        return;
    }
    let Ok(rd) = std::fs::read_dir(cur) else { return };
    for entry in rd.flatten() {
        if out.len() >= limit {
            break;
        }
        let p = entry.path();
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if p.is_dir() {
            if matches!(name_s.as_ref(), ".git" | "target" | "node_modules" | "dist" | "build" | ".next") || name_s.starts_with('.') {
                continue;
            }
            collect_source_files(root, &p, limit, out);
        } else if is_source_file(&p)
            && let Ok(rel) = p.strip_prefix(root)
        {
            out.push((rel.to_string_lossy().replace('\\', "/"), p));
        }
    }
}

/// Finds external repository files that reference changed symbols or module stems.
pub fn find_callers(
    repo_dir: &Path,
    changed_set: &HashSet<String>,
    symbols_by_file: &HashMap<String, Vec<String>>,
    max_files: usize,
) -> HashMap<String, Vec<String>> {
    let mut source_files = Vec::new();
    collect_source_files(repo_dir, repo_dir, max_files, &mut source_files);

    // Pre-build search needles per changed file: its extracted symbols + unique module stem (>= 4 chars).
    let mut needles_by_changed: HashMap<String, Vec<String>> = HashMap::new();
    for changed in changed_set {
        let norm = changed.replace('\\', "/");
        let mut needles: Vec<String> = symbols_by_file.get(&norm).cloned().unwrap_or_default();
        if let Some(stem) = Path::new(&norm).file_stem().and_then(|s| s.to_str())
            && stem.len() >= 4
            && !matches!(stem, "mod" | "lib" | "main" | "index" | "tests" | "utils" | "types")
            && !needles.iter().any(|n| n == stem)
        {
            needles.push(stem.to_string());
        }
        if !needles.is_empty() {
            needles_by_changed.insert(norm, needles);
        }
    }

    let mut callers: HashMap<String, Vec<String>> = HashMap::new();
    for (rel, full_path) in source_files {
        if changed_set.contains(&rel) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&full_path) else { continue };
        if meta.len() > 256_000 {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&full_path) else { continue };
        for (changed_path, needles) in &needles_by_changed {
            if needles.iter().any(|needle| content.contains(needle.as_str())) {
                let entry = callers.entry(changed_path.clone()).or_default();
                if entry.len() < 12 && !entry.contains(&rel) {
                    entry.push(rel.clone());
                }
            }
        }
    }
    callers
}

/// Runs full blast-radius analysis combining diff symbols, external callers, and risk flags.
pub fn analyze_blast_radius(repo_dir: &Path, files: &[(String, u64, u64)], unified_diff: &str) -> BlastReport {
    let sections = split_diff_sections(unified_diff);
    let symbols_by_file = extract_diff_symbols(unified_diff);
    let changed_set: HashSet<String> = files.iter().map(|(f, _, _)| f.replace('\\', "/")).collect();
    let callers_by_file = find_callers(repo_dir, &changed_set, &symbols_by_file, 1500);

    let mut summary_flags = Vec::new();
    let mut nodes = Vec::with_capacity(files.len());
    let mut unique_callers = HashSet::new();

    for (path, added, removed) in files {
        let norm = path.replace('\\', "/");
        let diff_sec = sections.get(&norm).map_or("", String::as_str);
        let symbols = symbols_by_file.get(&norm).cloned().unwrap_or_default();
        let callers = callers_by_file.get(&norm).cloned().unwrap_or_default();
        for c in &callers {
            unique_callers.insert(c.clone());
        }
        let risks = detect_risk_flags(&norm, diff_sec);
        for &rf in &risks {
            if !summary_flags.contains(&rf) {
                summary_flags.push(rf);
            }
        }
        nodes.push(ImpactNode { path: norm, added: *added, removed: *removed, symbols, callers, risks });
    }
    summary_flags.sort();
    // Put highest-impact nodes (most callers / risks / churn) first.
    nodes.sort_by(|a, b| {
        (b.risks.len(), b.callers.len(), b.added + b.removed)
            .cmp(&(a.risks.len(), a.callers.len(), a.added + a.removed))
    });

    let total_callers = unique_callers.len();
    let has_high_risk_flag = summary_flags.iter().any(|f| {
        matches!(f, RiskFlag::MigrationOrSchema | RiskFlag::AuthOrSecurity | RiskFlag::TestsWeakened)
    });
    let risk_level = if has_high_risk_flag || total_callers >= 6 {
        RiskLevel::High
    } else if !summary_flags.is_empty() || total_callers >= 2 || nodes.len() >= 8 {
        RiskLevel::Medium
    } else {
        RiskLevel::Low
    };

    BlastReport { nodes, total_callers, risk_level, summary_flags }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_symbols_and_risk_flags_from_diff() {
        let diff = "\
diff --git a/src/auth_token.rs b/src/auth_token.rs
--- a/src/auth_token.rs
+++ b/src/auth_token.rs
@@ -1,2 +1,5 @@
+pub fn validate_session_jwt(token: &str) -> bool {
+    true
+}
+#[ignore]
+fn legacy_test() {}
diff --git a/migrations/001.sql b/migrations/001.sql
--- /dev/null
+++ b/migrations/001.sql
@@ -0,0 +1 @@
+CREATE TABLE tokens(id INT);
";
        let syms = extract_diff_symbols(diff);
        assert_eq!(
            syms.get("src/auth_token.rs").map(Vec::as_slice),
            Some(&["validate_session_jwt".into(), "legacy_test".into()][..])
        );

        let auth_flags = detect_risk_flags("src/auth_token.rs", diff.split("diff --git a/migrations").next().unwrap());
        assert!(auth_flags.contains(&RiskFlag::AuthOrSecurity));
        assert!(auth_flags.contains(&RiskFlag::TestsWeakened));

        let sql_flags = detect_risk_flags("migrations/001.sql", "CREATE TABLE tokens(id INT);");
        assert!(sql_flags.contains(&RiskFlag::MigrationOrSchema));
    }

    #[test]
    fn finds_downstream_callers_and_computes_high_risk() {
        let dir = std::env::temp_dir().join(format!("moe-blast-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/auth_token.rs"), "pub fn verify_session() {}\n").unwrap();
        std::fs::write(dir.join("src/api.rs"), "fn handle() { verify_session(); }\n").unwrap();
        std::fs::write(dir.join("src/admin.rs"), "use crate::auth_token;\n").unwrap();

        let diff = "\
diff --git a/src/auth_token.rs b/src/auth_token.rs
@@ -1 +1 @@
+pub fn verify_session() { todo!() }
";
        let files = vec![("src/auth_token.rs".to_string(), 1, 1)];
        let rep = analyze_blast_radius(&dir, &files, diff);
        assert_eq!(rep.risk_level, RiskLevel::High);
        assert_eq!(rep.total_callers, 2);
        assert_eq!(rep.nodes[0].callers.len(), 2);
        assert!(rep.audit_prompt().contains("src/auth_token.rs"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

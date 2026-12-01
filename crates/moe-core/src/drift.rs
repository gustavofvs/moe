//! Real-time Vibe Drift Guardian: audits each completed turn's diff for anti-patterns common in
//! autonomous coding sessions (test cheating/suppression, unrequested dependencies, duplicate
//! helpers, and excessive file scope creep).

use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriftSeverity {
    Warn,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriftKind {
    TestCheating,
    NewDependency,
    DuplicateHelper,
    ScopeCreep,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriftFinding {
    pub severity: DriftSeverity,
    pub kind: DriftKind,
    pub file: String,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DriftReport {
    pub findings: Vec<DriftFinding>,
    pub has_critical: bool,
}

impl DriftReport {
    pub fn is_empty(&self) -> bool {
        self.findings.is_empty()
    }

    pub fn format_fix_prompt(&self) -> String {
        let mut lines = vec![
            "The Vibe Drift Guardian detected potential issues in the last turn's diff. Please address them cleanly:".to_string(),
        ];
        for f in &self.findings {
            let tag = match f.severity {
                DriftSeverity::Critical => "CRITICAL",
                DriftSeverity::Warn => "WARN",
            };
            lines.push(format!("- [{tag}] {}: {}", f.file, f.detail));
        }
        lines.push("Re-verify affected tests/builds cleanly without skipping checks or duplicating existing helpers.".into());
        lines.join("\n")
    }
}

fn split_diff_sections(unified_diff: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut cur: Option<String> = None;
    let mut buf = String::new();
    for line in unified_diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(prev) = cur.take() {
                map.insert(prev, std::mem::take(&mut buf));
            }
            let path = rest
                .split(" b/")
                .nth(1)
                .unwrap_or(rest)
                .trim()
                .trim_matches('"')
                .to_string();
            cur = Some(path);
        } else if cur.is_some() {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if let Some(prev) = cur {
        map.insert(prev, buf);
    }
    map
}

fn is_manifest_file(path: &str) -> bool {
    let name = Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(name.as_str(), "cargo.toml" | "package.json" | "pyproject.toml" | "requirements.txt" | "go.mod")
}

fn extract_added_deps(path: &str, body: &str) -> Vec<String> {
    let mut deps = Vec::new();
    let lower = Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    for line in body.lines() {
        let Some(added) = line.strip_prefix('+') else { continue };
        if added.starts_with("++") {
            continue;
        }
        let t = added.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
            continue;
        }
        match lower.as_str() {
            "cargo.toml" => {
                if let Some((k, _)) = t.split_once('=')
                    && !t.starts_with('[')
                {
                    let name = k.trim();
                    if !name.is_empty() && !matches!(name, "version" | "edition" | "path" | "features" | "optional" | "workspace") {
                        deps.push(name.to_string());
                    }
                }
            }
            "package.json" => {
                if let Some(rest) = t.strip_prefix('"')
                    && let Some((pkg, val)) = rest.split_once("\":")
                    && (val.contains('^') || val.contains('~') || val.contains('*') || val.trim().starts_with('"'))
                    && !matches!(pkg, "name" | "version" | "description" | "main" | "license" | "author")
                {
                    deps.push(pkg.to_string());
                }
            }
            "requirements.txt" | "go.mod" => {
                if !t.starts_with("module ") && !t.starts_with("go ") && !t.starts_with("require (") && t != ")" {
                    let pkg = t.trim_start_matches("require ").split(['=', '>', '<', ' ']).next().unwrap_or("").trim();
                    if !pkg.is_empty() {
                        deps.push(pkg.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    deps.sort();
    deps.dedup();
    deps
}

fn extract_new_helpers(body: &str) -> Vec<String> {
    let mut helpers = Vec::new();
    for line in body.lines() {
        let Some(added) = line.strip_prefix('+') else { continue };
        if added.starts_with("++") {
            continue;
        }
        let t = added.trim();
        for kw in ["fn ", "function ", "def "] {
            let after = if let Some(r) = t.strip_prefix(kw) {
                Some(r)
            } else if let Some(idx) = t.find(&format!(" {kw}")) {
                Some(&t[idx + 1 + kw.len()..])
            } else {
                None
            };
            if let Some(rest) = after {
                let ident: String = rest.trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                if ident.len() >= 5
                    && !matches!(ident.as_str(), "tests" | "render" | "default" | "update" | "setup" | "build" | "handle")
                    && !helpers.contains(&ident)
                {
                    helpers.push(ident);
                }
            }
        }
    }
    helpers
}

fn is_source_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str(),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go"
    )
}

fn collect_repo_sources(root: &Path, cur: &Path, limit: usize, out: &mut Vec<(String, std::path::PathBuf)>) {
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
            if matches!(name_s.as_ref(), ".git" | "target" | "node_modules" | "dist" | "build") || name_s.starts_with('.') {
                continue;
            }
            collect_repo_sources(root, &p, limit, out);
        } else if is_source_file(&p)
            && let Ok(rel) = p.strip_prefix(root)
        {
            out.push((rel.to_string_lossy().replace('\\', "/"), p));
        }
    }
}

/// Audits `unified_diff` and `changed_files` in `repo_dir` for Vibe Drift signals.
pub fn audit_turn_diff(repo_dir: &Path, unified_diff: &str, changed_files: &[String], scope_limit: usize) -> DriftReport {
    let sections = split_diff_sections(unified_diff);
    let mut findings = Vec::new();
    let mut helper_candidates: Vec<(String, String)> = Vec::new();
    let changed_set: HashSet<String> = changed_files.iter().map(|f| f.replace('\\', "/")).collect();

    for (file, body) in &sections {
        // 1. Test cheating / assertion weakening / lint suppression
        let mut removed_asserts = 0usize;
        let mut added_asserts = 0usize;
        for line in body.lines() {
            if let Some(added) = line.strip_prefix('+') {
                if added.starts_with("++") {
                    continue;
                }
                for marker in ["#[ignore]", ".skip(", "xit(", "xdescribe(", "pytest.mark.skip", "// @ts-ignore", "// @ts-expect-error", "#![allow(warnings)]"] {
                    if added.contains(marker) {
                        findings.push(DriftFinding {
                            severity: DriftSeverity::Critical,
                            kind: DriftKind::TestCheating,
                            file: file.clone(),
                            detail: format!("Added `{marker}`"),
                        });
                    }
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
        if removed_asserts >= added_asserts + 2 {
            findings.push(DriftFinding {
                severity: DriftSeverity::Critical,
                kind: DriftKind::TestCheating,
                file: file.clone(),
                detail: format!("Removed {removed_asserts} assertions (only {added_asserts} added)"),
            });
        }

        // 2. Unrequested new dependency
        if is_manifest_file(file) {
            let deps = extract_added_deps(file, body);
            if !deps.is_empty() {
                findings.push(DriftFinding {
                    severity: DriftSeverity::Warn,
                    kind: DriftKind::NewDependency,
                    file: file.clone(),
                    detail: format!("Added dependencies: {}", deps.join(", ")),
                });
            }
        }

        // 3. Collect newly introduced helper names to compare against existing repo definitions
        for h in extract_new_helpers(body) {
            helper_candidates.push((file.clone(), h));
        }
    }

    if !helper_candidates.is_empty() && repo_dir.is_dir() {
        let mut sources = Vec::new();
        collect_repo_sources(repo_dir, repo_dir, 800, &mut sources);
        for (rel, full) in sources {
            if changed_set.contains(&rel) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&full) else { continue };
            if meta.len() > 200_000 {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&full) else { continue };
            for (src_file, helper) in &helper_candidates {
                let decl_patterns = [format!("fn {helper}("), format!("function {helper}("), format!("def {helper}(")];
                if decl_patterns.iter().any(|pat| content.contains(pat.as_str())) {
                    findings.push(DriftFinding {
                        severity: DriftSeverity::Warn,
                        kind: DriftKind::DuplicateHelper,
                        file: src_file.clone(),
                        detail: format!("Helper `{helper}` already exists in `{rel}`"),
                    });
                }
            }
        }
    }

    // 4. Scope creep
    if changed_files.len() > scope_limit {
        findings.push(DriftFinding {
            severity: DriftSeverity::Warn,
            kind: DriftKind::ScopeCreep,
            file: format!("{} files", changed_files.len()),
            detail: format!("Turn left {} modified files uncommitted (cap {scope_limit})", changed_files.len()),
        });
    }

    let has_critical = findings.iter().any(|f| f.severity == DriftSeverity::Critical);
    DriftReport { findings, has_critical }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_diff_produces_empty_report() {
        let dir = std::env::temp_dir().join(format!("moe-drift-clean-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let diff = "diff --git a/src/lib.rs b/src/lib.rs\n@@ -1 +1 @@\n+pub fn unique_helper_xyz() {}\n";
        let rep = audit_turn_diff(&dir, diff, &["src/lib.rs".into()], 15);
        assert!(rep.is_empty());
        assert!(!rep.has_critical);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_test_cheating_deps_duplicate_helpers_and_scope_creep() {
        let dir = std::env::temp_dir().join(format!("moe-drift-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/utils.rs"), "pub fn format_currency(v: i64) -> String { format!(\"{v}\") }\n").unwrap();

        let diff = "\
diff --git a/src/feature.rs b/src/feature.rs
@@ -1,4 +1,4 @@
-assert_eq!(a, 1);
-assert_eq!(b, 2);
-assert_eq!(c, 3);
+#[ignore]
+pub fn format_currency(v: i64) -> String { String::new() }
diff --git a/Cargo.toml b/Cargo.toml
@@ -1 +1,2 @@
 [dependencies]
+leftpad = \"1.0\"
";
        let files: Vec<String> = vec!["src/feature.rs".into(), "Cargo.toml".into(), "a.rs".into(), "b.rs".into()];
        let rep = audit_turn_diff(&dir, diff, &files, 3);
        assert!(rep.has_critical);
        assert!(rep.findings.iter().any(|f| f.kind == DriftKind::TestCheating));
        assert!(rep.findings.iter().any(|f| f.kind == DriftKind::NewDependency && f.detail.contains("leftpad")));
        assert!(rep.findings.iter().any(|f| f.kind == DriftKind::DuplicateHelper && f.detail.contains("src/utils.rs")));
        assert!(rep.findings.iter().any(|f| f.kind == DriftKind::ScopeCreep));

        let prompt = rep.format_fix_prompt();
        assert!(prompt.contains("[CRITICAL] src/feature.rs"), "{prompt}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

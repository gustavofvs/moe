//! Reproducible Playbook Extractor ("Vibecoding Macros"): turns a successful chat
//! session into a parameterized `.moe/playbooks/<slug>.toml` workflow that can be re-run
//! cleanly with `/playbook <name> <target>`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use moe_core::Item;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playbook {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub variables: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub verify_commands: Vec<String>,
    pub prompt_template: String,
}

/// Converts an arbitrary playbook title into a filesystem-safe lowercase slug.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() { "playbook".into() } else { out }
}

fn is_verify_cmd(cmd: &str) -> bool {
    let lower = cmd.trim().to_ascii_lowercase();
    ["cargo ", "npm ", "pnpm ", "yarn ", "bun ", "pytest", "go test", "tsc", "eslint", "vitest", "jest"]
        .iter()
        .any(|prefix| lower.starts_with(prefix) || lower.contains(&format!(" {prefix}")))
}

/// Extracts a reusable parameterized [`Playbook`] draft from a session's title and transcript items.
pub fn extract_from_transcript(title: &str, items: &[Item]) -> Playbook {
    let clean_title = title.trim();
    let name = if clean_title.is_empty() { "session-playbook".into() } else { clean_title.chars().take(60).collect() };

    let mut user_goals = Vec::new();
    let mut files = Vec::new();
    let mut verify_commands = Vec::new();

    for item in items {
        match item {
            Item::User { text, system: None, .. } => {
                let t = text.trim();
                if !t.is_empty() && !t.starts_with('/') && user_goals.len() < 4 {
                    user_goals.push(t.chars().take(240).collect::<String>());
                }
            }
            Item::Tool(t) => {
                for diff in &t.diffs {
                    let p = diff.path.trim().to_string();
                    if !p.is_empty() && !files.contains(&p) && files.len() < 12 {
                        files.push(p);
                    }
                }
                if t.edits()
                    && t.diffs.is_empty()
                    && let Some(candidate) = t.title.split_whitespace().last()
                    && (candidate.contains('/') || candidate.contains('\\') || candidate.contains('.'))
                {
                    let p = candidate.trim().to_string();
                    if !files.contains(&p) && files.len() < 12 {
                        files.push(p);
                    }
                }
                if let Some(cmd) = &t.command {
                    let c = cmd.trim().to_string();
                    if !c.is_empty() && is_verify_cmd(&c) && !verify_commands.contains(&c) && verify_commands.len() < 6 {
                        verify_commands.push(c);
                    }
                }
            }
            _ => {}
        }
    }

    let description = user_goals.first().cloned().unwrap_or_else(|| format!("Playbook for {name}"));
    let mut prompt_template = String::from("Apply this verified workflow to: {{target}}\n");
    if !user_goals.is_empty() {
        prompt_template.push_str("\nPattern goals:\n");
        for g in &user_goals {
            prompt_template.push_str(&format!("- {g}\n"));
        }
    }
    Playbook {
        name,
        description,
        variables: vec!["target".into()],
        files,
        verify_commands,
        prompt_template: prompt_template.trim().to_string(),
    }
}

pub fn playbooks_dir(project: &Path) -> PathBuf {
    project.join(".moe").join("playbooks")
}

/// Saves `pb` to `<project>/.moe/playbooks/<slug>.toml`.
pub fn save_playbook(project: &Path, pb: &Playbook) -> Result<PathBuf, String> {
    let dir = playbooks_dir(project);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let slug = slugify(&pb.name);
    let path = dir.join(format!("{slug}.toml"));
    let body = toml::to_string_pretty(pb).map_err(|e| e.to_string())?;
    std::fs::write(&path, body).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Lists all valid `.toml` playbooks under `<project>/.moe/playbooks`, sorted by name.
pub fn list_playbooks(project: &Path) -> Vec<(PathBuf, Playbook)> {
    let dir = playbooks_dir(project);
    let Ok(rd) = std::fs::read_dir(&dir) else { return vec![] };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(pb) = toml::from_str::<Playbook>(&raw)
        {
            out.push((path, pb));
        }
    }
    out.sort_by(|a, b| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()));
    out
}

pub fn delete_playbook(path: &Path) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|e| e.to_string())
}

/// Renders `pb` substituting `{{var}}` tokens and appending reference files & checks.
pub fn render_playbook(pb: &Playbook, values: &HashMap<String, String>) -> String {
    let mut text = pb.prompt_template.clone();
    for (k, v) in values {
        let token = format!("{{{{{k}}}}}");
        text = text.replace(&token, v.trim());
    }
    if !pb.files.is_empty() {
        text.push_str("\n\nReference files from previous workflow:\n");
        for f in &pb.files {
            text.push_str(&format!("- {f}\n"));
        }
    }
    if !pb.verify_commands.is_empty() {
        text.push_str("\nVerification checks to pass:\n");
        for cmd in &pb.verify_commands {
            text.push_str(&format!("- `{cmd}`\n"));
        }
    }
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use moe_core::{Diff, Tool, ToolStatus};

    use super::*;

    #[test]
    fn slugify_normalizes_playbook_names() {
        assert_eq!(slugify("New CRUD Invoices"), "new-crud-invoices");
        assert_eq!(slugify("  Auth + JWT!  "), "auth-jwt");
        assert_eq!(slugify("---"), "playbook");
    }

    #[test]
    fn extracts_saves_lists_renders_and_deletes_playbooks() {
        let items = vec![
            Item::User { text: "Create Invoices CRUD endpoint".into(), images: vec![], at: 1, system: None },
            Item::User { text: "/clear".into(), images: vec![], at: 2, system: None },
            Item::Tool(Tool {
                id: "t1".into(),
                title: "Edit src/routes/invoices.rs".into(),
                kind: "edit".into(),
                status: ToolStatus::Done,
                command: None,
                output: String::new(),
                diffs: vec![Diff { path: "src/routes/invoices.rs".into(), old: None, new: String::new() }],
                images: vec![],
                server: None,
                name: None,
                input: None,
                activity: None,
                subagent_steps: vec![],
            }),
            Item::Tool(Tool {
                id: "t2".into(),
                title: "cargo test".into(),
                kind: "execute".into(),
                status: ToolStatus::Done,
                command: Some("cargo test -p api".into()),
                output: "ok".into(),
                diffs: vec![],
                images: vec![],
                server: None,
                name: None,
                input: None,
                activity: None,
                subagent_steps: vec![],
            }),
        ];

        let pb = extract_from_transcript("CRUD API Pattern", &items);
        assert_eq!(pb.name, "CRUD API Pattern");
        assert_eq!(pb.files, vec!["src/routes/invoices.rs"]);
        assert_eq!(pb.verify_commands, vec!["cargo test -p api"]);

        let dir = std::env::temp_dir().join(format!("moe-pb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let saved = save_playbook(&dir, &pb).unwrap();
        assert!(saved.ends_with("crud-api-pattern.toml"));

        let listed = list_playbooks(&dir);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].1.name, "CRUD API Pattern");

        let rendered = render_playbook(&listed[0].1, &HashMap::from([("target".into(), "Orders".into())]));
        assert!(rendered.contains("Orders"), "{rendered}");
        assert!(rendered.contains("src/routes/invoices.rs"), "{rendered}");
        assert!(rendered.contains("cargo test -p api"), "{rendered}");

        delete_playbook(&saved).unwrap();
        assert!(list_playbooks(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

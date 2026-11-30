//! Persistent permission rules (card #66): `allow|deny Tool(pattern)`, per project or global.
//! Separate from the orchestra's role rules (`tool_allowed`), which gate Moe's own MCP tools.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Allow,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermRule {
    pub verdict: Verdict,
    /// Exact tool name (`Bash`, `Edit`, `WebFetch`, ...).
    pub tool: String,
    /// Glob over the tool's main argument; `None` covers the whole tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// Project folder the rule belongs to; `None` is global.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

impl PermRule {
    /// `Bash(git status*)`, or `Bash` without a pattern.
    pub fn label(&self) -> String {
        match &self.pattern {
            Some(p) => format!("{}({p})", self.tool),
            None => self.tool.clone(),
        }
    }
}

/// The argument a rule's pattern is matched against, by tool.
pub fn main_argument(tool: &str, input: &serde_json::Value) -> Option<String> {
    let key = match tool {
        "Bash" => "command",
        "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "file_path",
        "WebFetch" => "url",
        "WebSearch" => "query",
        "Grep" | "Glob" => "pattern",
        _ => return None,
    };
    input[key].as_str().map(str::to_string)
}

/// `*` (and `**`) match any run of characters, `?` one character; everything else is literal.
/// shortcut: `*` also crosses `/`, so `src/*` covers subfolders; split `*` from `**` if that bites.
pub fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) && p[pi] != '*' {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

impl PermRule {
    /// Does the rule cover this request? Paths also match relative to `cwd` (so `src/**` works).
    pub fn matches(&self, tool: &str, target: Option<&str>, cwd: &str) -> bool {
        if self.tool != tool {
            return false;
        }
        let Some(pat) = &self.pattern else { return true };
        let Some(target) = target else { return false };
        let rel = target.strip_prefix(cwd).map(|r| r.trim_start_matches('/'));
        glob(pat, target) || rel.is_some_and(|r| glob(pat, r))
    }
}

/// The rule that answers the request, if any: a project rule beats a global one, and inside a scope deny beats allow.
pub fn decide<'a>(rules: &'a [PermRule], project: &str, tool: &str, target: Option<&str>) -> Option<&'a PermRule> {
    let hits = |scoped: bool| rules.iter().filter(move |r| r.project.is_some() == scoped && (!scoped || r.project.as_deref() == Some(project)) && r.matches(tool, target, project));
    [true, false].into_iter().find_map(|scoped| {
        let mut it = hits(scoped).collect::<Vec<_>>();
        it.sort_by_key(|r| r.verdict == Verdict::Allow);
        it.into_iter().next()
    })
}

/// The rule "Always in this project" / "Never" creates: the tool and the exact argument.
pub fn rule_from_request(verdict: Verdict, tool: &str, target: Option<&str>, project: &str) -> PermRule {
    PermRule { verdict, tool: tool.to_string(), pattern: target.map(str::to_string), project: Some(project.to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rule(v: Verdict, tool: &str, pat: Option<&str>, project: Option<&str>) -> PermRule {
        PermRule { verdict: v, tool: tool.into(), pattern: pat.map(Into::into), project: project.map(Into::into) }
    }

    #[test]
    fn glob_basics() {
        assert!(glob("git status*", "git status"));
        assert!(glob("git status*", "git status -s"));
        assert!(!glob("git status*", "git stash"));
        assert!(glob("src/**", "src/a/b.rs"));
        assert!(glob("*.rs", "a/b.rs"));
        assert!(glob("a?c", "abc") && !glob("a?c", "ac"));
        assert!(glob("*", "") && glob("", "") && !glob("", "x"));
    }

    #[test]
    fn main_argument_per_tool() {
        assert_eq!(main_argument("Bash", &json!({"command": "ls"})).as_deref(), Some("ls"));
        assert_eq!(main_argument("Edit", &json!({"file_path": "/p/a.rs"})).as_deref(), Some("/p/a.rs"));
        assert_eq!(main_argument("WebFetch", &json!({"url": "https://x.dev"})).as_deref(), Some("https://x.dev"));
        assert_eq!(main_argument("mcp__x__y", &json!({"a": 1})), None);
    }

    #[test]
    fn tool_is_exact_and_patternless_covers_all() {
        let r = rule(Verdict::Allow, "Bash", None, None);
        assert!(r.matches("Bash", Some("anything"), "/p") && r.matches("Bash", None, "/p"));
        assert!(!r.matches("Bashful", Some("x"), "/p") && !r.matches("Edit", Some("x"), "/p"));
        let r = rule(Verdict::Allow, "Edit", Some("src/**"), None);
        assert!(r.matches("Edit", Some("/p/src/a.rs"), "/p"));
        assert!(!r.matches("Edit", Some("/p/docs/a.md"), "/p"));
        assert!(!r.matches("Edit", None, "/p"));
    }

    #[test]
    fn deny_beats_allow_and_project_beats_global() {
        let rules = vec![
            rule(Verdict::Allow, "Bash", Some("git *"), None),
            rule(Verdict::Deny, "Bash", Some("git push*"), None),
            rule(Verdict::Allow, "Bash", Some("git push*"), Some("/p")),
            rule(Verdict::Allow, "Bash", Some("git *"), Some("/other")),
        ];
        let d = |proj, cmd| decide(&rules, proj, "Bash", Some(cmd)).map(|r| r.verdict);
        assert_eq!(d("/q", "git status"), Some(Verdict::Allow));
        assert_eq!(d("/q", "git push"), Some(Verdict::Deny));
        assert_eq!(d("/p", "git push"), Some(Verdict::Allow));
        assert_eq!(d("/q", "rm -rf x"), None);
        let both = vec![rule(Verdict::Allow, "Bash", None, Some("/p")), rule(Verdict::Deny, "Bash", Some("rm*"), Some("/p"))];
        assert_eq!(decide(&both, "/p", "Bash", Some("rm x")).map(|r| r.verdict), Some(Verdict::Deny));
    }

    #[test]
    fn rule_from_request_uses_exact_argument() {
        let r = rule_from_request(Verdict::Deny, "Bash", Some("rm -rf build"), "/p");
        assert_eq!(r, rule(Verdict::Deny, "Bash", Some("rm -rf build"), Some("/p")));
        assert_eq!(r.label(), "Bash(rm -rf build)");
        assert!(r.matches("Bash", Some("rm -rf build"), "/p"));
        assert_eq!(rule_from_request(Verdict::Allow, "mcp__x__y", None, "/p").label(), "mcp__x__y");
    }
}

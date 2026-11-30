//! Unified-diff parsing and the review prompt for line comments in the Changes panel.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Header,
    Hunk,
    Add,
    Del,
    Ctx,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DLine {
    pub kind: Kind,
    /// New-file number for added/context lines, old-file number for removed ones; 0 for headers.
    pub no: u32,
    /// The raw line, prefix included.
    pub text: String,
}

impl DLine {
    pub fn commentable(&self) -> bool {
        matches!(self.kind, Kind::Add | Kind::Del | Kind::Ctx)
    }
}

/// A pending review comment, anchored to a diff line of `file`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    pub file: String,
    pub kind: Kind,
    pub no: u32,
    pub line: String,
    pub body: String,
}

impl Comment {
    pub fn at(&self, file: &str, l: &DLine) -> bool {
        self.file == file && self.kind == l.kind && self.no == l.no
    }
}

/// Parses `git diff` output into numbered lines; text outside hunks is kept as headers.
pub fn parse(out: &str) -> Vec<DLine> {
    let (mut old, mut new, mut in_hunk) = (0u32, 0u32, false);
    let mut v = Vec::new();
    for t in out.lines() {
        let (kind, no) = if let Some(rest) = t.strip_prefix("@@ ") {
            let num = |sign: char| rest.split(' ').find_map(|w| w.strip_prefix(sign)).and_then(|w| w.split(',').next()?.parse().ok()).unwrap_or(0);
            (old, new, in_hunk) = (num('-'), num('+'), true);
            (Kind::Hunk, 0)
        } else if t.starts_with("diff --git") {
            in_hunk = false;
            (Kind::Header, 0)
        } else if !in_hunk {
            (Kind::Header, 0)
        } else if t.starts_with('+') {
            new += 1;
            (Kind::Add, new - 1)
        } else if t.starts_with('-') {
            old += 1;
            (Kind::Del, old - 1)
        } else if t.starts_with('\\') {
            (Kind::Header, 0) // "\ No newline at end of file"
        } else {
            old += 1;
            new += 1;
            (Kind::Ctx, new - 1)
        };
        v.push(DLine { kind, no, text: t.to_string() });
    }
    v
}

/// The single prompt that carries every pending comment to the agent.
pub fn review_prompt(comments: &[Comment]) -> String {
    let mut s = String::from("Code review comments on the current changes. Each entry is `path:line`, the line, then the comment.\n");
    for c in comments {
        let side = match c.kind {
            Kind::Del => " (removed line, old-file number)",
            _ => "",
        };
        s.push_str(&format!("\n{}:{}{side}\n```\n{}\n```\n{}\n", c.file, c.no, c.line.get(1..).unwrap_or_default(), c.body.trim()));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: &str = "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n@@ -3,3 +3,4 @@ fn x\n a\n-b\n+B\n+C\n c\n\\ No newline at end of file\n";

    #[test]
    fn numbers_lines_per_side() {
        let l = parse(D);
        let n: Vec<_> = l.iter().filter(|l| l.commentable()).map(|l| (l.kind, l.no)).collect();
        assert_eq!(n, vec![(Kind::Ctx, 3), (Kind::Del, 4), (Kind::Add, 4), (Kind::Add, 5), (Kind::Ctx, 6)]);
        assert_eq!(l[2].kind, Kind::Header); // "--- a/f" is not a removed line
        assert_eq!(l.last().unwrap().kind, Kind::Header);
    }

    #[test]
    fn hunk_without_count_and_second_file() {
        let l = parse("diff --git a/g b/g\n--- a/g\n+++ b/g\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/h b/h\n--- a/h\n+++ b/h\n@@ -9 +9 @@\n+z\n");
        let n: Vec<_> = l.iter().filter(|l| l.commentable()).map(|l| l.no).collect();
        assert_eq!(n, vec![1, 1, 9]);
    }

    #[test]
    fn prompt_lists_path_line_text_comment() {
        let c = |kind, no, line: &str, body: &str| Comment { file: "a.rs".into(), kind, no, line: line.into(), body: body.into() };
        let p = review_prompt(&[c(Kind::Add, 5, "+let x = 1;", " rename x "), c(Kind::Del, 4, "-old()", "why removed?")]);
        assert!(p.contains("a.rs:5\n```\nlet x = 1;\n```\nrename x\n"));
        assert!(p.contains("a.rs:4 (removed line, old-file number)\n```\nold()\n```\nwhy removed?"));
    }
}

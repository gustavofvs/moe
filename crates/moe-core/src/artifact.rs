//! Development artifacts (docs, diagrams, charts, diffs) and inline chart fences.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One version of an artifact. Versions of the same `id` accumulate in the transcript.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub id: String,
    /// markdown, chart, svg, diff, code, html, mermaid.
    pub kind: String,
    pub title: String,
    pub content: String,
    pub version: u32,
}

pub const KINDS: [&str; 7] = ["markdown", "chart", "svg", "diff", "code", "html", "mermaid"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartKind {
    Bar,
    Line,
    Area,
    Pie,
}

/// A chart from JSON: `{"type": "bar", "title": "…", "data": [{"label": "a", "value": 1}]}`
/// or `{"type": "line", "labels": [...], "values": [...]}`.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartSpec {
    pub kind: ChartKind,
    pub title: Option<String>,
    pub points: Vec<(String, f64)>,
}

pub fn parse_chart(json: &str) -> Option<ChartSpec> {
    let v: Value = serde_json::from_str(json.trim()).ok()?;
    let kind = match v["type"].as_str().unwrap_or("bar") {
        "line" => ChartKind::Line,
        "area" => ChartKind::Area,
        "pie" | "donut" => ChartKind::Pie,
        _ => ChartKind::Bar,
    };
    let label = |x: &Value| x.as_str().map_or_else(|| x.to_string(), str::to_string);
    let points: Vec<(String, f64)> = if let Some(data) = v["data"].as_array() {
        data.iter()
            .filter_map(|d| {
                let l = d.get("label").or(d.get("x")).or(d.get("name")).map(label)?;
                let n = d.get("value").or(d.get("y")).and_then(Value::as_f64)?;
                Some((l, n))
            })
            .collect()
    } else {
        let labels = v["labels"].as_array()?;
        let values = v["values"].as_array()?;
        labels.iter().zip(values).filter_map(|(l, n)| Some((label(l), n.as_f64()?))).collect()
    };
    (!points.is_empty()).then(|| ChartSpec { kind, title: v["title"].as_str().map(str::to_string), points })
}

/// A piece of an agent message: prose, or a fence Moe draws itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Text(String),
    Chart(ChartSpec),
    Svg(String),
    Mermaid(String),
}

/// Host lifecycle directives are protocol, while examples inside code remain visible.
fn visible_message(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("::browser-complete{") {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<(char, usize)> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = marker.map_or(0, |c| trimmed.chars().take_while(|x| *x == c).count());
        if let Some((ch, len)) = fence {
            out.push_str(line);
            if marker == Some(ch) && run >= len && trimmed[run..].trim().is_empty() {
                fence = None;
            }
        } else if run >= 3 {
            fence = marker.map(|ch| (ch, run));
            out.push_str(line);
        } else if !trimmed.starts_with("::browser-complete{")
            || !trimmed.ends_with('}')
            || line.starts_with("    ")
            || line.starts_with('\t')
        {
            out.push_str(line);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Splits Markdown into prose and the `chart`, `svg` and `mermaid` fences drawn natively.
/// Other fences stay in the prose. An unclosed fence (still streaming) stays prose too.
pub fn segments(text: &str) -> Vec<Segment> {
    let visible = visible_message(text);
    let text = visible.as_ref();
    let mut out = vec![];
    let mut prose = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let lang_end = after.find('\n').unwrap_or(after.len());
        let lang = after[..lang_end].trim().to_lowercase();
        let body_start = (lang_end + 1).min(after.len());
        let Some(close) = after[body_start..].find("```") else { break };
        let body = &after[body_start..body_start + close];
        let end = start + 3 + body_start + close + 3;
        let seg = match lang.as_str() {
            "chart" => parse_chart(body).map(Segment::Chart),
            "svg" => Some(Segment::Svg(body.to_string())),
            "mermaid" => Some(Segment::Mermaid(body.trim().to_string())),
            _ => None,
        };
        match seg {
            Some(s) => {
                prose.push_str(&rest[..start]);
                if !prose.trim().is_empty() {
                    out.push(Segment::Text(std::mem::take(&mut prose)));
                }
                prose.clear();
                out.push(s);
            }
            None => prose.push_str(&rest[..end]),
        }
        rest = &rest[end.min(rest.len())..];
    }
    prose.push_str(rest);
    if !prose.trim().is_empty() || out.is_empty() {
        out.push(Segment::Text(prose));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_lifecycle_directives_do_not_leak_but_code_examples_stay() {
        let directive = "::browser-complete{title=\"Checked app access availability\"}";
        assert_eq!(segments(directive), vec![Segment::Text(String::new())]);
        assert_eq!(visible_message(&format!("Before\n{directive}\nAfter\n")), "Before\nAfter\n");
        let tick = '`';
        for example in [format!("{tick}{tick}{tick}text\n{directive}\n{tick}{tick}{tick}"), format!("~~~~text\n{directive}\n~~~~"), format!("    {directive}"), format!("Use {tick}{directive}{tick} here.")] {
            assert_eq!(visible_message(&example), example);
        }
    }

    #[test]
    fn charts_parse_both_shapes() {
        let a = parse_chart(r#"{"type":"line","title":"t","data":[{"label":"jan","value":3},{"x":"feb","y":5}]}"#).unwrap();
        assert_eq!((a.kind, a.points.len(), a.title.as_deref()), (ChartKind::Line, 2, Some("t")));
        let b = parse_chart(r#"{"type":"pie","labels":["a","b"],"values":[1,2.5]}"#).unwrap();
        assert_eq!(b.points[1], ("b".into(), 2.5));
        assert!(parse_chart("not json").is_none());
        assert!(parse_chart(r#"{"data": []}"#).is_none());
    }

    #[test]
    fn fences_split_out_and_others_stay() {
        let t = "Antes\n```chart\n{\"data\":[{\"label\":\"a\",\"value\":1}]}\n```\nmeio ```rust\nfn x(){}\n``` fim\n```mermaid\ngraph TD\n```";
        let s = segments(t);
        assert!(matches!(&s[0], Segment::Text(x) if x.starts_with("Antes")));
        assert!(matches!(&s[1], Segment::Chart(c) if c.points.len() == 1));
        assert!(matches!(&s[2], Segment::Text(x) if x.contains("fn x()") && x.contains("fim")));
        assert_eq!(s[3], Segment::Mermaid("graph TD".into()));
        // Still streaming: the open fence stays prose until it closes.
        assert!(matches!(&segments("x ```chart\n{")[0], Segment::Text(_)));
    }
}

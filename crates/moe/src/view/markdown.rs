
use gpui::{Context, ElementId};
use gpui_component::text::TextView;

use crate::app::Moe;
use crate::session::Session;
use super::*;

/// Rewrites `#<id>` references to existing board cards as `[#<id>](moe-card://<id>)` links,
/// skipping fenced code blocks, inline code spans, existing markdown links, and URL fragments.
fn linkify_card_refs(md: &str, cards: &std::collections::HashMap<i64, moe_db::Card>) -> String {
    if cards.is_empty() || !md.contains('#') {
        return md.to_string();
    }
    let mut out = String::with_capacity(md.len() + 32);
    let mut in_fence: Option<char> = None;

    for (line_idx, line) in md.split_inclusive('\n').enumerate() {
        let _ = line_idx;
        let trimmed = line.trim_start();
        if let Some(fc) = in_fence {
            out.push_str(line);
            if trimmed.starts_with(fc) && trimmed.chars().take_while(|&c| c == fc).count() >= 3 {
                in_fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = Some('`');
            out.push_str(line);
            continue;
        }
        if trimmed.starts_with("~~~") {
            in_fence = Some('~');
            out.push_str(line);
            continue;
        }

        let bytes = line.as_bytes();
        let mut i = 0;
        let mut code_ticks: usize = 0;
        let mut in_link_text = false;
        let mut in_link_dest = false;

        while i < bytes.len() {
            let b = bytes[i];
            // Inline code span toggle
            if b == b'`' && !in_link_dest {
                let start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                let count = i - start;
                if code_ticks == 0 {
                    code_ticks = count;
                } else if code_ticks == count {
                    code_ticks = 0;
                }
                out.push_str(&line[start..i]);
                continue;
            }
            if code_ticks > 0 {
                let ch = line[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            if in_link_dest {
                let ch = line[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                if ch == ')' {
                    in_link_dest = false;
                }
                continue;
            }
            if b == b'[' {
                // Only treat as markdown link if there's a closing `](` ahead on this line.
                if line[i..].contains("](") {
                    in_link_text = true;
                }
                out.push('[');
                i += 1;
                continue;
            }
            if b == b']' && in_link_text {
                in_link_text = false;
                out.push(']');
                i += 1;
                if i < bytes.len() && bytes[i] == b'(' {
                    in_link_dest = true;
                    out.push('(');
                    i += 1;
                }
                continue;
            }
            if b == b'#' && !in_link_text {
                let prev_ok = if i == 0 {
                    true
                } else {
                    let prev = line[..i].chars().next_back().unwrap();
                    !(prev.is_alphanumeric() || matches!(prev, '_' | '#' | '/' | '&' | '\\'))
                };
                if prev_ok {
                    let mut j = i + 1;
                    while j < bytes.len() && bytes[j].is_ascii_digit() {
                        j += 1;
                    }
                    let digit_len = j - (i + 1);
                    let next_ok = j == bytes.len() || !line[j..].chars().next().unwrap().is_alphanumeric();
                    if (1..=6).contains(&digit_len)
                        && next_ok
                        && let Ok(id) = line[i + 1..j].parse::<i64>()
                        && cards.contains_key(&id)
                    {
                        out.push_str(&format!("[#{id}](moe-card://{id})"));
                        i = j;
                        continue;
                    }
                }
            }
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

pub(super) fn leading_card_id(s: &Session) -> Option<i64> {
    if let Some(id) = s.card_id {
        return Some(id);
    }
    let rest = s.display_title().trim_start().strip_prefix('#')?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() { None } else { digits.parse().ok() }
}

impl Moe {
    pub(super) fn md_view(&self, id: ElementId, text: &str, cx: &mut Context<Self>) -> TextView {
        let linked = linkify_card_refs(text, &self.cards_by_id);
        let entity = cx.entity();
        let entity_tip = entity.clone();
        TextView::markdown(id, linked)
            .selectable(true)
            .link_tooltip(move |url, window, cx| {
                if let Some(cid) = url.strip_prefix("moe-card://").and_then(|s| s.parse::<i64>().ok())
                    && let Some(pop) = entity_tip.read(cx).card_popover_for(cid)
                {
                    return cx.new(|_| pop).into();
                }
                gpui_component::tooltip::Tooltip::new(url.clone()).build(window, cx)
            })
            .on_link_click(move |url, _, _, cx| {
                if let Some(cid) = url.strip_prefix("moe-card://").and_then(|s| s.parse::<i64>().ok()) {
                    entity.update(cx, |m, cx| m.open_card_ref(cid, cx));
                } else {
                    cx.open_url(url);
                }
            })
    }
}

#[cfg(test)]
mod note_tests {

    #[test]
    fn linkify_card_refs_rewrites_known_cards_and_skips_code_and_links() {
        let mut cards = std::collections::HashMap::new();
        for id in [12, 16, 28] {
            cards.insert(
                id,
                moe_db::Card {
                    id,
                    project: "/tmp/moe".into(),
                    title: format!("Card {id}"),
                    spec: String::new(),
                    lane: "done".into(),
                    urgent: false,
                    session_key: None,
                    branch: None,
                    worktree: None,
                    lease_epoch: 0,
                    lease_until: None,
                    heartbeat_at: None,
                    attempts: 0,
                    heal_attempts: 0,
                    budget_tokens: None,
                    spent_tokens: 0,
                    external_id: None,
                    note: None,
                    created_at: 0,
                    updated_at: 0,
                },
            );
        }
        assert_eq!(
            super::linkify_card_refs("A regra do #28 continua (#16) e **#12**.", &cards),
            "A regra do [#28](moe-card://28) continua ([#16](moe-card://16)) e **[#12](moe-card://12)**."
        );
        assert_eq!(
            super::linkify_card_refs("Ignore `#28`, #999, foo#16, https://a.b/#12 and [#16](https://x).", &cards),
            "Ignore `#28`, #999, foo#16, https://a.b/#12 and [#16](https://x)."
        );
        assert_eq!(
            super::linkify_card_refs("```\n#28\n```\nFora #28", &cards),
            "```\n#28\n```\nFora [#28](moe-card://28)"
        );
    }
}

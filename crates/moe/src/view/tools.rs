use std::time::Duration;

use gpui::{AnyElement, Context, ElementId, FontWeight, IntoElement, div};
use gpui_component::shimmer::ShimmerText;
use gpui_component::{h_flex, v_flex};
use moe_core::{Diff, Tool, ToolStatus, one_line};

use crate::app::Moe;
use crate::ph;
use crate::session::Session;
use crate::theme::{Pal, z};
use super::*;

/// A tool's one-line text; an MCP call reads like Claude's: "Used backboard: list tasks".
fn tool_text(i: &moe_i18n::I18n, t: &Tool, base: &str) -> String {
    let title = if t.command.is_some() { moe_adapters::display_command(&t.title) } else { t.title.clone() };
    let title = one_line(&title.replace(base, ""));
    if t.server.is_none() {
        return title;
    }
    let key = match t.status {
        ToolStatus::Done => "mcp-used",
        ToolStatus::Failed => "mcp-use-failed",
        ToolStatus::Pending | ToolStatus::Running => "mcp-using",
    };
    i.ta(key, &[("label", title.into())])
}

/// A step's label like Claude Code's: a quiet verb ("Ran", "Read", "Failed to read"; shimmering
/// while it runs) and the subject in full ink: a command's description or the command, a file, a
/// subagent's description. Other tools (MCP calls say "Used …" themselves) are one text.
pub(super) fn tool_label(i: &moe_i18n::I18n, t: &Tool, base: &str, p: &Pal, id: &ElementId) -> AnyElement {
    let text = tool_text(i, t, base);
    let agent = t.title.strip_prefix("Agent: ");
    let (verb, meta) = match t.kind.as_str() {
        _ if t.server.is_some() => (None, text),
        _ if let Some(d) = agent => (Some("verb-agent"), one_line(d)),
        "execute" => (Some("verb-ran"), text),
        "read" | "edit" => {
            let meta = text.split_once(' ').map_or(text.as_str(), |(_, r)| r).to_string();
            (Some(if t.kind == "read" { "verb-read" } else { "verb-edited" }), meta)
        }
        _ => (None, text),
    };
    let live = matches!(t.status, ToolStatus::Pending | ToolStatus::Running);
    let shimmer = |s: String| ShimmerText::new(s).id(id.clone()).highlight_color(p.text).duration(Duration::from_millis(3000));
    let Some(verb) = verb else {
        return div().min_w_0().truncate().when(live, |d| d.child(shimmer(meta.clone()))).when(!live, |d| d.child(meta.clone())).into_any_element();
    };
    let verb = i.t(&match t.status {
        ToolStatus::Failed => format!("{verb}-failed"),
        ToolStatus::Pending | ToolStatus::Running => format!("{verb}-live"),
        ToolStatus::Done => verb.to_string(),
    });
    h_flex()
        .gap(z(5.))
        .min_w_0()
        .child(div().flex_none().text_color(p.subtle).when(live, |d| d.child(shimmer(verb.clone()))).when(!live, |d| d.child(verb.clone())))
        .child(div().min_w_0().truncate().text_color(p.text).child(meta))
        .into_any_element()
}

/// Claude Code's caption for a settled group of steps: "Ran 3 commands, read 2 files, used a tool",
/// a failure as "(1 failed)" on its part, past 3 parts "and 4 more actions".
pub(super) fn steps_summary(i: &moe_i18n::I18n, tools: &[&Tool]) -> String {
    use moe_core::StepWork as W;
    let failed = |meta: String, n: usize| if n == 0 { meta } else { i.ta("sum-failed", &[("meta", meta.into()), ("n", n.into())]) };
    let (parts, more) = moe_core::step_counts(tools);
    let mut words: Vec<String> = parts
        .iter()
        .map(|c| {
            let n = ("n", c.n.into());
            let meta = match &c.work {
                W::Commands => i.ta("sum-ran", &[n]),
                W::Reads => i.ta("sum-read", &[n]),
                W::Edits => i.ta("sum-edited", &[n]),
                W::Searches => i.t("sum-searched"),
                W::Fetches => i.ta("sum-fetched", &[n]),
                W::Subagents => i.ta("sum-agents", &[n]),
                W::Server(s) => i.ta("sum-used", &[n, ("name", s.clone().into())]),
                W::Tools => i.ta("sum-other", &[n]),
            };
            failed(meta, c.failed)
        })
        .collect();
    words.extend(more.map(|m| failed(i.ta("sum-more", &[("n", m.n.into())]), m.failed)));
    let s = words.join(", ");
    let mut c = s.chars();
    c.next().map_or(s.clone(), |f| f.to_uppercase().chain(c).collect())
}

impl Moe {
    /// The card for a call to one of Moe's own tools (None: draw the generic row).
    fn moe_card_for(&self, t: &Tool) -> Option<crate::moe_cards::MoeCard> {
        use crate::moe_cards::{Lookup, State};
        if t.server.as_deref() != Some("moe") {
            return None;
        }
        let state = match t.status {
            ToolStatus::Pending | ToolStatus::Running => State::Live,
            ToolStatus::Done => State::Done,
            ToolStatus::Failed => State::Failed,
        };
        let card_title = |n: i64| self.cards_by_id.get(&n).map(|c| c.title.clone());
        let session = |v: &serde_json::Value| {
            let (key, num) = (v.as_str(), v.as_u64().or_else(|| v.as_str().and_then(|k| k.parse().ok())));
            self.sessions.iter().find(|s| key.is_some_and(|k| s.key == k) || num == Some(s.id)).map(|s| (s.id, s.card_id, s.display_title().to_string()))
        };
        crate::moe_cards::card(t.name.as_deref()?, t.input.as_ref().unwrap_or(&serde_json::Value::Null), &t.output, state, &Lookup { card_title: &card_title, session: &session })
    }

    /// A Moe card row: icon, headline, card title, lane chip(s); a note under it (2 lines, all of
    /// it when open). A click focuses the card or session; the caret opens the details.
    pub(super) fn moe_card_header(&self, c: &crate::moe_cards::MoeCard, k: u64, open: bool, sid: u64, idx: usize, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        use crate::moe_cards::Target;
        let (i, p) = (&self.i18n, *p);
        let args: Vec<(&str, moe_i18n::Value)> = c.args.iter().map(|(n, v)| (*n, if *n == "what" && v.starts_with("mc-") { i.t(v).into() } else { v.clone().into() })).collect();
        let headline = i.ta(&c.key, &args).trim_end().to_string();
        let tint = if c.failed { p.red } else { p.muted };
        let chip = |lane: &str| {
            let a = crate::board_view::lane_accent(lane, &p);
            div().flex_none().px(z(7.)).rounded_full().text_size(z(12.)).text_color(a).bg(a.opacity(0.14)).child(i.t(&format!("lane-{lane}")))
        };
        let target = c.target.clone();
        let headline_el: AnyElement = if c.live {
            ShimmerText::new(headline).id(eid("mc-sh", k)).highlight_color(p.text).duration(Duration::from_millis(3000)).into_any_element()
        } else {
            headline.into_any_element()
        };
        let main = h_flex()
            .id(eid("mc", k))
            .flex_1()
            .min_w_0()
            .gap(z(8.))
            .when(target.is_some(), gpui::Styled::cursor_pointer)
            .child(icon(c.icon, 15., tint))
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(if c.failed { p.red } else { p.text }).child(headline_el))
            .when_some(c.title.clone(), |d, t| d.child(div().min_w_0().truncate().text_color(p.muted).child(t)))
            .when_some(c.lane.clone(), |d, (from, to)| {
                d.when(!from.is_empty(), |d| d.child(chip(&from)).child(icon(ph!("caret-right"), 12., p.subtle))).child(chip(&to))
            })
            .on_click(cx.listener(move |this, _, _, cx| match &target {
                Some(Target::Card(n)) => this.open_card_ref(*n, cx),
                Some(Target::Session(s)) => {
                    this.board = None;
                    this.select(*s, cx);
                }
                None => {}
            }));
        let has_more = c.detail.is_some();
        v_flex()
            .w_full()
            .gap(z(3.))
            .px(z(10.))
            .py(z(6.))
            .rounded(z(8.))
            .border_1()
            .border_color(if c.failed { p.red.opacity(0.5) } else { p.line })
            .text_size(z(14.))
            .line_height(z(20.))
            .child(
                h_flex().gap(z(8.)).child(main).child(
                    div()
                        .id(eid("mc-caret", k))
                        .flex_none()
                        .cursor_pointer()
                        .child(icon(if open { ph!("caret-down") } else { ph!("caret-right") }, 14., p.subtle))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, idx, cx))),
                ),
            )
            .when_some(c.detail.clone(), |d, t| {
                d.child(div().ml(z(23.)).text_size(z(13.)).line_height(z(18.)).text_color(if c.failed { p.red } else { p.subtle }).when(!open, |d| d.line_clamp(2)).child(t)).when(!has_more, |d| d)
            })
            .into_any_element()
    }

    /// One step like Claude Code's: no icon, the label shimmering while it runs, "Failed" in red
    /// when it failed; open, it shows Input and Output.
    pub(super) fn tool(&self, s: &Session, idx: usize, t: &Tool, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, idx), *p);
        let base = format!("{}/", s.cwd.display());
        let rel = |x: &str| x.replace(&base, "");
        let open = self.open.contains(&(sid, idx));
        let mono = cx.theme().mono_font_family.clone();
        let live = matches!(t.status, ToolStatus::Pending | ToolStatus::Running);
        let (rem, add) = t.diffs.iter().map(Diff::stats).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        let label = tool_label(i, t, &base, &p, &eid("tool-sh", k));
        // A running subagent: "<latest tool> · <count>", or finished step count when collapsed.
        let activity = if live {
            t.activity.as_ref().map(|(name, n)| {
                let name = if name.chars().count() > 24 { name.chars().take(23).collect::<String>() + "…" } else { name.clone() };
                format!("{name} · {n}")
            })
        } else if !t.subagent_steps.is_empty() {
            Some(i.ta("subagent-steps", &[("n", (t.subagent_steps.len() as i64).into())]))
        } else {
            None
        };
        let mcard = self.moe_card_for(t);
        let generic = h_flex()
            .id(eid("tool", k))
            .gap(z(8.))
            .min_h(z(24.))
            .cursor_pointer()
            .text_size(z(14.))
            .line_height(z(20.))
            .text_color(p.muted)
            .hover(move |st| st.text_color(p.text))
            .child(label)
            .when(t.status == ToolStatus::Failed, |d| d.child(div().flex_none().text_color(p.red).child(i.t("tool-failed"))))
            .when_some(activity, |d, a| d.child(div().flex_none().text_color(p.subtle).child(a)))
            .when(add + rem > 0, |d| {
                d.child(h_flex().gap(z(4.)).text_size(z(12.)).font_family(mono.clone()).child(div().text_color(p.green).child(format!("+{add}"))).child(div().text_color(p.red).child(format!("−{rem}"))))
            })
            .child(icon(if open { ph!("caret-down") } else { ph!("caret-right") }, 14., p.subtle))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, idx, cx)));
        let header: AnyElement = match &mcard {
            Some(c) => self.moe_card_header(c, k, open, sid, idx, &p, cx),
            None => generic.into_any_element(),
        };
        if !open {
            return v_flex().w_full().child(header).into_any_element();
        }
        let folder = format!("~/…/{} $", s.folder());
        let out_tail: String = {
            let lines: Vec<&str> = t.output.lines().collect();
            let from = lines.len().saturating_sub(400);
            lines[from..].join("\n")
        };
        let heading = |key: &str| div().text_size(z(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(i.t(key));
        let card = || v_flex().w_full().min_w_0().rounded(z(8.)).border_1().border_color(p.border).overflow_hidden().font_family(mono.clone()).text_size(z(13.)).line_height(z(19.));
        let has_output = !out_tail.is_empty() || !t.diffs.is_empty() || !t.images.is_empty();
        let input = iobox::input_text(t);
        let in_lang = input.as_deref().map(|x| iobox::lang_for(t, x, true)).unwrap_or_default();
        let out_lang = iobox::lang_for(t, &out_tail, false);
        // The dialog shows both in full, the output as the transcript keeps it.
        let sections: Vec<(String, String, String)> = input.iter().map(|x| (i.t("tool-input"), x.clone(), in_lang.clone()))
            .chain((!t.output.is_empty()).then(|| (i.t("tool-output"), t.output.clone(), iobox::lang_for(t, &t.output, false)))).collect();
        let (dlg_title, expand_tip) = (one_line(&t.title.replace(&base, "")), i.t("tool-expand"));
        let expand = (!sections.is_empty()).then(|| {
            div().id(eid("expand", k)).flex_none().cursor_pointer().child(icon(ph!("arrows-out"), 14., p.subtle))
                .hover(move |st| st.opacity(0.7))
                .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(expand_tip.clone()).build(window, cx))
                .on_click(cx.listener(move |_, _, window, cx| iobox::open_tool_dialog(window, cx, dlg_title.clone(), sections.clone(), k)))
        });
        // The button sits in the Input heading, or in the Output one when there is no Input.
        let (in_btn, out_btn) = if input.is_some() { (expand, None) } else { (None, expand) };
        // Claude's result: "Input" only when there is one (cut to a few lines; the dialog has the rest), then "Output" (max-h 400 px).
        let body = v_flex()
            .w_full()
            .min_w_0()
            .mt(z(6.))
            .gap(z(6.))
            .when(!t.subagent_steps.is_empty(), |d| {
                let steps_title = i.ta("subagent-steps", &[("n", (t.subagent_steps.len() as i64).into())]);
                let mono_s = mono.clone();
                d.child(div().text_size(z(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(steps_title))
                    .child(
                        v_flex()
                            .id(eid("substeps", k))
                            .w_full()
                            .min_w_0()
                            .max_h(z(240.))
                            .overflow_y_scroll()
                            .rounded(z(8.))
                            .border_1()
                            .border_color(p.border)
                            .bg(p.code_bg)
                            .p(z(8.))
                            .gap(z(4.))
                            .children(t.subagent_steps.iter().enumerate().map(|(si, st)| {
                                let status_ic: AnyElement = if !st.done {
                                    crate::spinner::ispinner(eid("substep", k * 1000 + si as u64), 11., p.muted).into_any_element()
                                } else if st.failed {
                                    icon(ph!("x"), 11., p.red).into_any_element()
                                } else {
                                    icon(ph!("check"), 11., p.green).into_any_element()
                                };
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .gap(z(8.))
                                    .items_center()
                                    .text_size(z(12.))
                                    .child(status_ic)
                                    .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(if st.failed { p.red } else { p.text }).child(st.name.clone()))
                                    .when_some(st.detail.as_ref(), |row, det| {
                                        row.child(div().flex_1().min_w_0().truncate().font_family(mono_s.clone()).text_size(z(11.5)).text_color(p.subtle).child(rel(det)))
                                    })
                            })),
                    )
            })
            .when_some(input.clone(), |d, c| {
                let (shown, _) = iobox::compact(&c, iobox::INPUT_LINES);
                // Keep the prompt inside the text flow, so wrapped lines use the whole card.
                let shown = if t.command.is_some() { format!("{folder} {shown}") } else { shown };
                d.child(h_flex().justify_between().items_center().child(heading("tool-input")).children(in_btn))
                    .child(card().child(div().id(eid("in", k)).w_full().min_w_0().px(z(12.)).py(z(8.))
                        .child(div().w_full().min_w_0().max_h(z(160.)).overflow_hidden().child(iobox::code_inline(eid("in-t", k), &shown, &in_lang)))))

            })
            .child(h_flex().justify_between().items_center().child(heading("tool-output")).children(out_btn))
            .when(!has_output, |d| d.child(div().text_size(z(13.)).text_color(p.subtle).child(i.t(if live { "tool-waiting" } else { "tool-no-output" }))))
            .when(!out_tail.is_empty() && t.diffs.is_empty(), |d| {
                d.child(iobox::scroll_box(format!("io-out-{sid}-{}", t.id), 400., iobox::code(eid("out", k), &out_tail, &out_lang)))
            })
            .when(!t.diffs.is_empty() || !t.images.is_empty(), |d| {
                d.child(card().children(t.diffs.iter().map(|df| diff_view(df, rel(&df.path), &p)))
                    .when(!t.images.is_empty(), |d| d.child(h_flex().p(z(10.)).gap(z(8.)).flex_wrap().children(t.images.iter().map(|im| self.thumb(im, 320., &p))))))
            });
        v_flex().w_full().child(header).child(body).into_any_element()
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn steps_summary_reads_like_claude() {
        use moe_core::{Tool, ToolStatus};
        use moe_i18n::{I18n, Lang};
        let t = |kind: &str, status| Tool { id: String::new(), title: "x".into(), kind: kind.into(), status, command: None, output: String::new(), diffs: vec![], images: vec![], server: None, name: None, input: None, activity: None, subagent_steps: vec![] };
        let ok = ToolStatus::Done;
        let ts = [t("execute", ok), t("read", ok), t("execute", ToolStatus::Failed), t("read", ok), t("execute", ok), t("other", ok)];
        let refs: Vec<&Tool> = ts.iter().collect();
        assert_eq!(super::steps_summary(&I18n::new(Lang::En), &refs), "Ran 3 commands (1 failed), read 2 files, used a tool");
        assert_eq!(super::steps_summary(&I18n::new(Lang::PtBr), &refs), "Executou 3 comandos (1 com falha), leu 2 arquivos, usou 1 ferramenta");
        let many = [t("execute", ok), t("read", ok), t("edit", ok), t("search", ok), t("fetch", ok)];
        let refs: Vec<&Tool> = many.iter().collect();
        assert_eq!(super::steps_summary(&I18n::new(Lang::PtBr), &refs), "Executou 1 comando, leu 1 arquivo, editou 1 arquivo, e mais 2 ações");
    }
}

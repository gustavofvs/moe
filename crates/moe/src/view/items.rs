use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnyElement, Context, FontWeight, IntoElement, div,
    ease_out_quint, relative};
use gpui_component::button::Button;
use gpui_component::shimmer::ShimmerText;
use gpui_component::text::TextView;
use gpui_component::{Icon, h_flex, v_flex};
use moe_core::{Decision, Item, Next, Segment, Step, StepStatus, Tool};

use crate::app::{Moe, TranscriptView, decision_text};
use crate::ph;
use crate::session::{Session, ago};
use crate::spinner::ispinner;
use crate::theme::{Pal, z};
use super::*;

/// Detects legacy saved duplicate error strings (`"{msg}\n\n**Error:** {msg}"` or `"**Error:** {msg}"`).
pub(super) fn legacy_error_text(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("**Error:** ") {
        let rest = rest.trim();
        return (!rest.is_empty()).then_some(rest);
    }
    let (before, after) = trimmed.split_once("\n\n**Error:** ")?;
    let (before, after) = (before.trim(), after.trim());
    (before == after && !after.is_empty()).then_some(after)
}

impl Moe {
    pub(super) fn item(&self, s: &Session, idx: usize, it: &Item, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let k = key(s.id, idx);
        let sid = s.id;
        let p = *p;
        match it {
            Item::User { text, system: Some(kind), .. } => {
                // Moe's own messages to the agent: one compact, expandable row.
                let open = self.open.contains(&(sid, idx));
                let label = match kind.as_str() {
                    "orchestrator" => i.t("sys-orchestrator"),
                    "worker" => i.t("sys-worker"),
                    _ => text.lines().next().unwrap_or_default().trim_start_matches("[moe] ").to_string(),
                };
                let more = kind != "note" || text.lines().count() > 1;
                // "[moe] card #N … moved A → B: note" reads as a card; queued notes (joined with
                // "\n[moe] ") get one card each. Any other line keeps the compact row.
                let moves: Vec<Option<crate::moe_cards::Moved>> = if kind == "note" {
                    text.split("\n[moe] ").enumerate().map(|(n, seg)| crate::moe_cards::moved(&if n == 0 { seg.to_string() } else { format!("[moe] {seg}") })).collect()
                } else {
                    vec![]
                };
                let mcards: Vec<crate::moe_cards::MoeCard> = if !moves.is_empty() && moves.iter().all(Option::is_some) {
                    moves
                        .into_iter()
                        .flatten()
                        .map(|m| crate::moe_cards::MoeCard {
                            icon: ph!("columns"),
                            key: "mc-moved".into(),
                            args: vec![("n", format!("#{}", m.id))],
                            title: Some(m.title),
                            lane: Some((m.from, m.to)),
                            detail: m.note,
                            failed: false,
                            live: false,
                            target: Some(crate::moe_cards::Target::Card(m.id)),
                        })
                        .collect()
                } else {
                    vec![]
                };
                if !mcards.is_empty() {
                    let cards: Vec<AnyElement> = mcards.iter().enumerate().map(|(n, c)| self.moe_card_header(c, k.wrapping_add(n as u64 * 1_000_003), open, sid, idx, &p, cx)).collect();
                    return v_flex().w_full().gap(z(6.)).children(cards).into_any_element();
                }
                v_flex()
                    .w_full()
                    .gap(z(6.))
                    .child(
                        h_flex()
                            .id(eid("sys", k))
                            .gap(z(8.))
                            .min_w_0()
                            .text_size(z(14.))
                            .text_color(p.subtle)
                            .when(more, |d| d.cursor_pointer().hover(move |st| st.text_color(p.muted)).on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, idx, cx))))
                            .child(icon(if kind == "note" { ph!("lightning") } else { ph!("tree-structure") }, 14., p.subtle))
                            .child(div().min_w_0().truncate().child(label))
                            .when(more, |d| d.child(icon(if open { ph!("caret-down") } else { ph!("caret-right") }, 13., p.subtle))),
                    )
                    .child(reveal(
                        eid("sysc", k),
                        open && more,
                        div().ml(z(22.)).pl(z(12.)).border_l_2().border_color(p.line).text_size(z(13.)).line_height(z(19.)).text_color(p.muted).child(self.md_view(eid("sysmd", k), text, cx)),
                    ))
                    .into_any_element()
            }
            Item::User { text, images, at, .. } => {
                let ago_text = (*at > 0).then(|| ago(std::time::UNIX_EPOCH + Duration::from_secs(*at)));
                let copy_text = text.clone();
                let act = |id: &'static str, ic: &'static str, tip: String| {
                    div()
                        .id(eid(id, k))
                        .size(z(22.))
                        .rounded(z(5.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |st| st.bg(p.hover))
                        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                        .child(icon(ic, 16., p.subtle))
                };
                v_flex()
                    .group("umsg")
                    .w_full()
                    .items_end()
                    .gap(z(4.))
                    .child(self.user_bubble(eid("umd", k), text, images, &p, cx))
                    // Claude's footer under your message, on hover: time, fork, retry, edit, copy.
                    .child(
                        h_flex()
                            .invisible()
                            .group_hover("umsg", gpui::Styled::visible)
                            .gap(z(2.))
                            .text_size(z(13.))
                            .text_color(p.subtle)
                            .when_some(ago_text, |d, a| d.child(div().pr(z(6.)).child(i.ta("ago", &[("t", a.into())]))))
                            .child(act("u-fork", ph!("git-fork"), i.t("u-fork")).on_click(cx.listener(move |this, _, _, cx| this.fork_at(sid, idx, cx))))
                            .child(act("u-rewind", ph!("clock"), i.t("u-rewind")).on_click(cx.listener(move |this, _, window, cx| this.open_rewind_dialog(sid, idx, window, cx))))
                            .child(act("u-retry", ph!("arrow-clockwise"), i.t("u-retry")).on_click(cx.listener(move |this, _, _, cx| this.retry(sid, idx, cx))))
                            .child(act("u-edit", ph!("pencil-simple"), i.t("u-edit")).on_click(cx.listener(move |this, _, window, cx| this.edit_message(sid, idx, window, cx))))
                            .child(act("u-copy", ph!("copy-simple"), i.t("u-copy")).on_click(cx.listener(move |_, _, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()))))),
                    )
                    .into_any_element()
            }
            Item::Agent { text, images } => {
                // Legacy sessions saved duplicate rate-limit / API error text inside Item::Agent: render them with the nice error card too.
                if images.is_empty()
                    && let Some(err_msg) = legacy_error_text(text)
                {
                    return self.error_card(s, idx, err_msg, &p, cx);
                }
                let copy_code = i.t("act-copy-content");
                let streaming_last = s.running && idx + 1 == s.t.items.len();
                let segs = self.get_cached_segments(sid, idx).unwrap_or_else(|| Arc::new(moe_core::segments(text)));
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(z(8.))
                    .text_size(z(15.))
                    .line_height(z(22.))
                    // Keep rich items in the transcript while Markdown arrives in engine chunks.
                    .children(segs.iter().enumerate().map(|(n, seg)| match seg {
                        Segment::Text(t) => self.md_view(eid("md", k * 64 + n as u64), t, cx)
                            .stream_fade(streaming_last)
                            .code_block_actions({
                                let copy_code = copy_code.clone();
                                move |block, _, _| {
                                    let code = block.code().to_string();
                                    Button::new("copy-code").ghost().xsmall().icon(Icon::empty().path(ph!("copy-simple")))
                                        .tooltip(copy_code.clone())
                                        .on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone())))
                                }
                            })
                            .into_any_element(),
                        Segment::Chart(c) => chart_view(c, k * 64 + n as u64, &p),
                        Segment::Svg(svg) => svg_view(svg, 420.),
                        Segment::Mermaid(src) => mermaid_view(src, &p, cx.theme().mono_font_family.clone()),
                    }))
                    .when(!images.is_empty(), |d| d.child(h_flex().gap(z(8.)).flex_wrap().children(images.iter().map(|im| self.thumb(im, 360., &p)))))
                    .into_any_element()
            }
            Item::Thought { text } => self.thought(s, idx, text, &p, cx),
            Item::Tool(t) => self.tool(s, idx, t, &p, cx),
            Item::Plan(steps) => self.plan(k, steps, &p),
            Item::Permission(perm) => self.permission(sid, idx, perm, &p, cx),
            Item::Orchestrator { decision: Decision::Done, .. } => div().into_any_element(),
            Item::Orchestrator { decision, sent } => {
                let color = match decision {
                    Decision::Done => p.green,
                    Decision::Continue(Next::FixNow { .. }) => p.red,
                    Decision::Continue(Next::Verify) => p.amber,
                    Decision::Continue(_) => p.acc,
                    Decision::Stop { .. } => p.subtle,
                };
                h_flex()
                    .gap(z(8.))
                    .text_size(z(13.))
                    .text_color(color)
                    .child(icon(ph!("tree-structure"), 14., color))
                    .child(div().flex_1().min_w_0().child(decision_text(i, decision)))
                    .when(matches!(decision, Decision::Continue(_)) && !*sent, |d| {
                        d.child(Button::new(eid("orch-send", k)).primary().xsmall().label(i.t("orch-send")).on_click(cx.listener(move |this, _, _, cx| this.send_suggestion(sid, idx, cx))))
                    })
                    .into_any_element()
            }
            Item::Artifact { id, version } => self.artifact_card(s, id, *version, &p, cx),
            Item::Compact { done: false, idle, .. } => h_flex()
                .gap(z(8.))
                .text_size(z(15.))
                .text_color(p.subtle)
                .child(thinking_glyph(eid("cglyph", k), p.acc))
                .child(ShimmerText::new(self.i18n.t(if *idle { "compacting-idle" } else { "compacting" })).id(eid("compact-sh", k)).highlight_color(p.text).duration(Duration::from_millis(3000)))
                .into_any_element(),
            Item::Compact { from, to, idle, .. } => {
                let saved = to.and_then(|t| (*from > t).then_some(*from - t));
                let label = match (*idle, saved, *from) {
                    (true, Some(s), _) => self.i18n.ta("compacted-idle-saved", &[("tokens", tokens_text(s).into())]),
                    (true, None, f) if f > 0 => self.i18n.ta("compacted-idle-from", &[("tokens", tokens_text(f).into())]),
                    (true, None, _) => self.i18n.t("compacted-idle"),
                    (false, Some(s), _) => self.i18n.ta("compacted-saved", &[("tokens", tokens_text(s).into())]),
                    (false, None, f) if f > 0 => self.i18n.ta("compacted-from", &[("tokens", tokens_text(f).into())]),
                    (false, None, _) => self.i18n.t("compacted"),
                };
                h_flex()
                    .gap(z(10.))
                    .py(z(4.))
                    .child(div().flex_1().h(z(1.)).bg(p.line))
                    .child(div().text_size(z(13.)).text_color(p.subtle).child(label))
                    .child(div().flex_1().h(z(1.)).bg(p.line))
                    .into_any_element()
            }
            Item::Migrated { from, to } => h_flex()
                .gap(z(10.))
                .py(z(4.))
                .child(div().flex_1().h(z(1.)).bg(p.line))
                .child(
                    h_flex()
                        .gap(z(6.))
                        .items_center()
                        .text_size(z(12.5))
                        .text_color(p.subtle)
                        .child(icon(ph!("arrows-left-right"), 12., p.subtle))
                        .child(self.i18n.ta("migrated-divider", &[("from", from.clone().into()), ("to", to.clone().into())])),
                )
                .child(div().flex_1().h(z(1.)).bg(p.line))
                .into_any_element(),
            Item::Chapter { title } => h_flex()
                .gap(z(10.))
                .py(z(4.))
                .child(div().flex_1().h(z(1.)).bg(p.line))
                .child(div().text_size(z(12.)).font_weight(FontWeight::SEMIBOLD).text_color(p.subtle).child(title.clone()))
                .child(div().flex_1().h(z(1.)).bg(p.line))
                .into_any_element(),
            Item::Error { text } => self.error_card(s, idx, text, &p, cx),
            Item::TurnEnd { secs, stop } => {
                let plan = s.t.items[..idx].iter().rev().take_while(|x| !matches!(x, Item::User { .. })).find_map(|x| if let Item::Plan(p) = x { Some(p) } else { None });
                h_flex()
                    .gap(z(6.))
                    .text_size(z(13.))
                    .text_color(p.subtle)
                    .child(i.ta("worked-for", &[("secs", secs_text(*secs).into())]))
                    .when_some(plan, |d, plan| {
                        let done = plan.iter().filter(|x| x.status == StepStatus::Done).count();
                        d.child("›").child(i.ta("steps", &[("done", done.into()), ("total", plan.len().into())]))
                    })
                    .when(stop != "end_turn", |d| d.child("·").child(stop.clone()))
                    .into_any_element()
            }
        }
    }

    /// Styled, deduplicated error callout (rate limits, connection failures, turn errors).
    fn error_card(&self, s: &Session, idx: usize, text: &str, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, idx), *p);
        let lower = text.to_lowercase();
        let is_limit = lower.contains("limit") || lower.contains("credits") || lower.contains("quota") || lower.contains("rate");
        let is_conn = lower.contains("exited") || lower.contains("connect") || lower.contains("timed out") || lower.contains("network");
        let (headline, tone, ic) = if is_limit {
            (i.t("err-rate-limit"), p.amber, ph!("clock"))
        } else if is_conn {
            (i.t("err-connection"), p.red, ph!("warning-circle"))
        } else {
            (i.t("err-generic"), p.red, ph!("warning-circle"))
        };
        let parts: Vec<&str> = text.split(" · ").map(str::trim).filter(|s| !s.is_empty()).collect();
        let (main_msg, meta) = match parts.split_first() {
            Some((first, rest)) if !rest.is_empty() => ((*first).to_string(), rest.iter().map(|x| (*x).to_string()).collect::<Vec<_>>()),
            _ => (text.trim().to_string(), vec![]),
        };
        let retry_idx = (!s.running).then(|| {
            s.t.items[..idx].iter().rposition(|it| matches!(it, Item::User { system: None, .. }))
        }).flatten();
        let copy_str = text.trim().to_string();
        h_flex()
            .w_full()
            .items_start()
            .gap(z(12.))
            .px(z(14.))
            .py(z(12.))
            .rounded(z(12.))
            .border_1()
            .border_color(tone.opacity(0.32))
            .bg(tone.opacity(if p.dark { 0.09 } else { 0.06 }))
            .child(
                div()
                    .size(z(28.))
                    .flex_none()
                    .rounded(z(8.))
                    .bg(tone.opacity(0.16))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(ic, IC_SM, tone)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(z(5.))
                    .child(div().text_size(z(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(tone).child(headline))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(z(14.))
                            .line_height(z(20.))
                            .text_color(p.text)
                            .child(TextView::markdown(eid("errmsg", k), main_msg).selectable(true)),
                    )
                    .when(!meta.is_empty(), |d| {
                        d.child(
                            h_flex()
                                .pt(z(2.))
                                .gap(z(6.))
                                .flex_wrap()
                                .children(meta.into_iter().map(|tag| {
                                    div()
                                        .px(z(8.))
                                        .py(z(2.))
                                        .rounded(z(6.))
                                        .bg(tone.opacity(0.13))
                                        .text_size(z(12.))
                                        .text_color(p.muted)
                                        .child(tag)
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap(z(2.))
                    .when_some(retry_idx, |d, uidx| {
                        d.child(
                            cds_icon_btn(eid("err-retry", k), ph!("arrow-clockwise"), IC_SM, false, true, i.t("u-retry"), p)
                                .size(z(24.))
                                .on_click(cx.listener(move |this, _, _, cx| this.retry(sid, uidx, cx))),
                        )
                    })
                    .child(
                        cds_icon_btn(eid("err-copy", k), ph!("copy-simple"), IC_SM, false, true, i.t("u-copy"), p)
                            .size(z(24.))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_str.clone()));
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Thought disclosure: hidden when empty & settled (cleans up legacy empty thoughts),
    /// shimmering live while streaming, and always expandable with selectable Markdown body.
    fn thought(&self, s: &Session, idx: usize, text: &str, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, idx), *p);
        let trimmed = text.trim();
        let streaming = s.running && idx + 1 == s.t.items.len();
        if trimmed.is_empty() && !streaming {
            return div().into_any_element();
        }
        let expanded = self.thinking_expanded || self.view_mode != TranscriptView::Normal;
        let open = !trimmed.is_empty() && ((streaming || expanded) ^ self.open.contains(&(sid, idx)));
        let preview = |t: &str, last: bool| {
            let mut parts = t.split('\n').map(str::trim).filter(|x| !x.is_empty());
            let x = if last { parts.next_back() } else { parts.next() };
            x.map_or_else(|| i.t(if last { "thinking" } else { "thought" }), str::to_string)
        };
        let label: AnyElement = if streaming {
            div()
                .min_w_0()
                .truncate()
                .child(ShimmerText::new(preview(trimmed, true)).id(eid("think-sh", k)).highlight_color(p.text).duration(Duration::from_millis(3000)))
                .into_any_element()
        } else if open {
            div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(i.t("thought")).into_any_element()
        } else {
            h_flex()
                .min_w_0()
                .gap(z(6.))
                .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(p.muted).child(i.t("thought")))
                .child(div().min_w_0().truncate().text_color(p.subtle).child(preview(trimmed, false)))
                .into_any_element()
        };
        v_flex()
            .w_full()
            .child(
                h_flex()
                    .id(eid("th", k))
                    .gap(z(6.))
                    .py(z(2.))
                    .min_w_0()
                    .text_size(z(14.))
                    .line_height(z(20.))
                    .text_color(p.subtle)
                    .child(label)
                    .when(!trimmed.is_empty(), |d| {
                        d.cursor_pointer()
                            .hover(move |st| st.text_color(p.text))
                            .child(icon(if open { ph!("caret-down") } else { ph!("caret-right") }, IC_SM, p.subtle))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, idx, cx)))
                    }),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .id(eid("thb", k))
                        .mt(z(4.))
                        .ml(z(4.))
                        .pl(z(12.))
                        .max_h(z(260.))
                        .overflow_y_scroll()
                        .border_l_2()
                        .border_color(p.line)
                        .text_size(z(13.5))
                        .line_height(z(20.))
                        .text_color(p.muted)
                        .child(self.md_view(eid("thmd", k), trimmed, cx)),
                )
            })
            .into_any_element()
    }

    /// A disclosure for consecutive tool calls. The live group shows its current step.
    pub(super) fn steps(&self, s: &Session, from: usize, to: usize, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, from), *p);
        let items = &s.t.items[from..to];
        let tools: Vec<&Tool> = items.iter().filter_map(|x| if let Item::Tool(t) = x { Some(t) } else { None }).collect();
        // The turn this group belongs to ended if a TurnEnd follows before the next user message.
        let ended = s.t.items[to..].iter().take_while(|x| !matches!(x, Item::User { .. })).find_map(|x| if let Item::TurnEnd { secs, .. } = x { Some(*secs) } else { None });
        // Only the newest group is live; earlier ones in a running turn are settled.
        let live = ended.is_none() && s.running && to == s.t.items.len();
        // Groups share the first row's transcript index, but disclosure states are independent.
        let group = usize::MAX - 4 - from;
        let open = self.open.contains(&(sid, group)) ^ (self.view_mode == TranscriptView::Verbose);
        let base = format!("{}/", s.cwd.display());
        // Claude: live → the current step, shimmering; settled → a summary of what was done
        // ("Ran 4 commands, read 2 files, used backboard"). Time only past a minute.
        let label: AnyElement = if live {
            let current = tools.last().map(|t| tool_label(i, t, &base, &p, &eid("steps-sh", k)));
            let secs = s.turn_started.map_or(0, |t| t.elapsed().as_secs());
            h_flex()
                .gap(z(6.))
                .min_w_0()
                .children(current)
                .when(secs >= 60, |d| d.child(div().text_color(p.subtle).child(secs_text(secs))))
                .into_any_element()
        } else {
            let mut text = steps_summary(i, &tools);
            if let Some(secs) = ended.filter(|s| *s >= 60) {
                text = format!("{text} · {}", secs_text(secs));
            }
            div().min_w_0().truncate().child(text).into_any_element()
        };
        let header = h_flex()
            .id(eid("steps", k))
            .gap(z(6.))
            .rounded(z(5.))
            .py(z(2.))
            .cursor_pointer()
            .text_size(z(14.))
            .line_height(z(20.))
            .text_color(if open { p.text } else { p.muted })
            .hover(move |st| st.bg(p.hover).text_color(p.text))
            .child(label)
            .child(icon(if open { ph!("caret-down") } else { ph!("caret-right") }, 14., p.subtle))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, group, cx)));
        let mut list = v_flex().pt(z(4.)).pl(z(10.)).gap(z(2.)).border_l_1().border_color(p.line);
        if open {
            for (n, it) in items.iter().enumerate() {
                if let Item::Tool(t) = it {
                    list = list.child(self.tool(s, from + n, t, &p, cx));
                }
            }
        }
        v_flex().w_full().child(header).child(reveal(eid("stepsc", key(sid, from)), open, list)).into_any_element()
    }

    /// The plan card with a progress ring like Antigravity's, steps like Claude's task list.
    pub(super) fn plan(&self, k: u64, steps: &[Step], p: &Pal) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let done = steps.iter().filter(|s| s.status == StepStatus::Done).count();
        let total = steps.len().max(1);
        let (from, to) = (done.saturating_sub(1) as f32 / total as f32, done as f32 / total as f32);
        v_flex()
            .gap(z(4.))
            .p(z(14.))
            .rounded(z(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.card)
            .child(
                h_flex()
                    .gap(z(8.))
                    .text_size(z(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(ph!("list-checks"), 15., p.muted))
                    .child(i.t("plan"))
                    .child(div().flex_1())
                    .child(div().text_color(p.subtle).font_weight(FontWeight::NORMAL).child(i.ta("steps", &[("done", done.into()), ("total", steps.len().into())]))),
            )
            .child(
                div().h(z(3.)).my(z(4.)).w_full().rounded_full().bg(p.fill).child(div().h_full().rounded_full().bg(p.green).with_animation(
                    eid("planbar", k * 100 + done as u64),
                    Animation::new(Duration::from_millis(500)).with_easing(ease_out_quint()),
                    move |el, v| el.w(relative(from + (to - from) * v)),
                )),
            )
            .children(steps.iter().enumerate().map(|(n, st)| {
                let marker: AnyElement = match st.status {
                    StepStatus::Done => icon(ph!("check-circle"), 15., p.green).into_any_element(),
                    StepStatus::Running => ispinner(eid("stepsp", k * 100 + n as u64), 15., p.muted).into_any_element(),
                    StepStatus::Pending => div().size(z(13.)).m(z(1.)).rounded_full().border_1().border_color(p.subtle).into_any_element(),
                };
                h_flex()
                    .gap(z(10.))
                    .h(z(26.))
                    .text_size(z(14.))
                    .child(div().w(z(15.)).flex().justify_center().child(marker))
                    .child(div().when(st.status == StepStatus::Done, |d| d.line_through().text_color(p.subtle)).when(st.status == StepStatus::Running, |d| d.font_weight(FontWeight::MEDIUM)).child(st.content.clone()))
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn legacy_error_text_deduplicates_and_preserves_normal_text() {
        let dup = "You've hit your 5-hour limit · resets 9pm\n\n**Error:** You've hit your 5-hour limit · resets 9pm";
        assert_eq!(super::legacy_error_text(dup), Some("You've hit your 5-hour limit · resets 9pm"));
        assert_eq!(super::legacy_error_text("**Error:** Connection lost"), Some("Connection lost"));
        assert_eq!(super::legacy_error_text("Normal answer\n\n**Error:** Different"), None);
        assert_eq!(super::legacy_error_text("Just normal markdown"), None);
    }
}

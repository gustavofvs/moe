use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnyElement, Context, ElementId, FontWeight, Hsla, IntoElement, ObjectFit, SharedString, div,
    ease_out_quint, img, relative};
use gpui_component::shimmer::ShimmerText;
use gpui_component::{h_flex, v_flex};
use moe_core::{Img, Item, ToolStatus};

use crate::app::Moe;
use crate::ph;
use crate::spinner::ispinner;
use crate::theme::{Pal, z};
use super::*;

/// Transcript rows as item ranges: a run of tool calls is one row ("Worked for …"), turn ends have none.
pub(crate) fn transcript_rows(items: &[Item]) -> Vec<(usize, usize)> {
    let mut rows = vec![];
    let mut i = 0;
    while i < items.len() {
        let start = i;
        // A Moe card is its own row; it also ends the group of other tools before it.
        let plain = |it: &Item| matches!(it, Item::Tool(t) if !crate::moe_cards::is_card(t.server.as_deref(), t.name.as_deref()));
        if matches!(items[i], Item::Tool(_)) {
            if plain(&items[i]) {
                while i < items.len() && plain(&items[i]) {
                    i += 1;
                }
            } else {
                i += 1;
            }
            rows.push((start, i));
            continue;
        }
        if !matches!(items[i], Item::TurnEnd { .. }) {
            rows.push((start, i + 1));
        }
        i += 1;
    }
    rows
}

/// How to bring a list of `old` rows to `new`: `(at, old_end, new_count)` for `ListState::splice`
/// (the footer row is always replaced), or `None` when nothing changed.
pub(crate) fn list_splice(old: usize, new: usize) -> Option<(usize, usize, usize)> {
    if old == new {
        return None;
    }
    let keep = old.min(new).saturating_sub(1);
    Some((keep, old, new - keep))
}

impl Moe {
    /// The orchestrator's welcome: what it does, the board at a glance, ways to start.
    fn orchestrator_empty(&self, project: PathBuf, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let cards = self.project_cards(&project);
        let count = |l: &str| cards.iter().filter(|c| c.lane == l).count();
        let stat = |label: String, n: usize, color: Hsla| {
            v_flex()
                .items_center()
                .gap(z(2.))
                .px(z(16.))
                .py(z(10.))
                .rounded(z(12.))
                .bg(p.fill)
                .min_w(z(96.))
                .child(div().text_size(z(20.)).font_weight(FontWeight::SEMIBOLD).text_color(if n > 0 { color } else { p.subtle }).child(n.to_string()))
                .child(div().text_size(z(12.)).text_color(p.subtle).child(label))
        };
        let sugs = ["orch-sug-state", "orch-sug-fix", "orch-sug-plan", "orch-sug-review"];
        let pb = project.clone();
        v_flex()
            .w_full()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .items_center()
            .justify_center()
            .gap(z(16.))
            .px(z(GUTTER))
            // enter() spans the width: each piece centers itself inside it.
            .child(enter(
                div().flex().justify_center().child(div().size(z(64.)).rounded(z(18.)).bg(p.acc.opacity(0.14)).flex().items_center().justify_center().child(icon(ph!("tree-structure"), 30., p.acc))),
                eid("orch-e-i", 0),
            ))
            .child(enter(div().text_center().text_size(z(26.)).font_weight(FontWeight::SEMIBOLD).child(i.ta("orch-session", &[("name", self.project_name(&project).into())])), eid("orch-e-t", 0)))
            .child(enter(div().flex().justify_center().child(div().w_full().max_w(z(560.)).text_center().text_color(p.muted).child(i.t("orch-empty-sub"))), eid("orch-e-s", 0)))
            .child(enter(
                h_flex()
                    .w_full()
                    .justify_center()
                    .flex_wrap()
                    .id("orch-e-board")
                    .gap(z(8.))
                    .cursor_pointer()
                    .child(stat(i.t("lane-inbox"), count("inbox"), p.text))
                    .child(stat(i.t("lane-building"), count("building") + count("validating"), p.acc))
                    .child(stat(i.t("lane-needs_you"), count("needs_you"), p.amber))
                    .child(stat(i.t("lane-ready"), count("ready"), p.green))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_board(pb.clone(), cx))),
                eid("orch-e-b", 0),
            ))
            .child(h_flex().w_full().gap(z(8.)).flex_wrap().justify_center().max_w(z(640.)).children(sugs.iter().enumerate().map(|(n, k)| {
                let text = i.t(k);
                let fill = text.clone();
                div()
                    .id(eid("orch-sug", n as u64))
                    .px(z(12.))
                    .py(z(7.))
                    .rounded(z(999.))
                    .border_1()
                    .border_color(p.border)
                    .text_size(z(13.))
                    .text_color(p.muted)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.hover).text_color(p.text))
                    .child(text)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let v = fill.clone();
                        this.composer.update(cx, |s, cx| {
                            s.set_value(v, window, cx);
                            s.focus(window, cx);
                        });
                    }))
            })))
            .into_any_element()
    }

    fn hero(&self, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let sugs = ["sug-build", "sug-review", "sug-audit", "sug-feature"];
        let p = *p;
        v_flex()
            .w_full()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .items_center()
            .justify_center()
            .gap(z(14.))
            .px(z(GUTTER))
            .child(enter(div().flex().justify_center().child(img("moe/mark.png").size(z(56.))), eid("hero-i", 0)))
            .child(enter(div().text_center().text_size(z(26.25)).font_weight(FontWeight::SEMIBOLD).child(i.t("hero-title")), eid("hero-t", 0)))
            .child(enter(div().text_center().text_color(p.muted).child(i.ta("hero-sub-in", &[("name", self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().into())])), eid("hero-s", 0)))
            .child(h_flex().w_full().max_w(z(COLUMN)).gap(z(8.)).flex_wrap().justify_center().children(sugs.iter().enumerate().map(|(n, k)| {
                let text = i.t(k);
                let fill = text.clone();
                div()
                    .id(eid("sug", n as u64))
                    .px(z(12.))
                    .py(z(7.))
                    .rounded(z(999.))
                    .border_1()
                    .border_color(p.border)
                    .text_size(z(13.))
                    .text_color(p.muted)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.hover).text_color(p.text))
                    .child(text)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let v = fill.clone();
                        this.composer.update(cx, |s, cx| {
                            s.set_value(v, window, cx);
                            s.focus(window, cx);
                        });
                    }))
                    .with_animation(eid("sug-in", n as u64), Animation::new(Duration::from_millis(300 + n as u64 * 70)).with_easing(ease_out_quint()), gpui::Styled::opacity)
            })))
            .into_any_element()
    }

    pub(super) fn chat(&mut self, p: &Pal, gutter: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let Some(sid) = self.current else { return self.hero(p, cx) };
        let Some(si) = self.sessions.iter().position(|s| s.id == sid) else { return self.hero(p, cx) };
        if self.sessions[si].t.items.is_empty() && !self.sessions[si].connecting {
            return self.hero(p, cx);
        }
        // An orchestrator nobody has talked to yet (or just /clear-ed): its own welcome.
        if self.sessions[si].role == "coordinator"
            && !self.sessions[si].running
            && !self.sessions[si].connecting
            && self.sessions[si].t.items.iter().all(|it| matches!(it, Item::User { system: Some(_), .. }))
        {
            let cwd = self.sessions[si].cwd.clone();
            return self.orchestrator_empty(cwd, p, cx);
        }
        let gutter_px = gutter;
        let p = *p;
        let s = &self.sessions[si];
        let rows = std::rc::Rc::new(transcript_rows(&s.t.items)); // once per frame; the row builder below reuses it
        let count = rows.len() + 1; // + the footer (working indicator, queued messages)
        let key = (sid, self.thinking_expanded, self.view_mode);
        if self.list_key != Some(key) {
            self.list_key = Some(key);
            self.list.reset(count);
            self.list.set_follow_mode(gpui::FollowMode::Tail);
        } else if let Some((at, old, new)) = list_splice(self.list.item_count(), count) {
            self.list.splice(at..old, new);
        }
        // Scrolling up drops the tail-follow (list does it); reaching the bottom again brings it back.
        self.follow = self.list.is_following_tail();
        let p_copy = p;
        let tip_latest = self.i18n.t("chat-latest");
        // Only the rows in (or near) the viewport are built, so a long transcript costs what's visible.
        let body = gpui::list(
            self.list.clone(),
            cx.processor(move |this, ix: usize, _window, cx| {
                let Some(si) = this.sessions.iter().position(|s| s.id == sid) else { return div().into_any_element() };
                tracing::trace!(row = ix, of = rows.len(), "transcript row built");
                let is_match = this.chat_find_open && this.chat_find_matches.contains(&ix);
                let is_active_match = this.chat_find_open && this.chat_find_matches.get(this.chat_find_idx) == Some(&ix);
                let inner = match rows.get(ix) {
                    Some(&(start, end)) => this.chat_row(si, start, end, ix == 0, &p, cx),
                    None => this.chat_footer(si, &p, cx),
                };
                div().w_full().flex().justify_center().child(
                    v_flex()
                        .w_full()
                        .max_w(z(COLUMN) + gutter_px * 2.)
                        .px(gutter_px)
                        .when(is_match, |d| {
                            d.rounded(z(10.))
                                .bg(p.amber.opacity(if is_active_match { 0.14 } else { 0.06 }))
                                .border_1()
                                .border_color(p.amber.opacity(if is_active_match { 0.55 } else { 0.22 }))
                        })
                        .child(inner),
                ).into_any_element()
            }),
        )
        .w_full()
        .h_full();
        let find_bar = self.chat_find_open.then(|| {
            let total = self.chat_find_matches.len();
            let count_txt = if total == 0 {
                "0 / 0".to_string()
            } else {
                format!("{} / {total}", self.chat_find_idx + 1)
            };
            h_flex()
                .id("chat-find-bar")
                .absolute()
                .top(z(10.))
                .right(z(16.))
                .w(z(310.))
                .px(z(8.))
                .py(z(5.))
                .gap(z(4.))
                .items_center()
                .rounded(z(10.))
                .bg(p_copy.card)
                .border_1()
                .border_color(p_copy.border)
                .shadow(p_copy.card_shadow())
                .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        this.close_chat_find(window, cx);
                    }
                }))
                .child(div().flex_1().min_w_0().child(gpui_component::input::Input::new(&self.chat_find).small().appearance(false)))
                .child(div().flex_none().text_size(z(11.5)).text_color(p_copy.subtle).child(count_txt))
                .child(
                    div()
                        .id("find-prev")
                        .size(z(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(z(5.))
                        .cursor_pointer()
                        .hover(move |st| st.bg(p_copy.hover))
                        .child(icon(ph!("arrow-up"), 12., p_copy.muted))
                        .on_click(cx.listener(|this, _, _, cx| this.step_chat_find(false, cx))),
                )
                .child(
                    div()
                        .id("find-next")
                        .size(z(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(z(5.))
                        .cursor_pointer()
                        .hover(move |st| st.bg(p_copy.hover))
                        .child(icon(ph!("arrow-down"), 12., p_copy.muted))
                        .on_click(cx.listener(|this, _, _, cx| this.step_chat_find(true, cx))),
                )
                .child(
                    div()
                        .id("find-close")
                        .size(z(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(z(5.))
                        .cursor_pointer()
                        .hover(move |st| st.bg(p_copy.hover))
                        .child(icon(ph!("x"), 12., p_copy.muted))
                        .on_click(cx.listener(|this, _, window, cx| this.close_chat_find(window, cx))),
                )
        });
        v_flex().relative().flex_1().min_h_0()
            .child(div().id("chat").flex_1().min_h_0().child(body))
            .when_some(find_bar, gpui::ParentElement::child)
            .when(!self.follow, |d| d.child(

                h_flex().absolute().bottom(z(10.)).left_0().right_0().justify_center().child(
                    div()
                        .id("chat-latest")
                        .size(z(30.))
                        .rounded_full()
                        .bg(p_copy.card)
                        .border_1()
                        .border_color(p_copy.border)
                        .shadow(p_copy.card_shadow())
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |st| st.bg(p_copy.hover).border_color(p_copy.subtle))
                        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip_latest.clone()).build(window, cx))
                        .child(icon(ph!("arrow-down"), IC_MD, p_copy.text))
                        .on_click(cx.listener(|this, _, _, cx| this.jump_to_latest(cx))),
                ),
            ))
            .into_any_element()
    }

    /// Builds one transcript row (an item, or a run of tool calls) after warming its images and markdown.
    fn chat_row(&mut self, si: usize, start: usize, end: usize, first: bool, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let sid = self.sessions[si].id;
        // Lazily warm only this row's uncached images and Agent markdown segments.
        let mut imgs: Vec<Img> = vec![];
        let mut segs: Vec<(usize, String)> = vec![];
        for (idx, it) in self.sessions[si].t.items.iter().enumerate().take(end).skip(start) {
            match it {
                Item::User { images, .. } => imgs.extend(images.iter().cloned()),
                Item::Agent { text, images } => {
                    imgs.extend(images.iter().cloned());
                    if legacy_error_text(text).is_none() && !self.has_cached_segments(sid, idx, text.len()) {
                        segs.push((idx, text.clone()));
                    }
                }
                Item::Tool(t) => imgs.extend(t.images.iter().cloned()),
                _ => {}
            }
        }
        imgs.retain(|im| self.texture_cached(im).is_none());
        for im in &imgs {
            self.texture(im);
        }
        for (idx, text) in segs {
            self.cached_segments(sid, idx, &text);
        }
        let s = &self.sessions[si];
        let total = s.t.items.len();
        let animate_from = if s.running { total.saturating_sub(2) } else { total };
        let it = &s.t.items[start];
        let row = if matches!(it, Item::Tool(_)) {
            match &s.t.items[start..end] {
                [Item::Tool(tool)] => self.tool(s, start, tool, p, cx),
                _ => self.steps(s, start, end, p, cx),
            }
        } else {
            self.item(s, start, it, p, cx)
        };
        let row = if start >= animate_from { enter(row, eid("row", key(sid, start))).into_any_element() } else { row };
        let top = if first { 24. } else if matches!(it, Item::User { .. }) { 18. } else { 9. };
        div().pt(z(top)).child(row).into_any_element()
    }

    /// Last list row: the "thinking" indicator and queued messages.
    fn chat_footer(&self, si: usize, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.sessions[si];
        let sid = s.id;
        let mut col = v_flex().w_full().gap(z(9.)).pt(z(9.)).pb(z(14.));

        // Claude shows its own indicator only when nothing else on screen is moving:
        // not while a tool runs, thinking streams or the answer is being written.
        let busy_elsewhere = match s.t.items.last() {
            Some(Item::Tool(t)) => matches!(t.status, ToolStatus::Running | ToolStatus::Pending),
            Some(Item::Thought { text }) => (s.running || s.t.awake.is_some()) && !text.trim().is_empty(),
            Some(Item::Agent { .. }) => s.running || s.t.awake.is_some(),
            Some(Item::Permission(p)) => p.answer.is_none(),
            Some(Item::Compact { done, .. }) => !done,
            _ => false,
        };
        // Also while a background task woke the agent after its turn (no prompt of Moe's).
        if (s.running || s.connecting || s.t.awake.is_some()) && !busy_elsewhere {
            let label = if s.connecting { self.i18n.ta("connecting", &[("name", s.agent.name().into())]) } else { String::new() };
            let secs = s.turn_started.map_or_else(|| s.t.awake.map_or(0, |a| moe_core::now_ms().saturating_sub(a) / 1000), |t| t.elapsed().as_secs());
            col = col.child(enter(
                h_flex()
                    .gap(z(8.))
                    .text_size(z(15.))
                    .text_color(p.subtle)
                    .child(thinking_glyph(eid("glyph", sid), p.acc))
                    .child(if s.connecting {
                        ShimmerText::new(label).id("working").highlight_color(p.text).duration(Duration::from_millis(3000)).into_any_element()
                    } else {
                        // Claude Code's rotating verbs instead of one fixed "Thinking…".
                        let verbs: Vec<SharedString> = self.i18n.t("thinking-verbs").split('|').map(|v| SharedString::from(format!("{}…", v.trim()))).collect();
                        let hl = p.text;
                        let len = verbs.len().max(1);
                        div()
                            .with_animation(eid("verbs", sid), Animation::new(Duration::from_millis(2600 * len as u64)).repeat(), move |el, v| {
                                let i = ((v * len as f32) as usize).min(len - 1);
                                el.child(ShimmerText::new(verbs.get(i).cloned().unwrap_or_default()).id("working").highlight_color(hl).duration(Duration::from_millis(2600)))
                            })
                            .into_any_element()
                    })
                    .when(secs >= 60, |d| d.child(div().child(secs_text(secs)))),
                eid("working", sid),
            ));
        }
        for message in s.queued.iter().filter(|m| m.system.is_none()) {
            let status = self.i18n.t(if message.steering { "queue-steering" } else { "queue-deferred" });
            col = col.child(
                v_flex().id(eid("pending-bubble", message.id)).w_full().items_end().gap(z(3.)).opacity(0.60)
                    .child(self.user_bubble(eid("pending-text", message.id), &message.text, &message.images, p, cx))
                    .child(div().text_size(z(12.)).text_color(p.muted).child(status)),
            );
        }
        col.into_any_element()
    }

    pub(super) fn user_bubble(&self, id: ElementId, text: &str, images: &[Img], p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .max_w(relative(0.85))
            .min_w_0()
            .gap(z(8.))
            .items_end()
            .when(!images.is_empty(), |d| d.child(h_flex().gap(z(6.)).flex_wrap().justify_end().children(images.iter().map(|im| self.thumb(im, 200., p)))))
            .when(!text.is_empty(), |d| {
                d.child(div().max_w_full().min_w_0().px(z(14.)).py(z(10.)).rounded(z(11.))
                    .border_1().border_color(p.acc.opacity(0.20)).bg(p.sel).text_size(z(14.5)).line_height(z(21.))
                    .child(self.md_view(id, text, cx)))
            })
    }

    /// The one image thumbnail: hover shows a larger preview, click opens an in-app dialog
    /// with Open (system viewer) and Download (save as).
    /// An image the decoder has no texture for falls back to the "[Image]" text.
    pub(super) fn thumb(&self, image: &Img, max: f32, p: &Pal) -> AnyElement {
        let Some(t) = self.texture_cached(image) else {
            return div().text_color(p.muted).child(self.i18n.ta("queue-images", &[("n", 1u64.into())])).into_any_element();
        };
        let (preview, dlg_tex, pal, file) = (t.clone(), t.clone(), *p, image.clone());
        let (dlg_title, open_l, dl_l) = (self.i18n.t("img-dialog-title"), self.i18n.t("img-open"), self.i18n.t("img-download"));
        div().id(eid("thumb", (Arc::as_ptr(&image.bytes).cast::<u8>() as u64).wrapping_mul(31).wrapping_add(max as u64)))
            .flex_none().rounded(z(8.)).overflow_hidden().border_1().border_color(p.border).cursor_pointer()
            .child(img(t).max_w(z(max)).max_h(z(max)).object_fit(ObjectFit::Contain))
            .tooltip(move |_, cx| cx.new(|_| ImgPreview(preview.clone(), pal)).into())
            .on_click(move |_, window, cx| {
                super::iobox::open_image_dialog(window, cx, dlg_tex.clone(), file.clone(), dlg_title.clone(), open_l.clone(), dl_l.clone());
            })
            .into_any_element()
    }

    /// Startup screen while plugins compile/load.
    pub(super) fn splash(&self, p: &Pal) -> AnyElement {
        let p = *p;
        let loading = self.plugins.shared.lock().unwrap().loading.clone();
        let text = match loading {
            Some(name) => self.i18n.ta("boot-plugin", &[("name", name.into())]),
            None => self.i18n.t("boot"),
        };
        v_flex()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .items_center()
            .justify_center()
            .gap(z(18.))
            .bg(p.content.opacity(1.))
            .child(img("moe/mark.png").size(z(96.)).with_animation("splash-mark", Animation::new(Duration::from_millis(600)).with_easing(ease_out_quint()), |el, v| el.opacity(v).size(z(84. + 12. * v))))
            .child(div().text_size(z(22.)).font_weight(FontWeight::SEMIBOLD).child("Moe"))
            .child(ispinner("splash-spinner", 20., p.muted))
            .child(div().text_size(z(13.)).text_color(p.subtle).child(text))
            .into_any_element()
    }
}

#[cfg(test)]
mod list_tests {
    use super::*;
    use moe_core::Tool;

    pub(super) fn tool() -> Item {
        Item::Tool(Tool { id: String::new(), title: String::new(), kind: String::new(), status: ToolStatus::Pending, command: None, output: String::new(), diffs: vec![], images: vec![], server: None, name: None, input: None, activity: None, subagent_steps: vec![] })
    }

    #[test]
    fn tool_runs_group_and_turn_end_has_no_row() {
        let items = vec![Item::Chapter { title: "a".into() }, tool(), tool(), Item::Chapter { title: "b".into() }, tool(), Item::TurnEnd { secs: 1, stop: String::new() }];
        assert_eq!(transcript_rows(&items), vec![(0, 1), (1, 3), (3, 4), (4, 5)]);
    }

    pub(super) fn named(server: &str, name: &str) -> Item {
        let Item::Tool(mut t) = tool() else { unreachable!() };
        t.server = Some(server.into());
        t.name = Some(name.into());
        Item::Tool(t)
    }

    #[test]
    fn moe_cards_are_their_own_rows_and_split_groups() {
        let bash = || named("shell", "bash");
        let items = vec![bash(), bash(), named("moe", "board_add"), bash(), bash()];
        assert_eq!(transcript_rows(&items), vec![(0, 2), (2, 3), (3, 5)]);
        let items = vec![named("moe", "board_add"), named("moe", "board_move")];
        assert_eq!(transcript_rows(&items), vec![(0, 1), (1, 2)]);
        // Unmapped moe tools and other servers' tools keep grouping.
        let items = vec![named("moe", "nope"), named("other", "board_add"), named("moe", "board_add")];
        assert_eq!(transcript_rows(&items), vec![(0, 2), (2, 3)]);
    }

    #[test]
    fn splice_replaces_footer_and_new_rows() {
        assert_eq!(list_splice(5, 5), None);
        assert_eq!(list_splice(5, 7), Some((4, 5, 3)));
        assert_eq!(list_splice(5, 3), Some((2, 5, 1)));
        assert_eq!(list_splice(0, 1), Some((0, 0, 1)));
    }
}

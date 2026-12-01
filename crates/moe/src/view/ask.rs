use std::time::Duration;

use gpui::{
    Animation, AnyElement, Context, FontWeight, IntoElement, div, pulsating_between};
use gpui_component::button::Button;
use gpui_component::input::self;
use gpui_component::text::TextView;
use gpui_component::{Icon, h_flex, v_flex};
use moe_core::permrules::Verdict;
use moe_core::{Permission, one_line};

use crate::app::{Moe, AskPick, AskUp, AskDown, AskEnter, AskSubmit};
use crate::ph;
use crate::theme::{Pal, z};
use super::*;

impl Moe {
    pub(super) fn permission(&self, sid: u64, idx: usize, perm: &Permission, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (k, p) = (key(sid, idx), *p);
        let mono = cx.theme().mono_font_family.clone();
        let waiting = perm.answer.is_none();
        let base = self.sessions.iter().find(|s| s.id == sid).map(|s| format!("{}/", s.cwd.display())).unwrap_or_default();
        if !perm.questions.is_empty() {
            return self.questions(sid, idx, perm, &p, cx);
        }
        // Once answered, a permission is history: one quiet line, not a card.
        if let Some(a) = &perm.answer {
            return h_flex()
                .gap(z(8.))
                .text_size(z(13.))
                .text_color(p.subtle)
                .child(icon(ph!("shield"), 13., p.subtle))
                .child(div().min_w_0().truncate().child(format!("{a} · {}", one_line(&moe_adapters::display_command(&perm.title).replace(&base, "")))))
                .into_any_element();
        }
        let card = v_flex()
            .gap(z(8.))
            .p(z(14.))
            .rounded(z(12.))
            .border_1()
            .border_color(p.amber.opacity(0.6))
            .bg(p.amber.opacity(0.06))
            .child(
                h_flex()
                    .gap(z(8.))
                    .text_size(z(14.))
                    .child(icon(ph!("shield"), 16., p.amber))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(i.t("permission")))
                    .child(div().min_w_0().truncate().text_color(p.muted).child(one_line(&moe_adapters::display_command(&perm.title).replace(&base, "")))),
            )
            .when_some(perm.command.clone(), |d, c| d.child(div().px(z(10.)).py(z(7.)).rounded(z(8.)).bg(p.code_bg).font_family(mono).text_size(z(13.)).child(c)))
            .child(match &perm.answer {
                Some(a) => div().text_size(z(13.)).text_color(p.subtle).child(format!("→ {a}")).into_any_element(),
                None => h_flex()
                    .gap(z(6.))
                    .children(perm.options.iter().enumerate().map(|(n, o)| {
                        let b = Button::new(eid("perm", k * 10 + n as u64)).small().label(o.name.clone()).on_click(cx.listener(move |this, _, _, cx| this.answer_permission(sid, idx, n, cx)));
                        if o.kind == "allow_once" { b.primary() } else { b.ghost() }
                    }))
                    // Persistent rules need the tool the request came from.
                    .when(perm.tool.as_deref().is_some_and(|t| perm.target.is_some() || !moe_core::permrules::takes_argument(t)), |d| {
                        d.child(Button::new(eid("permalways", k)).small().ghost().label(i.t("perm-always-project")).on_click(cx.listener(move |this, _, _, cx| this.answer_with_rule(sid, idx, Verdict::Allow, cx))))
                            .child(Button::new(eid("permnever", k)).small().ghost().label(i.t("perm-never")).on_click(cx.listener(move |this, _, _, cx| this.answer_with_rule(sid, idx, Verdict::Deny, cx))))
                    })
                    .into_any_element(),
            });
        if waiting {
            card.with_animation(eid("permpulse", k), Animation::new(Duration::from_millis(1600)).repeat().with_easing(pulsating_between(0.35, 0.9)), move |el, v| el.border_color(p.amber.opacity(v))).into_any_element()
        } else {
            card.into_any_element()
        }
    }

    /// Claude's `AskUserQuestion` card (Claude Desktop's `xR`): one question at a time, no header chip,
    /// options with a radio or checkbox and their key (1-9), "Other" with its own field, the picked
    /// option's markdown preview, Skip and Next / Submit; once answered, one line.
    fn questions(&self, sid: u64, idx: usize, perm: &Permission, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (k, p) = (key(sid, idx), *p);
        if let Some(a) = &perm.answer {
            return h_flex()
                .gap(z(8.))
                .text_size(z(13.))
                .text_color(p.subtle)
                .child(icon(ph!("chat-circle"), 13., p.subtle))
                .child(div().min_w_0().truncate().child(a.clone()))
                .into_any_element();
        }
        let (total, page) = (perm.questions.len(), perm.page.min(perm.questions.len() - 1));
        let x = &perm.questions[page];
        let (last, multi, n, cursor) = (perm.is_last(), x.multi, x.options.len(), perm.cursor);
        let ready = if last { perm.unanswered().is_none() } else { perm.answered(page) };
        let reason = if perm.answered(page) { i.ta("ask-unanswered", &[("n", (perm.unanswered().unwrap_or(0) + 1).into())]) } else { i.t("ask-choose") };
        let dismiss = perm.options.iter().position(|o| o.kind.starts_with("reject"));
        let preview = perm.preview(page).map(str::to_string);
        // Radio (single) or checkbox (multi), 16px, as Claude's `yR`.
        let mark = move |on: bool| {
            let d = div().flex_none().mt(z(2.)).size(z(16.)).border_1().flex().items_center().justify_center();
            let d = if multi { d.rounded(z(4.)) } else { d.rounded_full() };
            match (on, multi) {
                (false, _) => d.border_color(p.subtle),
                (true, true) => d.border_color(p.acc).bg(p.acc).child(icon(ph!("check"), 12., gpui::white())),
                (true, false) => d.border_color(p.acc).child(div().size(z(8.)).rounded_full().bg(p.acc)),
            }
        };
        let rows = x.options.iter().map(|(l, d)| (l.clone(), d.clone())).chain([(i.t("ask-other"), String::new())]).enumerate().map(|(o, (label, desc))| {
            let on = perm.is_picked(page, o);
            let row = h_flex()
                .id(eid("askopt", k * 100 + o as u64))
                .w_full()
                .items_start()
                .gap(z(10.))
                .px(z(14.))
                .py(z(12.))
                .cursor_pointer()
                .when(multi && cursor == o, |d| d.bg(p.hover))
                .hover(move |st| st.bg(p.hover))
                .child(mark(on))
                .child(v_flex().flex_1().min_w_0().gap(z(2.)).text_size(z(14.)).child(div().text_color(p.text).child(label)).when(!desc.is_empty(), |d| d.child(div().text_color(p.muted).child(desc))))
                .when(o < 9, |d| d.child(div().flex_none().text_size(z(12.)).text_color(p.subtle).child((o + 1).to_string())))
                .on_click(cx.listener(move |this, _, window, cx| this.pick_answer(sid, idx, o, window, cx)));
            v_flex()
                .child(row)
                .when(o == n && on, |d| d.child(div().pl(z(40.)).pr(z(14.)).pb(z(12.)).child(input::Input::new(&self.ask_other).small())))
                .when_some(preview.clone().filter(|_| on && o < n), |d, md| {
                    d.child(div().id(eid("askpv", k)).px(z(14.)).pb(z(12.)).max_h(z(240.)).overflow_y_scroll().text_size(z(14.)).text_color(p.muted).child(TextView::markdown(eid("askprevmd", k), md).selectable(true)))
                })
        });
        let pager = (total > 1).then(|| {
            let caret = |id, path, to: usize, inert: bool, tip: String| {
                Button::new(eid(id, k)).ghost().xsmall().icon(Icon::empty().path(path)).tooltip(tip).disabled(inert).on_click(cx.listener(move |this, _, window, cx| {
                    this.ask_focused(sid, idx, window, cx, |p| {
                        p.go(to);
                        false
                    });
                }))
            };
            h_flex()
                .flex_none()
                .gap(z(4.))
                .text_size(z(12.))
                .text_color(p.muted)
                .child(caret("askprev", ph!("caret-left"), page.saturating_sub(1), page == 0, i.t("ask-prev-q")))
                .child(i.ta("ask-of", &[("position", (page + 1).into()), ("count", total.into())]))
                .child(caret("asknext", ph!("caret-right"), page + 1, last, i.t("ask-next-q")))
        });
        v_flex()
            .id(eid("askcard", k))
            .key_context("AskCard")
            .track_focus(&self.ask_focus)
            .w_full()
            .max_w(z(480.))
            .rounded(z(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.card)
            .overflow_hidden()
            .on_action(cx.listener(move |this, a: &AskPick, window, cx| this.pick_answer(sid, idx, a.0, window, cx)))
            .on_action(cx.listener(move |this, _: &AskUp, window, cx| {
                this.ask(sid, idx, window, cx, |p| {
                    p.move_cursor(false);
                    false
                });
            }))
            .on_action(cx.listener(move |this, _: &AskDown, window, cx| {
                this.ask(sid, idx, window, cx, |p| {
                    p.move_cursor(true);
                    false
                });
            }))
            // Enter: a multi-select toggles the highlighted option; a single-select goes on (⌘Enter always does).
            .on_action(cx.listener(move |this, _: &AskEnter, window, cx| {
                if multi {
                    this.pick_answer(sid, idx, cursor, window, cx);
                } else {
                    this.ask(sid, idx, window, cx, Permission::next);
                }
            }))
            .on_action(cx.listener(move |this, _: &AskSubmit, window, cx| this.ask(sid, idx, window, cx, Permission::next)))
            .child(
                h_flex()
                    .items_start()
                    .gap(z(10.))
                    .px(z(14.))
                    .py(z(10.))
                    .bg(p.fill)
                    .child(div().flex_1().min_w_0().text_size(z(14.)).text_color(p.text).child(x.question.clone()))
                    .children(pager)
                    .when_some(dismiss, |d, o| {
                        d.child(Button::new(eid("askx", k)).ghost().xsmall().icon(Icon::empty().path(ph!("x"))).tooltip(i.t("ask-dismiss")).on_click(cx.listener(move |this, _, _, cx| this.answer_permission(sid, idx, o, cx))))
                    }),
            )
            .children(rows)
            .child(
                h_flex()
                    .justify_end()
                    .gap(z(8.))
                    .px(z(14.))
                    .pt(z(10.))
                    .pb(z(14.))
                    .child(Button::new(eid("askskip", k)).small().outline().label(i.t("ask-skip")).on_click(cx.listener(move |this, _, window, cx| this.ask_focused(sid, idx, window, cx, Permission::skip))))
                    .child(
                        Button::new(eid("asksend", k))
                            .small()
                            .primary()
                            .label(i.t(if last { "ask-submit" } else { "ask-next" }))
                            .disabled(!ready)
                            .when(!ready, |b| b.tooltip(reason))
                            .on_click(cx.listener(move |this, _, window, cx| this.ask_focused(sid, idx, window, cx, Permission::next))),
                    ),
            )
            .into_any_element()
    }
}

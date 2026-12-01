use std::time::Duration;

use gpui::{
    Animation, AnyElement, Context, ExternalPaths, FontWeight, IntoElement, div,
    ease_out_quint, img, pulsating_between, relative};
use gpui_component::button::Button;
use gpui_component::input::{self, Textarea};
use gpui_component::menu::PopupMenuItem;
use gpui_component::{Icon, h_flex, v_flex};

use crate::app::{Moe, QueueAction};
use crate::ph;
use crate::session::Session;
use crate::theme::{Pal, z};
use super::*;

/// Thumbnails a queued message shows before collapsing the rest into "+N".
const THUMBS_SHOWN: usize = 3;

fn extra_thumbs(n: usize) -> usize {
    n.saturating_sub(THUMBS_SHOWN)
}

impl Moe {
    /// The model picker: engine (before the first turn), model and effort in one menu.
    fn model_picker(&self, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let i = &self.i18n;
        let entity = cx.entity();
        let (agent, models, model, effort, locked) = match self.cur() {
            Some(s) => {
                let locked = s.client.is_some() || s.acp_id.is_some() || s.running || s.t.usage.turns > 0;
                let models = if crate::session::is_placeholder_models(&s.models) { self.models_for(s.agent) } else { s.models.clone() };
                (s.agent, models, s.model.clone(), s.effort.clone(), locked)
            }
            None => (self.agent, self.models_for(self.agent), self.new_model.clone(), self.new_effort.clone(), false),
        };
        let current = model.as_ref().and_then(|id| models.iter().find(|m| &m.id == id)).or(models.first()).cloned();
        // Claude shows "Opus 5.5 Alto": engine icon + model + effort; engine switcher inside the menu.
        let model_name = current.as_ref().map_or_else(|| agent.name().to_string(), |m| m.name.clone());
        let label = match &effort {
            Some(e) => format!("{model_name}  {}", i.t(&format!("effort-{e}"))),
            None => model_name,
        };
        let (agents_t, model_t, effort_t) = (i.t("pick-agent"), i.t("pick-model"), i.t("pick-effort"));
        let effort_names: std::collections::HashMap<String, String> = ["low", "medium", "high", "xhigh", "max", "minimal", "none"].iter().map(|e| ((*e).to_string(), i.t(&format!("effort-{e}")))).collect();
        Button::new("model-picker").ghost().small().child(
            h_flex()
                .gap(z(5.))
                .items_center()
                .child(img(format!("agents/{}.svg", agent.code())).size(z(13.)).flex_none())
                .child(div().text_color(p.text).child(label)),
        ).dropdown_menu(move |menu, _, _| {
            let mut menu = menu.min_w(z(220.));
            if locked {
                menu = menu.label(agent.name()).separator();
            } else {
                menu = menu.label(agents_t.clone());
                for a in moe_acp::AgentKind::ALL {
                    let e = entity.clone();
                    menu = menu.item(PopupMenuItem::new(a.name()).checked(a == agent).on_click(move |_, _, cx| e.update(cx, |m, cx| m.set_agent(a, cx))));
                }
                menu = menu.separator();
            }
            menu = menu.label(model_t.clone());
            for m in &models {
                let (e, id) = (entity.clone(), m.id.clone());
                let eff = effort.clone();
                menu = menu.item(PopupMenuItem::new(m.name.clone()).checked(current.as_ref().is_some_and(|c| c.id == m.id)).on_click(move |_, _, cx| {
                    let (id, eff) = (id.clone(), eff.clone());
                    e.update(cx, |m, cx| m.set_choice(Some(id), eff, cx));
                }));
            }
            if let Some(c) = current.as_ref().filter(|c| !c.efforts.is_empty()) {
                menu = menu.separator().label(effort_t.clone());
                for ef in &c.efforts {
                    let (e, id, ef2) = (entity.clone(), c.id.clone(), ef.clone());
                    menu = menu.item(PopupMenuItem::new(effort_names.get(ef).cloned().unwrap_or_else(|| ef.clone())).checked(effort.as_ref() == Some(ef)).on_click(move |_, _, cx| {
                        let (id, ef2) = (id.clone(), ef2.clone());
                        e.update(cx, |m, cx| m.set_choice(Some(id), Some(ef2), cx));
                    }));
                }
            }
            menu.max_h(z(420.)).scrollable(true)
        })
    }

    fn queue_band(&self, p: &Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.cur()?;
        let sid = s.id;
        let messages: Vec<_> = [true, false].into_iter().flat_map(|steering| {
            s.queued.iter().filter(move |m| m.steering == steering && m.system.is_none())
        }).collect();
        let first = messages.first()?;
        let i = &self.i18n;
        let header = h_flex().w_full().justify_between().gap(z(8.))
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(i.ta("queue-count", &[("n", (messages.len() as u64).into())])))
            .when(s.queue_collapsed, |d| d.child(h_flex().flex_1().min_w_0().overflow_hidden().gap(z(6.)).text_color(p.muted)
                .children(first.images.iter().take(THUMBS_SHOWN).map(|im| self.thumb(im, 20., p)))
                .when(extra_thumbs(first.images.len()) > 0, |d| d.child(format!("+{}", extra_thumbs(first.images.len()))))
                .child(div().min_w_0().truncate().child(first.text.clone()))))
            .child(Button::new("queue-toggle").ghost().xsmall()
                .icon(Icon::empty().path(if s.queue_collapsed { ph!("caret-down") } else { ph!("caret-up") }))
                .tooltip(i.t(if s.queue_collapsed { "queue-expand" } else { "queue-collapse" }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(s) = this.session_mut(sid) {
                        s.queue_collapsed = !s.queue_collapsed;
                        cx.notify();
                    }
                })));
        let entity = cx.entity();
        let labels = [(QueueAction::Edit, i.t("queue-edit")), (QueueAction::SendNow, i.t("queue-now")), (QueueAction::Remove, i.t("queue-remove"))];
        let rows = div().id("queue-rows").w_full().max_h(z(168.)).overflow_y_scroll().children(messages.iter().map(|m| {
            let mid = m.id;
            let entity = entity.clone();
            let labels = labels.clone();
            h_flex().id(eid("queue-row", mid)).items_center().w_full().gap(z(8.)).py(z(5.)).border_t_1().border_color(p.line)
                .child(icon(if m.steering { ph!("lightning") } else { ph!("clock") }, 15., if m.steering { p.acc } else { p.subtle }))
                .child(div().flex_1().min_w_0().line_clamp(2).child(m.text.clone()))
                .when(!m.images.is_empty(), |d| d.child(h_flex().flex_none().items_center().gap(z(4.)).children(m.images.iter().take(THUMBS_SHOWN).map(|im| self.thumb(im, 28., p)))
                    .when(extra_thumbs(m.images.len()) > 0, |d| d.child(div().text_color(p.muted).child(format!("+{}", extra_thumbs(m.images.len())))))))
                .when(m.steering, |d| d.child(Button::new(eid("queue-now", mid)).ghost().xsmall().icon(Icon::empty().path(ph!("paper-plane-tilt")))
                    .tooltip(i.t("queue-now")).disabled(m.changing)
                    .on_click(cx.listener(move |this, _, window, cx| this.queue_action(sid, mid, QueueAction::SendNow, window, cx)))))
                .child(Button::new(eid("queue-actions", mid)).ghost().xsmall().icon(Icon::empty().path(ph!("dots-three")))
                    .tooltip(i.t("queue-actions")).disabled(m.changing)
                    .dropdown_menu(move |mut menu, _, _| {
                        for (action, label) in &labels {
                            let entity = entity.clone();
                            let action = *action;
                            menu = menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, window, cx| {
                                entity.update(cx, |this, cx| this.queue_action(sid, mid, action, window, cx));
                            }));
                        }
                        menu
                    }))
        }));
        Some(v_flex().mb(z(7.)).px(z(11.)).py(z(4.)).rounded(z(10.)).border_1().border_color(p.line).bg(p.fill)
            .text_size(z(13.)).child(header).when(!s.queue_collapsed, |d| d.child(rows)).into_any_element())
    }

    pub(super) fn composer(&self, p: &Pal, gutter: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let running = self.cur().is_some_and(|s| s.running);
        let empty = self.composer.read(cx).value().trim().is_empty() && self.attachments.is_empty();
        let send_tip = i.t(if running { "queue-send" } else { "u-send" });
        let stop_tip = i.t("m-stop");
        let stop = div()
            .id("stop")
            .size(z(28.))
            .flex_none()
            .rounded(z(8.))
            .border_1()
            .border_color(p.border)
            .bg(p.hover)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |st| st.bg(p.fill).border_color(p.subtle))
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(stop_tip.clone()).build(window, cx))
            .child(icon(ph!("stop"), IC_SM, p.text))
            .on_click(cx.listener(|this, _, window, cx| this.stop(window, cx)));
        let enhance_seq = self.enhancing.as_ref().map(|e| e.seq);
        let is_enhancing = enhance_seq.is_some();
        let is_streaming = self.enhancing.as_ref().is_some_and(|e| e.streaming);
        let send_disabled = empty || is_enhancing;
        let send = div()
            .id("send")
            .size(z(28.))
            .flex_none()
            .rounded(z(8.))
            .flex()
            .items_center()
            .justify_center()
            .when(!send_disabled, |d| {
                d.bg(p.text)
                    .cursor_pointer()
                    .hover(move |st| st.opacity(0.88))
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
            })
            .when(send_disabled, |d| d.bg(p.hover.opacity(0.5)))
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(send_tip.clone()).build(window, cx))
            .child(icon(ph!("arrow-up"), IC_SM, if send_disabled { p.subtle.opacity(0.55) } else { p.content }));
        let mut atts = h_flex().gap(z(8.)).flex_wrap();
        for (n, im) in self.attachments.iter().enumerate() {
            atts = atts.child(
                div()
                    .relative()
                    .child(self.thumb(im, 72., &p))
                    .child(
                        div()
                            .id(eid("rm", n as u64))
                            .absolute()
                            .top(z(-6.))
                            .right(z(-6.))
                            .size(z(20.))
                            .rounded_full()
                            .bg(p.text)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .child(icon(ph!("x"), IC_XS, p.card))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if n < this.attachments.len() {
                                    this.attachments.remove(n);
                                }
                                cx.notify();
                            })),
                    )
                    .with_animation(eid("att", n as u64), Animation::new(Duration::from_millis(240)).with_easing(ease_out_quint()), gpui::Styled::opacity),
            );
        }
        let typed = self.composer.read(cx).value().to_string();
        // "/" lists the agent's commands and skills (slash.rs); Up/Down/Enter/Tab/Esc are caught below.
        let mark = crate::slash::popup(&typed).map_or('/', |(m, _)| m);
        let slash_list = (!is_enhancing).then(|| self.slash_items(cx)).filter(|c| !c.is_empty()).map(|cmds| {
            let sel = self.slash_sel.min(cmds.len() - 1);
            let mut list = v_flex()
                .id("slash-list")
                .mb(z(6.))
                .p(z(4.))
                .rounded(z(12.))
                .border_1()
                .border_color(p.border)
                .bg(p.card)
                .shadow(p.card_shadow())
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.slash_open = false;
                    cx.notify();
                }));
            for (n, c) in cmds.into_iter().enumerate() {
                let desc = if c.hint.is_empty() { c.description } else { format!("{} {}", c.hint, c.description) };
                list = list.child(
                    h_flex()
                        .id(eid("slash", n as u64))
                        .gap(z(10.))
                        .px(z(10.))
                        .py(z(6.))
                        .rounded(z(8.))
                        .cursor_pointer()
                        .when(n == sel, |d| d.bg(p.hover))
                        .hover(move |st| st.bg(p.hover))
                        .child(div().flex_none().text_size(z(14.)).text_color(p.text).child(format!("{mark}{}", c.name)))
                        .child(div().min_w_0().truncate().text_size(z(13.)).text_color(p.subtle).child(desc))
                        .on_click(cx.listener(move |this, _, window, cx| this.slash_pick(n, window, cx))),
                );
            }
            list
        });
        let clarify_open = self.enhance_clarify.is_some();
        let can_enhance = is_enhancing || clarify_open || !typed.trim().is_empty();
        let enhance_tip = i.t(if is_enhancing { "enhance-cancel" } else { "enhance-tip" });
        let enhance_btn = div()
            .id("enhance")
            .size(z(28.))
            .flex_none()
            .rounded(z(8.))
            .flex()
            .items_center()
            .justify_center()
            .when(clarify_open, |d| d.bg(p.acc.opacity(if p.dark { 0.2 } else { 0.14 })))
            .when(can_enhance, |d| {
                d.cursor_pointer()
                    .hover(move |st| st.bg(p.hover))
                    .on_click(cx.listener(|this, _, window, cx| this.enhance_prompt(window, cx)))
            })
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(enhance_tip.clone()).build(window, cx))
            .child(if is_enhancing {
                crate::spinner::ispinner("enhance-spinner", IC_SM, p.acc).into_any_element()
            } else {
                icon(ph!("lightning"), IC_SM, if can_enhance { p.acc } else { p.subtle.opacity(0.45) }).into_any_element()
            });
        let clarify_popover = self.enhance_clarify.as_ref().and_then(|c| {
            let total = c.questions.len();
            let page = c.page.min(total.saturating_sub(1));
            let q = c.questions.get(page)?;
            let multi = q.multi;
            let other_idx = q.options.len();
            let other_picked = c.is_picked(page, other_idx);
            let is_last = page + 1 >= total;
            let mark = move |on: bool| {
                let d = div().flex_none().size(z(15.)).border_1().flex().items_center().justify_center();
                let d = if multi { d.rounded(z(4.)) } else { d.rounded_full() };
                match (on, multi) {
                    (false, _) => d.border_color(p.subtle),
                    (true, true) => d.border_color(p.acc).bg(p.acc).child(icon(ph!("check"), 10., gpui::white())),
                    (true, false) => d.border_color(p.acc).child(div().size(z(7.)).rounded_full().bg(p.acc)),
                }
            };
            let pager = (total > 1).then(|| {
                h_flex()
                    .flex_none()
                    .gap(z(2.))
                    .items_center()
                    .text_size(z(11.5))
                    .text_color(p.muted)
                    .child(
                        Button::new("eclar-prev")
                            .ghost()
                            .xsmall()
                            .icon(Icon::empty().path(ph!("caret-left")))
                            .disabled(page == 0)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.enhance_clarify_page(page.saturating_sub(1), window, cx);
                            })),
                    )
                    .child(format!("{} / {total}", page + 1))
                    .child(
                        Button::new("eclar-next-p")
                            .ghost()
                            .xsmall()
                            .icon(Icon::empty().path(ph!("caret-right")))
                            .disabled(is_last)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.enhance_clarify_page(page + 1, window, cx);
                            })),
                    )
            });
            let option_rows = q
                .options
                .iter()
                .cloned()
                .chain(std::iter::once(i.t("ask-other")))
                .enumerate()
                .map(|(opt_idx, label)| {
                    let on = c.is_picked(page, opt_idx);
                    h_flex()
                        .id(("eclar-opt", page * 16 + opt_idx))
                        .w_full()
                        .items_center()
                        .gap(z(8.))
                        .px(z(10.))
                        .py(z(7.))
                        .rounded(z(8.))
                        .cursor_pointer()
                        .bg(if on { p.acc.opacity(if p.dark { 0.16 } else { 0.10 }) } else { p.chrome })
                        .border_1()
                        .border_color(if on { p.acc.opacity(0.65) } else { p.line })
                        .hover(move |st| st.bg(if on { p.acc.opacity(if p.dark { 0.22 } else { 0.14 }) } else { p.hover }))
                        .child(mark(on))
                        .child(div().flex_1().min_w_0().text_size(z(12.5)).text_color(p.text).child(label))
                        .on_click(cx.listener(move |this, _, window, cx| this.enhance_clarify_pick(opt_idx, window, cx)))
                });
            let card = v_flex()
                .id("enhance-clarify-popover")
                .w(z(460.))
                .max_w_full()
                .rounded(z(12.))
                .border_1()
                .border_color(p.acc.opacity(0.45))
                .bg(p.card)
                .shadow(p.card_shadow())
                .overflow_hidden()
                .child(
                    h_flex()
                        .w_full()
                        .px(z(12.))
                        .py(z(8.))
                        .gap(z(8.))
                        .items_center()
                        .bg(p.chrome)
                        .border_b_1()
                        .border_color(p.line)
                        .child(icon(ph!("lightning"), 14., p.acc))
                        .child(div().flex_1().text_size(z(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(i.t("enhance-clarify-title")))
                        .children(pager)
                        .child(
                            Button::new("eclar-x")
                                .ghost()
                                .xsmall()
                                .icon(Icon::empty().path(ph!("x")))
                                .on_click(cx.listener(|this, _, window, cx| this.enhance_clarify_cancel(window, cx))),
                        ),
                )
                .child(
                    v_flex()
                        .p(z(12.))
                        .gap(z(7.))
                        .child(div().text_size(z(13.5)).font_weight(FontWeight::MEDIUM).line_height(z(18.5)).text_color(p.text).child(q.question.clone()))
                        .children(option_rows)
                        .when(other_picked, |d| {
                            d.child(div().pt(z(2.)).child(input::Input::new(&self.enhance_other_input).small()))
                        }),
                )
                .child(
                    h_flex()
                        .w_full()
                        .px(z(12.))
                        .pb(z(10.))
                        .justify_end()
                        .gap(z(8.))
                        .child(
                            Button::new("eclar-cancel")
                                .outline()
                                .small()
                                .label(i.t("proj-cancel"))
                                .on_click(cx.listener(|this, _, window, cx| this.enhance_clarify_cancel(window, cx))),
                        )
                        .when(!is_last, |d| {
                            d.child(
                                Button::new("eclar-next")
                                    .outline()
                                    .small()
                                    .label(i.t("enhance-next"))
                                    .on_click(cx.listener(move |this, _, window, cx| this.enhance_clarify_page(page + 1, window, cx))),
                            )
                        })
                        .child(
                            Button::new("eclar-gen")
                                .primary()
                                .small()
                                .icon(Icon::empty().path(ph!("lightning")))
                                .label(i.t("enhance-generate"))
                                .on_click(cx.listener(|this, _, window, cx| this.enhance_clarify_submit(window, cx))),
                        ),
                );
            Some(
                v_flex()
                    .w_full()
                    .items_end()
                    .mb(z(4.))
                    .child(card)
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .pr(z(48.))
                            .child(icon(ph!("caret-down"), 14., p.acc.opacity(0.75))),
                    )
                    .with_animation(
                        "eclar-in",
                        Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                        |el, v| el.opacity(v).mt(z(-4. * (1. - v))),
                    ),
            )
        });
        let undo_tip = i.t("enhance-undo");
        let undo_enhance_btn = (self.enhance_original.is_some() && !is_enhancing).then(|| {
            div()
                .id("enhance-undo")
                .size(z(28.))
                .flex_none()
                .rounded(z(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |st| st.bg(p.hover))
                .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(undo_tip.clone()).build(window, cx))
                .child(icon(ph!("arrow-clockwise"), IC_SM, p.muted))
                .on_click(cx.listener(|this, _, window, cx| this.undo_enhance(window, cx)))
        });
        let cur_folder = self.cur().map_or_else(
            || self.cwd.file_name().map_or_else(|| self.cwd.display().to_string(), |n| n.to_string_lossy().into_owned()),
            Session::folder,
        );
        let cur_branch = self.cur().and_then(|s| s.branch_name.clone());
        let can_pick_folder = self.cur().is_none();
        let attach_btn = cds_icon_btn("attach", ph!("plus"), IC_MD, false, !is_enhancing, i.t("attach"), p)
            .size(z(28.))
            .rounded(z(8.))
            .when(!is_enhancing, |d| d.on_click(cx.listener(|this, _, _, cx| this.pick_images(cx))));
        let input_area: AnyElement = if is_enhancing && !is_streaming {
            let seq = enhance_seq.unwrap_or_default();
            let skel_line = |id: &'static str, w_frac: f32, ms: u64| {
                div()
                    .w(relative(w_frac))
                    .h(z(8.))
                    .rounded_full()
                    .bg(p.fill.opacity(0.85))
                    .overflow_hidden()
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .h_full()
                            .w(relative(0.35))
                            .rounded_full()
                            .bg(p.acc.opacity(0.20))
                            .with_animation(
                                eid(id, seq),
                                Animation::new(Duration::from_millis(ms)).repeat(),
                                |el, v| el.left(relative(-0.35 + 1.35 * v)),
                            ),
                    )
            };
            v_flex()
                .w_full()
                .min_h(z(46.))
                .justify_center()
                .gap(z(6.))
                .px(z(8.))
                .py(z(7.))
                .rounded(z(8.))
                .bg(p.fill.opacity(0.32))
                .with_animation(
                    eid("eblr", seq),
                    Animation::new(Duration::from_millis(1400))
                        .repeat()
                        .with_easing(pulsating_between(0.55, 0.95)),
                    gpui::Styled::opacity,
                )
                .child(skel_line("eskel1", 0.84, 1300))
                .child(skel_line("eskel2", 0.66, 1500))
                .child(skel_line("eskel3", 0.42, 1700))
                .into_any_element()
        } else if is_enhancing {
            let seq = enhance_seq.unwrap_or_default();
            div()
                .w_full()
                .child(Textarea::new(&self.composer).appearance(false).readonly(true))
                .with_animation(
                    eid("enhance-fade", seq),
                    Animation::new(Duration::from_millis(240)).with_easing(ease_out_quint()),
                    gpui::Styled::opacity,
                )
                .into_any_element()
        } else {
            Textarea::new(&self.composer).appearance(false).into_any_element()
        };
        let composer_card = v_flex()
            .id("composer")
            .key_context("Composer")
            .rounded(z(14.))
            .border_1()
            .when(!is_enhancing, |d| d.border_color(p.border))
            .bg(p.card)
            .shadow(p.card_shadow())
            .overflow_hidden()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.attach_paths(paths.paths(), cx)))
            .capture_action(cx.listener(|this, _: &input::MoveUp, _, cx| this.slash_key(cx, |t, cx| t.slash_move(-1, cx))))
            .capture_action(cx.listener(|this, _: &input::MoveDown, _, cx| this.slash_key(cx, |t, cx| t.slash_move(1, cx))))
            .capture_action(cx.listener(|this, _: &input::Escape, window, cx| {
                if this.enhance_clarify.is_some() {
                    this.enhance_clarify_cancel(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if this.enhancing.is_some() {
                    this.enhance_prompt(window, cx);
                    cx.stop_propagation();
                    return;
                }
                this.slash_key(cx, |t, cx| {
                    t.slash_open = false;
                    cx.notify();
                });
            }))
            .capture_action(cx.listener(|this, _: &input::Enter, window, cx| {
                if this.enhancing.is_some() {
                    cx.stop_propagation();
                    return;
                }
                let sel = this.slash_sel;
                this.slash_key(cx, |t, cx| t.slash_pick(sel, window, cx));
            }))
            .capture_action(cx.listener(|this, _: &input::IndentInline, window, cx| {
                let sel = this.slash_sel;
                this.slash_key(cx, |t, cx| t.slash_pick(sel, window, cx));
                this.suggest_accept(window, cx); // no-op unless empty with no popup
            }))
            .capture_action(cx.listener(|this, _: &input::MoveRight, window, cx| this.suggest_accept(window, cx)))
            .capture_action(cx.listener(|this, _: &input::Paste, _, cx| {
                if this.paste_image(cx) {
                    cx.stop_propagation();
                }
            }))
            .when(!self.attachments.is_empty(), |d| d.child(atts.px(z(12.)).pt(z(10.)).pb(z(4.))))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .when(typed.contains('\n'), gpui::Styled::items_end)
                    .when(!typed.contains('\n'), gpui::Styled::items_center)
                    .gap(z(6.))
                    .px(z(8.))
                    .py(z(7.))
                    .child(attach_btn)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(z(15.))
                            .child(input_area),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .items_center()
                            .gap(z(4.))
                            .children(undo_enhance_btn)
                            .child(enhance_btn)
                            .when(running, |d| d.child(stop))
                            .when(!running || !empty, |d| d.child(send)),
                    ),
            );
        let composer_el: AnyElement = if is_enhancing {
            composer_card
                .with_animation(
                    "enhance-border-glow",
                    Animation::new(Duration::from_millis(1400))
                        .repeat()
                        .with_easing(pulsating_between(0.35, 0.9)),
                    move |el, v| el.border_color(p.acc.opacity(v)),
                )
                .into_any_element()
        } else {
            composer_card.into_any_element()
        };
        // New Claude Code composer: clean floating rounded input pill + external chin bar beneath.
        div()
            .w_full()
            .max_w(z(COLUMN) + gutter * 2.)
            .mx_auto()
            .px(gutter)
            .pt(z(6.))
            .pb(z(10.))
            .when_some(slash_list, gpui::ParentElement::child)
            .when_some(clarify_popover, gpui::ParentElement::child)
            .children(self.queue_band(&p, cx))
            .child(composer_el)
            .child(
                // External chin row below the composer card, matching Claude Desktop's new Code composer.
                h_flex()
                    .w_full()
                    .min_w_0()
                    .h(z(28.))
                    .items_center()
                    .justify_between()
                    .gap(z(8.))
                    .px(z(4.))
                    .pt(z(4.))
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap(z(12.))
                            .text_size(z(12.5))
                            .text_color(p.muted)
                            .child(
                                h_flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(z(5.))
                                    .child(icon(ph!("laptop"), IC_SM, p.muted))
                                    .child(i.t("this-computer")),
                            )
                            .child(
                                h_flex()
                                    .id("chin-folder")
                                    .min_w_0()
                                    .items_center()
                                    .gap(z(5.))
                                    .px(z(4.))
                                    .py(z(2.))
                                    .rounded(z(6.))
                                    .when(can_pick_folder, |d| {
                                        d.cursor_pointer()
                                            .hover(move |st| st.bg(p.hover).text_color(p.text))
                                            .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx)))
                                    })
                                    .child(icon(ph!("folder-simple"), IC_SM, p.muted))
                                    .child(div().min_w_0().truncate().child(cur_folder)),
                            )
                            .when_some(cur_branch, |d, b| {
                                d.child(
                                    h_flex()
                                        .min_w_0()
                                        .items_center()
                                        .gap(z(5.))
                                        .text_color(p.subtle)
                                        .child(icon(ph!("git-branch"), IC_SM, p.subtle))
                                        .child(div().min_w_0().truncate().max_w(z(140.)).child(b)),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .items_center()
                            .gap(z(4.))
                            .child(self.model_picker(&p, cx))
                            .child(self.mode_picker(&p, cx))
                            .child(self.composer_context_ring(&p, cx)),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn idle_compact_row(&self, s: &Session) -> Option<(String, String, bool)> {
        use crate::session::IdleCompactState;
        let i = &self.i18n;
        let now = std::time::SystemTime::now();
        let label = i.t("idle-compact-label");
        match s.idle_compact_state(self.idle_compaction_enabled, self.limits_for(s.agent, s.profile_id.as_deref()), now) {
            IdleCompactState::Scheduled(at) => {
                let rem = at.duration_since(now).unwrap_or_default().as_secs();
                let val = if rem < 60 {
                    i.t("idle-compact-soon")
                } else {
                    let mins = (rem + 30) / 60;
                    i.ta("idle-compact-in", &[("t", format!("{mins}m").into())])
                };
                Some((label, val, true))
            }
            IdleCompactState::Running => Some((label, i.t("idle-compact-running"), true)),
            IdleCompactState::BelowThreshold { min_tokens } => {
                Some((label, i.ta("idle-compact-at", &[("tokens", tokens_text(min_tokens).into())]), false))
            }
            IdleCompactState::NearLimit => Some((label, i.t("idle-compact-near-limit"), false)),
            IdleCompactState::Done => Some((label, i.t("idle-compact-done"), false)),
            IdleCompactState::Disabled => Some((label, i.t("idle-compact-off"), false)),
            IdleCompactState::Inactive => None,
        }
    }

    pub(super) fn limit_rows(&self) -> Option<Vec<LimitRow>> {
        let (agent, profile_id) = self.cur().map_or((self.agent, None), |s| (s.agent, s.profile_id.as_deref()));
        let lim = self.limits_for(agent, profile_id)?;
        let i = &self.i18n;
        let now = crate::limits::now_secs();
        let make = |label: String, w: &crate::limits::LimitWindow| LimitRow {
            label,
            pct: w.utilization.clamp(0., 1.),
            reset: w
                .resets_at
                .and_then(|ts| crate::limits::format_reset_in(ts, now))
                .map(|t| i.ta("limits-resets-in", &[("t", t.into())])),
        };
        let mut rows = vec![];
        if let Some(w) = &lim.five_hour {
            rows.push(make(i.t("limits-5h"), w));
        }
        if let Some(w) = &lim.seven_day {
            rows.push(make(i.t("limits-7d"), w));
        }
        if let Some(w) = &lim.seven_day_opus
            && w.utilization > 0.0
        {
            rows.push(make(i.t("limits-7d-opus"), w));
        }
        if let Some(w) = &lim.seven_day_sonnet
            && w.utilization > 0.0
        {
            rows.push(make(i.t("limits-7d-sonnet"), w));
        }
        (!rows.is_empty()).then_some(rows)
    }

    /// Composer context ring with Claude Desktop-style hover popover (percentage, progress bar,
    /// category breakdown, usage limits, stats). Hover-only — clicking does not open the inspector.
    fn composer_context_ring(&self, p: &Pal, _cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let (pct, ctx_used, ctx_size, ctx_detail, cost, tokens, turns, elapsed_secs) = match self.cur() {
            Some(s) => {
                let u = &s.t.usage;
                let (used, size, pct) = session_context_usage(s);
                let cost = u.cost.as_ref().map(|(a, c)| if c == "USD" { format!("{}{a:.2}", '$') } else { format!("{a:.2} {c}") });
                let elapsed = u.agent_secs + s.turn_started.map_or(0, |t| t.elapsed().as_secs());
                (pct, used, size, s.t.context.clone(), cost, u.tokens, u.turns, elapsed)
            }
            None => (0., 0, 0, None, None, 0, 0, 0),
        };
        let categories: Vec<(String, u64, String, String)> = ctx_detail
            .as_ref()
            .map(|c| {
                c.categories
                    .iter()
                    .map(|(name, tok, kind)| {
                        let key = format!("ctx-{}", name.to_lowercase().replace([' ', '(', ')'], "-").trim_end_matches('-'));
                        (name.clone(), *tok, kind.clone(), i.t_or(&key, name))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let idle_compact = self.cur().and_then(|s| self.idle_compact_row(s));
        let popover = ContextPopover {
            pct,
            ctx_used,
            ctx_size,
            categories,
            idle_compact,
            limits: self.limit_rows().unwrap_or_default(),
            limits_title: i.t("limits-title"),
            cost,
            tokens,
            turns,
            elapsed_secs,
            title: i.t("ctx-window"),
            send_hint: i.t("ctx-send-hint"),
            used_label: i.ta("ctx-used", &[("pct", format!("{:.0}", pct * 100.).into())]),
            tokens_label: i.t("st-tokens"),
            turns_label: i.ta("st-turns", &[("n", turns.into())]),
        };
        gpui_component::popover::Popover::new("composer-ctx-popover")
            .anchor(gpui::Anchor::BottomRight)
            .appearance(false)
            .trigger(
                Button::new("composer-ctx-ring")
                    .ghost()
                    .xsmall()
                    .rounded_full()
                    .w(z(26.))
                    .h(z(26.))
                    .p_0()
                    .child(img(context_ring_img(pct, &p)).size(z(16.))),
            )
            .content(move |_, _, cx| cx.new(|_| popover.clone()))
            .into_any_element()
    }

    /// Permission mode for the session (Claude's "Automático / Ignorar permissões").
    fn mode_picker(&self, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let i = &self.i18n;
        let _ = p;
        let entity = cx.entity();
        let current = self.cur().map_or_else(|| self.new_perm_mode.clone(), |s| s.perm_mode.clone());
        // Claude's order and copy: label over a one-line description, check on the right.
        let modes: Vec<(String, String, String)> =
            ["auto", "default", "acceptEdits", "plan", "bypassPermissions"].iter().map(|m| ((*m).to_string(), i.t(&format!("perm-{m}")), i.t(&format!("perm-{m}-d")))).collect();
        let label = modes.iter().find(|(m, ..)| *m == current).map_or_else(|| current.clone(), |(_, l, _)| l.clone());
        let header = i.t("mode");
        Button::new("mode-picker").ghost().small().label(label).dropdown_menu(move |menu, _, _| {
            let mut menu = menu.min_w(z(280.)).check_side(gpui_component::Side::Right).label(header.clone());
            for (m, l, d) in &modes {
                let (e, m2) = (entity.clone(), m.clone());
                let (l, d) = (l.clone(), d.clone());
                let item = PopupMenuItem::element(move |_, cx| {
                    let p = Pal::of(cx);
                    v_flex().py(z(2.)).child(div().text_size(z(14.)).child(l.clone())).child(div().text_size(z(13.)).text_color(p.subtle).child(d.clone()))
                });
                menu = menu.item(item.checked(*m == current).on_click(move |_, _, cx| {
                    let m3 = m2.clone();
                    e.update(cx, |me, cx| me.set_perm_mode(m3, cx));
                }));
            }
            menu.max_h(z(420.)).scrollable(true)
        })
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn queue_thumbs_cap_at_three() {
        assert_eq!([0, 1, 3, 4, 7].map(super::extra_thumbs), [0, 0, 0, 1, 4]);
    }
}

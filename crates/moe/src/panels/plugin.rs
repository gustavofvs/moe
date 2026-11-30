
use gpui::{AnyElement, Context, FontWeight, IntoElement, SharedString, div};
use gpui_component::{h_flex, v_flex};

use crate::app::Moe;
use crate::ph;
use crate::theme::{Pal, z};
use crate::tiles::Pane;
use super::*;

pub fn plugin_icon_path(name: Option<&str>) -> &'static str {
    match name.unwrap_or("lightning") {
        "arrow-clockwise" => ph!("arrow-clockwise"),
        "arrow-down" => ph!("arrow-down"),
        "arrow-up" => ph!("arrow-up"),
        "bookmark-simple" => ph!("bookmark-simple"),
        "chat-circle" => ph!("chat-circle"),
        "check-circle" => ph!("check-circle"),
        "check" => ph!("check"),
        "clock" => ph!("clock"),
        "columns" => ph!("columns"),
        "copy-simple" => ph!("copy-simple"),
        "database" => ph!("database"),
        "file-text" => ph!("file-text"),
        "folder-simple" => ph!("folder-simple"),
        "gear-six" => ph!("gear-six"),
        "git-branch" => ph!("git-branch"),
        "git-fork" => ph!("git-fork"),
        "git-merge" => ph!("git-merge"),
        "github-logo" => ph!("github-logo"),
        "gitlab-logo" => ph!("gitlab-logo"),
        "globe-simple" => ph!("globe-simple"),
        "house" => ph!("house"),
        "laptop" => ph!("laptop"),
        "list-checks" => ph!("list-checks"),
        "paper-plane-tilt" => ph!("paper-plane-tilt"),
        "pencil-simple" => ph!("pencil-simple"),
        "plus" => ph!("plus"),
        "shield" => ph!("shield"),
        "stop" => ph!("stop"),
        "terminal-window" => ph!("terminal-window"),
        "tree-structure" => ph!("tree-structure"),
        "warning-circle" => ph!("warning-circle"),
        "wrench" => ph!("wrench"),
        "x" => ph!("x"),
        _ => ph!("lightning"),
    }
}

pub(super) fn plugin_badge(b: &moe_plugins::wit_ui::Badge, p: &Pal) -> AnyElement {
    let c = crate::view::color_of(p, b.color);
    div()
        .flex_none()
        .px(z(7.))
        .py(z(1.5))
        .rounded_full()
        .bg(c.opacity(if p.dark { 0.16 } else { 0.12 }))
        .text_size(z(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c)
        .child(b.text.clone())
        .into_any_element()
}

fn plugin_view_btn(
    plugin: &str,
    id: String,
    bt: &moe_plugins::wit_ui::ViewButton,
    compact: bool,
    p: &Pal,
    cx: &mut Context<Moe>,
) -> AnyElement {
    use moe_plugins::wit_ui::ButtonStyle;
    let p = *p;
    let pl = plugin.to_string();
    let act = bt.action.clone();
    let disabled = bt.disabled;
    let (bg, hover_bg, fg, border) = match bt.style {
        ButtonStyle::Primary => (
            p.acc,
            p.acc.opacity(0.88),
            if p.dark { gpui::rgb(0x1C1A18).into() } else { gpui::rgb(0xFFFCF6).into() },
            p.acc,
        ),
        ButtonStyle::Danger => (
            p.red.opacity(if p.dark { 0.16 } else { 0.11 }),
            p.red.opacity(if p.dark { 0.25 } else { 0.18 }),
            p.red,
            p.red.opacity(0.35),
        ),
        ButtonStyle::Secondary => (p.chrome, p.hover, p.text, p.border),
        ButtonStyle::Ghost => (gpui::transparent_black(), p.hover, p.muted, gpui::transparent_black()),
    };
    let mut el = h_flex()
        .id(SharedString::from(id))
        .flex_none()
        .h(z(if compact { 24. } else { 28. }))
        .px(z(if compact { 8. } else { 10. }))
        .gap(z(5.))
        .items_center()
        .rounded(z(6.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(z(if compact { 11.5 } else { 12. }))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(disabled, |d| d.opacity(0.45))
        .when(!disabled, |d| d.cursor_pointer().hover(move |st| st.bg(hover_bg)))
        .when_some(bt.icon.as_deref(), |d, ic| {
            d.child(crate::view::icon(plugin_icon_path(Some(ic)), if compact { 12. } else { crate::view::IC_SM }, fg))
        })
        .child(bt.label.clone());

    if !disabled {
        el = el.on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.plugin_action(&pl, act.clone());
        }));
    }
    el.into_any_element()
}

impl Moe {
    pub fn show_plugin_view(&mut self, sid: u64, plugin: String, id: String, cx: &mut Context<Self>) {
        let flex = self.pane_flex;
        let layout = self.layout_mut(sid);
        layout.plugin_view = Some((plugin, id));
        if !layout.shows(Pane::Plugin) {
            layout.toggle(Pane::Plugin, flex);
            *self.panels.opened.entry(Pane::Plugin).or_default() += 1;
        }
        self.save_layout(sid, true);
        cx.notify();
    }

    pub fn toggle_plugin_view(&mut self, sid: u64, plugin: String, id: String, cx: &mut Context<Self>) {
        let already_active = self.layout_of(sid).is_some_and(|l| {
            if !l.shows(Pane::Plugin) {
                return false;
            }
            match &l.plugin_view {
                Some((p, v)) => p == &plugin && v == &id,
                None => self.plugins.shared.lock().unwrap().views.keys().next().is_some_and(|(p, v)| p == &plugin && v == &id),
            }
        });
        if already_active {
            let flex = self.pane_flex;
            self.layout_mut(sid).toggle(Pane::Plugin, flex);
            self.save_layout(sid, true);
            cx.notify();
        } else {
            self.show_plugin_view(sid, plugin, id, cx);
        }
    }

    pub(super) fn plugin_views_snapshot(&self) -> Vec<((String, String), moe_plugins::wit_ui::View)> {
        self.plugins.shared.lock().unwrap().views.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    pub(super) fn active_plugin_view<'a>(
        &self,
        sid: u64,
        views: &'a [((String, String), moe_plugins::wit_ui::View)],
    ) -> Option<&'a ((String, String), moe_plugins::wit_ui::View)> {
        let wanted = self.layout_of(sid).and_then(|l| l.plugin_view.as_ref());
        wanted.and_then(|k| views.iter().find(|(vk, _)| vk == k)).or_else(|| views.first())
    }

    // ---- Plugin UI views ----------------------------------------------------------------

    pub(super) fn plugin_view_panel(
        &self,
        sid: u64,
        plugin_views: &[((String, String), moe_plugins::wit_ui::View)],
        p: &Pal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *p;
        let mono = cx.theme().mono_font_family.clone();
        let Some(((plugin, view_id), view)) = self.active_plugin_view(sid, plugin_views) else {
            let busy = self.plugins.busy_plugins();
            return div()
                .id("plugin-view-empty")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(z(24.))
                .child(if busy.is_empty() {
                    v_flex()
                        .items_center()
                        .gap(z(8.))
                        .child(crate::view::icon(ph!("lightning"), 26., p.subtle))
                        .child(div().text_size(z(13.)).text_color(p.subtle).child(self.i18n.t("panel-plugin-empty")))
                } else {
                    v_flex()
                        .items_center()
                        .gap(z(10.))
                        .child(crate::spinner::ispinner("plugin-view-loading", 22., p.muted))
                        .child(div().text_size(z(13.)).text_color(p.subtle).child(self.i18n.t("panel-plugin-loading")))
                })
                .into_any_element();
        };

        let is_busy = self.plugins.is_busy(plugin);
        let mut body = v_flex().w_full().min_w_0().p(z(12.)).gap(z(14.));

        if is_busy && view.sections.is_empty() {
            return div()
                .id(SharedString::from(format!("pv-loading-{plugin}-{view_id}")))
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(z(24.))
                .child(
                    v_flex()
                        .items_center()
                        .gap(z(10.))
                        .child(crate::spinner::ispinner(SharedString::from(format!("pv-sp-{plugin}-{view_id}")), 22., p.muted))
                        .child(div().text_size(z(13.)).text_color(p.subtle).child(self.i18n.t("panel-plugin-loading"))),
                )
                .into_any_element();
        }

        if is_busy {
            body = body.child(
                h_flex()
                    .px(z(8.))
                    .py(z(5.))
                    .gap(z(7.))
                    .items_center()
                    .rounded(z(6.))
                    .bg(p.fill)
                    .child(crate::spinner::ispinner(SharedString::from(format!("pv-busy-{plugin}-{view_id}")), 13., p.muted))
                    .child(div().text_size(z(11.5)).text_color(p.muted).child(self.i18n.t("panel-plugin-updating"))),
            );
        }

        if let Some(sub) = &view.subtitle {
            body = body.child(
                div()
                    .px(z(2.))
                    .text_size(z(12.))
                    .text_color(p.subtle)
                    .child(sub.clone()),
            );
        }

        for (si, section) in view.sections.iter().enumerate() {
            let mut sec_el = v_flex().w_full().min_w_0().gap(z(8.));
            if section.title.is_some() || section.meta.is_some() {
                sec_el = sec_el.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .px(z(2.))
                        .gap(z(8.))
                        .items_center()
                        .when_some(section.title.clone(), |d, t| {
                            d.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(z(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.subtle)
                                    .child(t),
                            )
                        })
                        .when_some(section.meta.clone(), |d, m| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_family(mono.clone())
                                    .text_size(z(11.))
                                    .text_color(p.subtle)
                                    .child(m),
                            )
                        }),
                );
            }

            for (bi, block) in section.blocks.iter().enumerate() {
                let bkey = format!("pv-{plugin}-{view_id}-s{si}-b{bi}");
                sec_el = sec_el.child(self.plugin_view_block(plugin, &bkey, block, &p, &mono, cx));
            }
            body = body.child(sec_el);
        }

        div()
            .id(SharedString::from(format!("plugin-view-{plugin}-{view_id}")))
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .child(body)
            .into_any_element()
    }

    fn plugin_view_block(
        &self,
        plugin: &str,
        bkey: &str,
        block: &moe_plugins::wit_ui::Block,
        p: &Pal,
        mono: &SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use moe_plugins::wit_ui::Block;
        let p = *p;
        match block {
            Block::Chips(chips) => h_flex()
                .flex_wrap()
                .gap(z(6.))
                .children(chips.iter().enumerate().map(|(ci, ch)| {
                    let pl = plugin.to_string();
                    let act = ch.action.clone();
                    let on = ch.on;
                    div()
                        .id(SharedString::from(format!("{bkey}-ch{ci}")))
                        .px(z(10.))
                        .py(z(4.))
                        .rounded(z(7.))
                        .border_1()
                        .cursor_pointer()
                        .text_size(z(12.))
                        .font_weight(if on { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                        .when(on, |d| d.bg(p.sel).border_color(p.acc.opacity(0.45)).text_color(p.acc))
                        .when(!on, |d| {
                            d.bg(p.chrome)
                                .border_color(p.line)
                                .text_color(p.muted)
                                .hover(move |st| st.bg(p.hover).text_color(p.text))
                        })
                        .child(ch.label.clone())
                        .on_click(cx.listener(move |this, _, _, _| this.plugin_action(&pl, act.clone())))
                }))
                .into_any_element(),

            Block::Banner(bn) => {
                let c = crate::view::color_of(&p, bn.color);
                v_flex()
                    .w_full()
                    .min_w_0()
                    .p(z(10.))
                    .gap(z(8.))
                    .rounded(z(8.))
                    .bg(c.opacity(if p.dark { 0.11 } else { 0.08 }))
                    .border_1()
                    .border_color(c.opacity(if p.dark { 0.34 } else { 0.28 }))
                    .child(
                        h_flex()
                            .items_start()
                            .gap(z(8.))
                            .child(div().mt(z(5.)).size(z(7.)).flex_none().rounded_full().bg(c))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(z(3.))
                                    .child(
                                        div()
                                            .text_size(z(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text)
                                            .child(bn.title.clone()),
                                    )
                                    .when_some(bn.detail.clone(), |d, det| {
                                        d.child(div().text_size(z(12.)).text_color(p.muted).child(det))
                                    }),
                            ),
                    )
                    .when(!bn.buttons.is_empty(), |d| {
                        d.child(
                            h_flex()
                                .flex_wrap()
                                .gap(z(6.))
                                .pl(z(15.))
                                .children(bn.buttons.iter().enumerate().map(|(bi, bt)| {
                                    plugin_view_btn(plugin, format!("{bkey}-bb{bi}"), bt, false, &p, cx)
                                })),
                        )
                    })
                    .into_any_element()
            }

            Block::Stats(stats) => {
                let mut grid = v_flex().w_full().min_w_0().gap(z(6.));
                for pair in stats.chunks(2) {
                    let mut row = h_flex().w_full().min_w_0().gap(z(6.));
                    for st in pair {
                        let val_color = st.color.map_or(p.text, |c| crate::view::color_of(&p, c));
                        row = row.child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .px(z(10.))
                                .py(z(8.))
                                .gap(z(2.))
                                .rounded(z(8.))
                                .bg(p.chrome)
                                .border_1()
                                .border_color(p.line)
                                .child(
                                    div()
                                        .text_size(z(11.))
                                        .text_color(p.subtle)
                                        .truncate()
                                        .child(st.label.clone()),
                                )
                                .child(
                                    div()
                                        .font_family(mono.clone())
                                        .text_size(z(13.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(val_color)
                                        .truncate()
                                        .child(st.value.clone()),
                                )
                                .when_some(st.sub.clone(), |d, sub| {
                                    d.child(div().text_size(z(11.)).text_color(p.muted).truncate().child(sub))
                                }),
                        );
                    }
                    grid = grid.child(row);
                }
                grid.into_any_element()
            }

            Block::Actions(buttons) => h_flex()
                .flex_wrap()
                .gap(z(6.))
                .children(buttons.iter().enumerate().map(|(bi, bt)| {
                    plugin_view_btn(plugin, format!("{bkey}-ab{bi}"), bt, false, &p, cx)
                }))
                .into_any_element(),

            Block::Rows(rows) => v_flex()
                .w_full()
                .min_w_0()
                .gap(z(5.))
                .children(rows.iter().enumerate().map(|(ri, r)| {
                    let pl = plugin.to_string();
                    let act = r.action.clone();
                    let clickable = act.is_some();
                    let sel = r.selected;
                    let mut card = h_flex()
                        .id(SharedString::from(format!("{bkey}-r{ri}")))
                        .w_full()
                        .min_w_0()
                        .px(z(10.))
                        .py(z(8.))
                        .gap(z(9.))
                        .items_center()
                        .rounded(z(8.))
                        .border_1()
                        .when(sel, |d| d.bg(p.sel).border_color(p.acc.opacity(0.45)))
                        .when(!sel, |d| d.bg(p.chrome).border_color(p.line))
                        .when(clickable, |d| {
                            d.cursor_pointer().when(!sel, |d| d.hover(move |st| st.bg(p.hover).border_color(p.border)))
                        })
                        .when_some(r.dot, |d, c| {
                            d.child(div().size(z(7.)).flex_none().rounded_full().bg(crate::view::color_of(&p, c)))
                        })
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(z(2.))
                                .child(
                                    div()
                                        .text_size(z(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .truncate()
                                        .child(r.title.clone()),
                                )
                                .when_some(r.subtitle.clone(), |d, sub| {
                                    d.child(
                                        div()
                                            .font_family(mono.clone())
                                            .text_size(z(11.))
                                            .text_color(p.muted)
                                            .truncate()
                                            .child(sub),
                                    )
                                }),
                        )
                        .when_some(r.meta.clone(), |d, m| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_family(mono.clone())
                                    .text_size(z(11.))
                                    .text_color(p.subtle)
                                    .child(m),
                            )
                        })
                        .when_some(r.badge.as_ref(), |d, b| d.child(plugin_badge(b, &p)))
                        .when(!r.actions.is_empty(), |d| {
                            d.child(
                                h_flex()
                                    .flex_none()
                                    .gap(z(4.))
                                    .children(r.actions.iter().enumerate().map(|(ai, bt)| {
                                        plugin_view_btn(plugin, format!("{bkey}-r{ri}-a{ai}"), bt, true, &p, cx)
                                    })),
                            )
                        });
                    if let Some(a) = act {
                        card = card.on_click(cx.listener(move |this, _, _, _| this.plugin_action(&pl, a.clone())));
                    }
                    card
                }))
                .into_any_element(),

            Block::Kvs(kvs) => v_flex()
                .w_full()
                .min_w_0()
                .rounded(z(8.))
                .bg(p.chrome)
                .border_1()
                .border_color(p.line)
                .overflow_hidden()
                .children(kvs.iter().enumerate().map(|(ki, kv)| {
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .px(z(10.))
                        .py(z(6.))
                        .gap(z(10.))
                        .items_center()
                        .when(ki > 0, |d| d.border_t_1().border_color(p.line))
                        .child(div().flex_none().text_size(z(11.5)).text_color(p.subtle).child(kv.key.clone()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_right()
                                .truncate()
                                .text_size(z(12.))
                                .text_color(p.text)
                                .when(kv.mono, |d| d.font_family(mono.clone()))
                                .child(kv.value.clone()),
                        )
                }))
                .into_any_element(),

            Block::Code(cb) => v_flex()
                .w_full()
                .min_w_0()
                .rounded(z(8.))
                .bg(p.code_bg)
                .border_1()
                .border_color(p.line)
                .overflow_hidden()
                .when_some(cb.title.clone(), |d, t| {
                    d.child(
                        div()
                            .px(z(10.))
                            .py(z(5.))
                            .border_b_1()
                            .border_color(p.line)
                            .text_size(z(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.subtle)
                            .child(t),
                    )
                })
                .child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .px(z(10.))
                        .py(z(8.))
                        .gap(z(2.))
                        .font_family(mono.clone())
                        .text_size(z(11.5))
                        .text_color(p.text)
                        .children(cb.text.lines().map(|line| {
                            let color = if line.starts_with("retagged") || line.starts_with('+') {
                                p.green
                            } else if line.starts_with("changed") || line.starts_with('~') {
                                p.amber
                            } else if line.starts_with("removed") || line.starts_with('-') {
                                p.red
                            } else {
                                p.text
                            };
                            div().w_full().min_w_0().text_color(color).child(line.to_string())
                        })),
                )
                .into_any_element(),

            Block::Text(t) => div()
                .w_full()
                .min_w_0()
                .px(z(2.))
                .text_size(z(12.5))
                .text_color(p.muted)
                .child(t.clone())
                .into_any_element(),

            Block::Empty(em) => v_flex()
                .w_full()
                .py(z(36.))
                .px(z(16.))
                .items_center()
                .justify_center()
                .gap(z(8.))
                .when_some(em.icon.as_deref(), |d, ic| {
                    d.child(crate::view::icon(plugin_icon_path(Some(ic)), 28., p.subtle))
                })
                .child(
                    div()
                        .text_size(z(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .text_center()
                        .child(em.title.clone()),
                )
                .when_some(em.body.clone(), |d, b| {
                    d.child(
                        div()
                            .max_w(z(280.))
                            .text_size(z(12.5))
                            .text_color(p.muted)
                            .text_center()
                            .child(b),
                    )
                })
                .when_some(em.status.clone(), |d, st| {
                    d.child(
                        h_flex()
                            .mt(z(4.))
                            .gap(z(6.))
                            .items_center()
                            .child(div().size(z(6.)).rounded_full().bg(p.subtle))
                            .child(div().text_size(z(12.)).text_color(p.subtle).child(st)),
                    )
                })
                .when(!em.actions.is_empty(), |d| {
                    d.child(
                        h_flex()
                            .mt(z(8.))
                            .flex_wrap()
                            .justify_center()
                            .gap(z(6.))
                            .children(em.actions.iter().enumerate().map(|(ai, bt)| {
                                plugin_view_btn(plugin, format!("{bkey}-ea{ai}"), bt, false, &p, cx)
                            })),
                    )
                })
                .into_any_element(),
        }
    }
}

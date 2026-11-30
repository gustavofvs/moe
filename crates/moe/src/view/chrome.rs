use std::path::PathBuf;
use std::sync::OnceLock;

use gpui::{AnyElement, Context, ElementId, FontWeight, Hsla, IntoElement, SharedString, div};
use gpui_component::button::Button;
use gpui_component::menu::PopupMenuItem;
use gpui_component::{Icon, TitleBar, h_flex};

use crate::app::{Moe, TranscriptView};
use crate::ph;
use crate::theme::{Pal, z};
use super::*;

/// Cached list of installed external editors (avoids 4 `stat()` syscalls per render frame).
fn installed_editors() -> &'static [&'static str] {
    static EDITORS: OnceLock<Vec<&'static str>> = OnceLock::new();
    EDITORS.get_or_init(|| {
        ["Zed", "Visual Studio Code", "Cursor", "Xcode"]
            .into_iter()
            .filter(|a| std::path::Path::new(&format!("/Applications/{a}.app")).exists())
            .collect()
    })
}

/// Claude Desktop-sized ghost icon button (32px control, 20px md icon).
pub(super) fn cds_icon_btn(
    id: impl Into<ElementId>,
    ic: &'static str,
    ic_size: f32,
    active: bool,
    enabled: bool,
    tip: String,
    p: Pal,
) -> gpui::Stateful<gpui::Div> {
    let fg = if !enabled {
        p.subtle.opacity(0.45)
    } else if active {
        p.text
    } else {
        p.muted
    };
    div()
        .id(id)
        .size(z(27.))
        .flex_none()
        .rounded(z(7.))
        .flex()
        .items_center()
        .justify_center()
        .when(active, |d| d.bg(p.fill))
        .when(enabled, |d| {
            d.cursor_pointer().hover(move |st| st.bg(p.hover).text_color(p.text))
        })
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
        .child(icon(ic, ic_size, fg))
}

impl Moe {
    // ---- top ---------------------------------------------------------------

    pub(super) fn title_bar(&self, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let i = &self.i18n;
        let p = *p;
        let open = self.sidebar_open;
        let has_session = self.current.is_some() && self.board.is_none();
        let iopen = self.inspector_open && has_session;
        let folder = self.cur().map_or(self.cwd.as_path(), |s| s.cwd.as_path());
        let project = self.board.as_deref().or_else(|| {
            self.projects.iter().find(|path| {
                path.as_path() == folder || self.worktrees.get(*path).is_some_and(|trees| trees.iter().any(|tree| tree.path == folder))
            }).map(PathBuf::as_path)
        }).unwrap_or(folder);
        let project = self.project_name(project);
        let title = if self.board.is_some() {
            i.t("m-board")
        } else {
            self.cur().map_or_else(|| project.clone(), |s| {
                let raw = s.display_title();
                if raw.is_empty() {
                    i.t("untitled")
                } else if s.role == "coordinator"
                    && (raw.starts_with("Orquestrador · ") || raw.starts_with("Orchestrator · "))
                {
                    i.t("orchestrator")
                } else {
                    raw.to_string()
                }
            })
        };
        let entity = cx.entity();
        let awake = self.keep_awake.is_some();
        let view_mode = self.view_mode;
        let editors: Vec<&'static str> = installed_editors().to_vec();
        let tr: Vec<String> = [
            "m-open-in", "m-rename", "m-fork", "m-share", "m-view", "m-keep-awake", "m-keep-awake-hint", "m-archive", "m-delete", "view-normal", "view-thinking", "view-verbose", "finder", "terminal",
        ]
        .iter()
        .map(|k| i.t(k))
        .collect();
        let tool = |id: &'static str, ic: &'static str, on: bool, enabled: bool, tip: String| {
            cds_icon_btn(id, ic, IC_MD, on, enabled, tip, p)
        };
        let title_el: AnyElement = if self.renaming.is_some() {
            div().w(z(320.)).max_w_full().child(gpui_component::input::Input::new(&self.rename_input).small()).into_any_element()
        } else {
            h_flex()
                .gap(z(7.))
                .min_w_0()
                .when(has_session || self.board.is_some(), |d| d
                    .child(div().min_w_0().max_w(z(114.)).truncate().text_size(z(12.)).text_color(p.subtle).child(project))
                    .child(div().flex_none().text_size(z(13.)).text_color(p.subtle).child("/")))
                .child(
                    div()
                        .id("tb-title")
                        .min_w_0()
                        .truncate()
                        .text_size(z(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .child(title)
                        .when_some(self.cur().and_then(leading_card_id).and_then(|cid| self.card_popover_for(cid)), |d, pop| {
                            d.tooltip(move |_, cx| cx.new(|_| pop.clone()).into())
                        })
                        // Double-click renames, like Claude.
                        .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| {
                            if ev.click_count() >= 2 {
                                this.start_rename(window, cx);
                            }
                        })),
                )
                .when(has_session, |d| {
                    d.child(Button::new("session-menu").ghost().xsmall().icon(Icon::empty().path(ph!("caret-down"))).tooltip(i.t("session-menu")).dropdown_menu(move |menu, window, cx| {
                        let e = entity.clone();
                        let open_in = {
                            let e = e.clone();
                            let editors = editors.clone();
                            let (finder, terminal) = (tr[12].clone(), tr[13].clone());
                            gpui_component::menu::PopupMenu::build(window, cx, |m, _, _| {
                                let mut m = m;
                                let e1 = e.clone();
                                m = m.item(PopupMenuItem::new(finder).on_click(move |_, _, cx| e1.read(cx).open_in(None)));
                                let e2 = e.clone();
                                m = m.item(PopupMenuItem::new(terminal).on_click(move |_, _, cx| e2.read(cx).open_in(Some("Terminal"))));
                                for a in &editors {
                                    let (e3, a2) = (e.clone(), *a);
                                    m = m.item(PopupMenuItem::new(*a).on_click(move |_, _, cx| e3.read(cx).open_in(Some(a2))));
                                }
                                m
                            })
                        };
                        let view_sub = {
                            let e = e.clone();
                            let names = [(TranscriptView::Normal, tr[9].clone()), (TranscriptView::Thinking, tr[10].clone()), (TranscriptView::Verbose, tr[11].clone())];
                            gpui_component::menu::PopupMenu::build(window, cx, |m, _, _| {
                                let mut m = m;
                                for (mode, name) in names {
                                    let e = e.clone();
                                    m = m.item(PopupMenuItem::new(name).checked(view_mode == mode).on_click(move |_, _, cx| {
                                        e.update(cx, |m, cx| {
                                            m.view_mode = mode;
                                            cx.notify();
                                        });
                                    }));
                                }
                                m
                            })
                        };
                        let (e1, e2, e3, e4, e5, e6) = (e.clone(), e.clone(), e.clone(), e.clone(), e.clone(), e.clone());
                        menu.min_w(z(260.))
                            .item(PopupMenuItem::submenu(tr[0].clone(), open_in))
                            .separator()
                            .item(PopupMenuItem::new(tr[1].clone()).on_click(move |_, window, cx| e1.update(cx, |m, cx| m.start_rename(window, cx))))
                            .item(PopupMenuItem::new(tr[2].clone()).on_click(move |_, _, cx| e2.update(cx, crate::app::Moe::fork)))
                            .separator()
                            .item(PopupMenuItem::new(tr[3].clone()).on_click(move |_, _, cx| e3.update(cx, crate::app::Moe::share)))
                            .separator()
                            .item(PopupMenuItem::submenu(tr[4].clone(), view_sub))
                            .separator()
                            .item(PopupMenuItem::new(tr[5].clone()).checked(awake).on_click(move |_, _, cx| e4.update(cx, crate::app::Moe::toggle_keep_awake)))
                            .separator()
                            .item(PopupMenuItem::new(tr[7].clone()).on_click(move |_, _, cx| e5.update(cx, crate::app::Moe::archive)))
                            .item(PopupMenuItem::new(tr[8].clone()).on_click(move |_, _, cx| e6.update(cx, crate::app::Moe::delete_current)))
                    }))
                })
                .into_any_element()
        };
        let (back, fwd) = (self.can_go(true), self.can_go(false));
        let side_on = self.current.and_then(|s| self.layout_of(s)).is_some_and(crate::tiles::Layout::side_open);
        let active_plugin_view = self.current.and_then(|s| self.layout_of(s)).and_then(|l| {
            l.shows(crate::tiles::Pane::Plugin).then(|| l.plugin_view.clone()).flatten()
        });
        let (plugin_buttons, pending_busy): (Vec<(String, String, String, &'static str, Option<Hsla>, bool, bool)>, bool) = {
            let sh = self.plugins.shared.lock().unwrap();
            let first_key = sh.views.keys().next().cloned();
            let btns: Vec<_> = sh
                .views
                .iter()
                .map(|((pl, id), v)| {
                    let is_on = active_plugin_view.as_ref().is_some_and(|k| k.0 == *pl && k.1 == *id)
                        || (active_plugin_view.is_none()
                            && self.current.and_then(|s| self.layout_of(s)).is_some_and(|l| l.shows(crate::tiles::Pane::Plugin))
                            && first_key.as_ref().is_some_and(|k| k.0 == *pl && k.1 == *id));
                    let dot = v.badge.as_ref().map(|b| color_of(&p, b.color));
                    let busy = sh.busy.contains(pl);
                    (pl.clone(), id.clone(), v.title.clone(), crate::panels::plugin_icon_path(v.icon.as_deref()), dot, is_on, busy)
                })
                .collect();
            let pending = sh.busy.iter().any(|pl| !sh.views.keys().any(|(vp, _)| vp == pl));
            (btns, pending)
        };
        let cur_sid = self.current;
        TitleBar::new().h(z(BAR_H)).pl(z(82.)).bg(p.chrome).border_b_1().border_color(p.line).child(
            h_flex().size_full()
                .child(
                    h_flex().flex_none().h_full().gap(z(2.)).pr(z(8.))
                        .when(open, |d| d.w(z(SIDEBAR_W - 82.)).border_r_1().border_color(p.line))
                        .child(tool("toggle-sidebar", ph!("sidebar-simple"), open, true, format!("{} (⌃⌘S)", i.t("sidebar"))).on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx))))
                        .child(tool("tb-back", ph!("caret-left"), false, back, format!("{} (⌘[)", i.t("m-back"))).when(back, |d| d.on_click(cx.listener(|this, _, _, cx| this.go(true, cx)))))
                        .child(tool("tb-fwd", ph!("caret-right"), false, fwd, format!("{} (⌘])", i.t("m-forward"))).when(fwd, |d| d.on_click(cx.listener(|this, _, _, cx| this.go(false, cx))))),
                )
                .child(
                    h_flex().flex_1().min_w_0().h_full().pl(z(12.)).pr(z(10.)).gap(z(8.)).bg(p.chrome)
                        .child(div().flex_1().min_w_0().child(title_el))
                        .when(has_session, |d| d.child(
                            h_flex().flex_none().gap(z(2.))
                                .children(plugin_buttons.into_iter().map(|(pl, id, label, ic, dot, on, busy)| {
                                    let btn_id = SharedString::from(format!("tb-pl-{pl}-{id}"));
                                    let mut btn = if busy {
                                        div()
                                            .id(btn_id)
                                            .size(z(28.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(z(6.))
                                            .cursor_pointer()
                                            .when(on, |d| d.bg(p.fill))
                                            .hover(move |st| st.bg(p.hover))
                                            .tooltip(move |w, cx| gpui_component::tooltip::Tooltip::new(label.clone()).build(w, cx))
                                            .child(crate::spinner::ispinner(SharedString::from(format!("tb-pl-sp-{pl}-{id}")), IC_MD, if on { p.text } else { p.muted }))
                                            .relative()
                                    } else {
                                        cds_icon_btn(btn_id, ic, IC_MD, on, true, label, p).relative()
                                    };
                                    if !busy && let Some(dot_c) = dot {
                                        btn = btn.child(
                                            div()
                                                .absolute()
                                                .top(z(4.))
                                                .right(z(4.))
                                                .size(z(5.5))
                                                .rounded_full()
                                                .bg(dot_c),
                                        );
                                    }
                                    btn.on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(sid) = cur_sid {
                                            this.toggle_plugin_view(sid, pl.clone(), id.clone(), cx);
                                        }
                                    }))
                                }))
                                .when(pending_busy, |d| {
                                    let tip = i.t("panel-plugin-loading");
                                    d.child(
                                        div()
                                            .id("tb-pl-loading")
                                            .size(z(28.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(z(6.))
                                            .tooltip(move |w, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                                            .child(crate::spinner::ispinner("tb-pl-loading-sp", IC_SM, p.muted)),
                                    )
                                })
                                .child(tool("tb-activity", ph!("list-checks"), iopen, true, format!("{} (⌥⌘I)", i.t("activity-panel"))).on_click(cx.listener(|this, _, _, cx| this.toggle_inspector(cx))))
                                .child(tool("tb-panes", ph!("columns"), side_on, true, i.t(if side_on { "panel-hide" } else { "panel-show" })).on_click(cx.listener(|this, _, window, cx| this.toggle_side_area(window, cx)))),
                        )),
                ),
        )
    }
}

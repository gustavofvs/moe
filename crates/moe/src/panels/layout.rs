use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AnyElement, Bounds, Context, CursorStyle, FontWeight, IntoElement, MouseButton, Pixels, Point, SharedString, Window, div, px};
use gpui_component::{h_flex, v_flex};

use crate::app::Moe;
use crate::ph;
use crate::theme::{Pal, z};
use crate::tiles::{Dir, Layout, Node, Pane};
use super::*;

pub fn pane_icon(p: Pane) -> &'static str {
    match p {
        Pane::Changes => ph!("git-branch"),
        Pane::Browser => ph!("globe-simple"),
        Pane::Terminal => ph!("terminal-window"),
        Pane::Side => ph!("chat-circle"),
        Pane::Tasks => ph!("list-checks"),
        Pane::Artifact => ph!("file-text"),
        Pane::Plugin => ph!("lightning"),
        Pane::Chat | Pane::Picker => ph!("columns"),
    }
}

pub fn pane_key(p: Pane) -> &'static str {
    match p {
        Pane::Changes => "changes",
        Pane::Browser => "panel-browser",
        Pane::Terminal => "panel-terminal",
        Pane::Side => "panel-side",
        Pane::Tasks => "panel-tasks",
        Pane::Artifact => "panel-artifact",
        Pane::Plugin => "panel-plugin",
        Pane::Chat | Pane::Picker => "panel-pick",
    }
}

pub fn pane_shortcut(p: Pane) -> &'static str {
    match p {
        Pane::Changes => "⇧⌘D",
        Pane::Browser => "⇧⌘B",
        Pane::Terminal => "⌘J",
        Pane::Side => "⌘;",
        _ => "",
    }
}

impl Moe {
    pub fn layout_of(&self, sid: u64) -> Option<&Layout> {
        self.layouts.get(&sid)
    }

    pub(crate) fn layout_mut(&mut self, sid: u64) -> &mut Layout {
        if !self.layouts.contains_key(&sid) {
            let key = self.sessions.iter().find(|s| s.id == sid).map(|s| s.key.clone()).unwrap_or_default();
            let saved = crate::store::with("tiles", |db| db.setting(&format!("tiles:{key}"))).flatten().and_then(|t| serde_json::from_str::<Layout>(&t).ok());
            let mut layout = saved.unwrap_or_default();
            layout.alloc_ids();
            self.layouts.insert(sid, layout);
        }
        self.layouts.get_mut(&sid).expect("inserted above")
    }

    pub(super) fn save_layout(&mut self, sid: u64, force: bool) {
        if !force && self.panels.last_save.is_some_and(|t| t.elapsed() < Duration::from_millis(400)) {
            return;
        }
        self.panels.last_save = Some(Instant::now());
        let key = self.sessions.iter().find(|s| s.id == sid).map(|s| s.key.clone()).unwrap_or_default();
        if let Some(l) = self.layouts.get(&sid) {
            let json = serde_json::to_string(l).unwrap_or_default();
            crate::store::with("tiles", |db| db.set_setting(&format!("tiles:{key}"), &json));
            if let Some(f) = l.side_flex() {
                crate::store::with("pane flex", |db| db.set_setting("pane_flex", &f.to_string()));
                self.pane_flex = f;
            }
        }
    }

    /// Opens or closes a pane in the current session (Claude's toggleSidePane).
    pub fn toggle_pane(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sid) = self.current else { return };
        let flex = self.pane_flex;
        let opened = self.layout_mut(sid).toggle(pane, flex);
        tracing::info!(?pane, opened, "pane toggled");
        if opened {
            *self.panels.opened.entry(pane).or_default() += 1;
        }
        if opened && pane == Pane::Terminal {
            window.focus(&self.panels.term_focus, cx);
        }
        if opened && pane == Pane::Side {
            self.panels.side_input.update(cx, |s, cx| s.focus(window, cx));
        }
        self.save_layout(sid, true);
        cx.notify();
    }

    /// Hides or restores the whole dock for the selected session.
    pub fn toggle_side_area(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sid) = self.current else { return };
        let flex = self.pane_flex;
        let layout = self.layout_mut(sid);
        layout.toggle_side(flex);
        if !layout.side_open() {
            self.composer.update(cx, |s, cx| s.focus(window, cx));
        }
        self.save_layout(sid, true);
        cx.notify();
    }

    pub fn show_artifact(&mut self, sid: u64, id: String, version: Option<u32>, cx: &mut Context<Self>) {
        let flex = self.pane_flex;
        let layout = self.layout_mut(sid);
        layout.artifact = Some((id, version));
        if !layout.shows(Pane::Artifact) {
            layout.toggle(Pane::Artifact, flex);
            *self.panels.opened.entry(Pane::Artifact).or_default() += 1;
        }
        self.save_layout(sid, true);
        cx.notify();
    }

    /// Loads saved panes before drawing a session for the first time.
    pub fn tiles_view(&mut self, sid: u64, chat: AnyElement, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let layout = self.layout_mut(sid).clone();
        if !layout.visible(Pane::Browser) {
            self.hide_browser();
        }
        if !layout.side_open() {
            return chat;
        }
        self.node(sid, &layout.root, &layout, &mut Some(chat), p, window, cx)
    }

    fn node(&mut self, sid: u64, n: &Node, layout: &Layout, chat: &mut Option<AnyElement>, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        match n {
            Node::Tile { pane: Pane::Chat, .. } => chat.take().unwrap_or_else(|| div().into_any_element()),
            Node::Tile { pane, .. } => self.pane_tile(sid, *pane, &p, window, cx),
            Node::Stack { id, dir, children, .. } => {
                // Side dock stack: tabbed by default, with a one-click toggle to split side-by-side (#37).
                let is_side_dock = *dir == Dir::Column && children.len() > 1 && children.iter().all(|c| !matches!(c, Node::Tile { pane: Pane::Chat, .. }));
                if is_side_dock && !layout.side_split {
                    return self.tabbed_side_dock(sid, layout, &p, window, cx);
                }
                let stack = *id;
                let row = *dir == Dir::Row || (is_side_dock && layout.side_split);
                let handles = children.len().saturating_sub(1);
                let frame = Rc::new(Cell::new(Bounds::default()));
                let measured = frame.clone();
                let mut el = if row { h_flex() } else { v_flex() }.relative().size_full().min_w_0().min_h_0().bg(p.content)
                    .child(gpui::canvas(move |b, _, _| measured.set(b), |_, (), _, _| {}).absolute().inset_0());
                let axis = move |position: Point<Pixels>| if row { position.x } else { position.y };
                let total = children.iter().map(Node::flex).sum::<f32>();
                let mut before = 0.;
                for (i, c) in children.iter().enumerate() {
                    if i > 0 {
                        let fraction = before / total;
                        let handle = div()
                            .id(SharedString::from(format!("split-{stack}-{i}")))
                            .flex_none()
                            .self_stretch()
                            .occlude()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(row, |d| d.w(px(SPLITTER_HIT)).cursor(CursorStyle::ResizeLeftRight)
                                .child(div().w(px(1.)).h_full().bg(p.line)))
                            .when(!row, |d| d.h(px(SPLITTER_HIT)).cursor(CursorStyle::ResizeUpDown))
                            .hover(move |d| d.bg(p.acc.opacity(0.24)))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                                this.panels.split_drag = Some(SplitDrag { session: sid, stack, index: i - 1, start: axis(event.position), fraction });
                                cx.stop_propagation();
                            }));
                        el = el.child(handle);
                    }
                    let inner = self.node(sid, c, layout, chat, &p, window, cx);
                    let tile = div().flex_shrink(1.).flex_basis(px(0.)).min_w_0().min_h_0().overflow_hidden();
                    el = el.child(grow(if row { tile.h_full() } else { tile.w_full() }, c.flex()).child(inner));
                    before += c.flex();
                }
                let resize = move |this: &mut Self, point, done, cx: &mut Context<Self>| {
                    let Some(d) = this.panels.split_drag else { return };
                    if d.session != sid || d.stack != stack || this.current != Some(sid) {
                        return;
                    }
                    if done {
                        this.panels.split_drag = None;
                    }
                    let size = frame.get().size;
                    let usable = (if row { size.width } else { size.height }) - px(SPLITTER_HIT) * handles as f32;
                    if usable <= px(0.) {
                        return;
                    }
                    let fraction = d.fraction + (axis(point) - d.start) / usable;
                    this.layout_mut(sid).drag(stack, d.index, fraction);
                    this.save_layout(sid, done);
                    cx.notify();
                };
                let (on_move, on_up) = (resize.clone(), resize.clone());
                let split_el = el.on_mouse_move(cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        on_move(this, event.position, false, cx);
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| on_up(this, event.position, true, cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| resize(this, event.position, true, cx)));
                if is_side_dock && layout.side_split {
                    let tabs_tip = self.i18n.t("panel-dock-tabs");
                    v_flex()
                        .size_full()
                        .min_w_0()
                        .min_h_0()
                        .child(
                            h_flex()
                                .h(z(30.))
                                .flex_none()
                                .px(z(8.))
                                .items_center()
                                .justify_end()
                                .bg(p.chrome)
                                .border_b_1()
                                .border_color(p.line)
                                .child(
                                    gpui_component::button::Button::new("dock-to-tabs")
                                        .ghost()
                                        .xsmall()
                                        .icon(gpui_component::Icon::empty().path(ph!("columns")))
                                        .label(tabs_tip)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.layout_mut(sid).toggle_side_split();
                                            this.save_layout(sid, true);
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(div().flex_1().min_h_0().w_full().child(split_el))
                        .into_any_element()
                } else {
                    split_el.into_any_element()
                }
            }
        }
    }

    /// Renders open side panes as a tab bar with a one-click toggle to split side-by-side (#37).
    fn tabbed_side_dock(&mut self, sid: u64, layout: &Layout, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let panes = layout.side_panes();
        let active = layout.active_side_pane().unwrap_or(Pane::Picker);
        let plugin_views = self.plugin_views_snapshot();
        let split_tip = self.i18n.t("panel-dock-split");
        let mut bar = h_flex()
            .id("side-dock-tabs")
            .h(z(34.))
            .flex_none()
            .px(z(6.))
            .gap(z(4.))
            .items_center()
            .bg(p.chrome)
            .border_b_1()
            .border_color(p.line)
            .overflow_hidden();

        for (idx, pane) in panes.iter().copied().enumerate() {
            let is_on = pane == active;
            let (ic, label) = if pane == Pane::Plugin {
                match self.active_plugin_view(sid, &plugin_views) {
                    Some((_, v)) => (plugin_icon_path(v.icon.as_deref()), v.title.clone()),
                    None => (pane_icon(pane), self.i18n.t(pane_key(pane))),
                }
            } else {
                (pane_icon(pane), self.i18n.t(pane_key(pane)))
            };
            bar = bar.child(
                h_flex()
                    .id(SharedString::from(format!("dock-tab-{idx}-{pane:?}")))
                    .h(z(24.))
                    .px(z(8.))
                    .gap(z(5.))
                    .items_center()
                    .rounded(z(6.))
                    .cursor_pointer()
                    .text_size(z(12.))
                    .when(is_on, |d| d.bg(p.fill).text_color(p.text).font_weight(FontWeight::MEDIUM))
                    .when(!is_on, |d| d.text_color(p.muted).hover(move |st| st.bg(p.hover).text_color(p.text)))
                    .child(crate::view::icon(ic, crate::view::IC_SM, if is_on { p.text } else { p.muted }))
                    .child(div().max_w(z(120.)).truncate().child(label))
                    .child(
                        div()
                            .id(SharedString::from(format!("dock-tab-x-{idx}-{pane:?}")))
                            .p(z(2.))
                            .rounded(z(4.))
                            .hover(move |st| st.bg(p.hover))
                            .child(crate::view::icon(ph!("x"), 10., p.subtle))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.layout_mut(sid).close_pane(pane);
                                this.save_layout(sid, true);
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.layout_mut(sid).focus_tab(pane);
                        this.save_layout(sid, true);
                        cx.notify();
                    })),
            );
        }

        bar = bar.child(div().flex_1()).child(
            gpui_component::button::Button::new("dock-to-split")
                .ghost()
                .xsmall()
                .icon(gpui_component::Icon::empty().path(ph!("columns")))
                .tooltip(split_tip)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.layout_mut(sid).toggle_side_split();
                    this.save_layout(sid, true);
                    cx.notify();
                })),
        );

        let body = self.pane_tile(sid, active, &p, window, cx);
        v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(bar)
            .child(div().flex_1().min_h_0().w_full().child(body))
            .into_any_element()
    }

    /// A pane in its tile: a header (what it is, close) over its content.
    fn pane_tile(&mut self, sid: u64, pane: Pane, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let plugin_views = self.plugin_views_snapshot();
        let active_pv = (pane == Pane::Plugin).then(|| self.active_plugin_view(sid, &plugin_views).cloned()).flatten();
        let title = match &active_pv {
            Some((_, v)) => v.title.clone(),
            None => self.i18n.t(pane_key(pane)),
        };
        let header_icon = match &active_pv {
            Some((_, v)) => plugin_icon_path(v.icon.as_deref()),
            None => pane_icon(pane),
        };
        let body = match pane {
            Pane::Picker => self.picker(sid, &plugin_views, &p, cx),
            Pane::Terminal => self.terminal_panel(sid, &p, window, cx),
            Pane::Browser => self.browser_panel(&p, window, cx),
            Pane::Side => self.side_panel(sid, &p, cx),
            Pane::Changes => self.changes_panel(sid, &p, cx),
            Pane::Tasks => self.tasks_panel(sid, &p, cx),
            Pane::Artifact => self.artifact_panel(sid, &p, cx).unwrap_or_else(|| div().into_any_element()),
            Pane::Plugin => self.plugin_view_panel(sid, &plugin_views, &p, cx),
            Pane::Chat => div().into_any_element(),
        };
        let menu_entity = cx.entity();
        let items: Vec<(Pane, String, bool)> = self.pane_choices(sid).into_iter()
            .map(|q| (q, self.i18n.t(pane_key(q)), self.layout_of(sid).is_some_and(|l| l.shows(q))))
            .collect();
        let active_key_for_menu = self.layout_of(sid).and_then(|l| {
            l.shows(Pane::Plugin).then(|| {
                l.plugin_view.clone().or_else(|| plugin_views.first().map(|(k, _)| k.clone()))
            }).flatten()
        });
        let plugin_menu_items: Vec<(String, String, String, bool)> = plugin_views
            .iter()
            .map(|((pl, id), v)| {
                let on = active_key_for_menu.as_ref().is_some_and(|k| k.0 == *pl && k.1 == *id);
                (pl.clone(), id.clone(), v.title.clone(), on)
            })
            .collect();
        let busy_plugins = self.plugins.busy_plugins();
        let header_left: AnyElement = if pane == Pane::Plugin && !plugin_views.is_empty() {
            let active_key = active_pv.as_ref().map(|(k, _)| k);
            if plugin_views.len() > 1 {
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(z(4.))
                    .overflow_hidden()
                    .children(plugin_views.iter().enumerate().map(|(idx, ((pl, id), v))| {
                        let is_active = active_key.is_some_and(|k| k.0 == *pl && k.1 == *id);
                        let is_busy = busy_plugins.contains(pl);
                        let (pl_c, id_c) = (pl.clone(), id.clone());
                        let ic_color = if is_active { p.text } else { p.muted };
                        let leading: AnyElement = if is_busy {
                            crate::spinner::ispinner(SharedString::from(format!("pv-tab-sp-{idx}-{pl}-{id}")), crate::view::IC_SM, ic_color).into_any_element()
                        } else {
                            crate::view::icon(plugin_icon_path(v.icon.as_deref()), crate::view::IC_SM, ic_color).into_any_element()
                        };
                        h_flex()
                            .id(SharedString::from(format!("pv-tab-{idx}-{pl}-{id}")))
                            .h(z(24.))
                            .px(z(8.))
                            .gap(z(5.))
                            .rounded(z(6.))
                            .cursor_pointer()
                            .text_size(z(12.5))
                            .when(is_active, |d| d.bg(p.fill).text_color(p.text).font_weight(FontWeight::MEDIUM))
                            .when(!is_active, |d| d.text_color(p.muted).hover(move |st| st.bg(p.hover).text_color(p.text)))
                            .child(leading)
                            .child(div().max_w(z(130.)).truncate().child(v.title.clone()))
                            .when_some(v.badge.as_ref(), |d, b| {
                                d.child(div().size(z(5.5)).flex_none().rounded_full().bg(crate::view::color_of(&p, b.color)))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| this.show_plugin_view(sid, pl_c.clone(), id_c.clone(), cx)))
                    }))
                    .into_any_element()
            } else if let Some(((pl, id), v)) = &active_pv {
                let is_busy = busy_plugins.contains(pl);
                let leading: AnyElement = if is_busy {
                    crate::spinner::ispinner(SharedString::from(format!("pv-hdr-sp-{pl}-{id}")), crate::view::IC_SM, p.text).into_any_element()
                } else {
                    crate::view::icon(header_icon, crate::view::IC_SM, p.text).into_any_element()
                };
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(z(6.))
                    .items_center()
                    .child(
                        h_flex()
                            .h(z(24.))
                            .px(z(8.))
                            .gap(z(6.))
                            .rounded(z(6.))
                            .bg(p.fill)
                            .text_color(p.text)
                            .text_size(z(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(leading)
                            .child(div().min_w_0().truncate().child(v.title.clone())),
                    )
                    .when_some(v.badge.as_ref(), |d, b| d.child(plugin_badge(b, &p)))
                    .into_any_element()
            } else {
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(z(7.))
                    .items_center()
                    .child(crate::view::icon(header_icon, crate::view::IC_MD, p.muted))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .into_any_element()
            }
        } else {
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(z(7.))
                .items_center()
                .child(crate::view::icon(header_icon, crate::view::IC_MD, p.muted))
                .child(div().flex_1().min_w_0().truncate().child(title))
                .into_any_element()
        };
        let header_actions: Vec<AnyElement> = match &active_pv {
            Some(((pl, _), v)) => v
                .header_actions
                .iter()
                .enumerate()
                .map(|(idx, bt)| {
                    let pl_c = pl.clone();
                    let act = bt.action.clone();
                    let disabled = bt.disabled;
                    let tip = bt.label.clone();
                    let ic = plugin_icon_path(bt.icon.as_deref());
                    gpui_component::button::Button::new(SharedString::from(format!("pv-ha-{pl}-{idx}")))
                        .ghost()
                        .small()
                        .icon(gpui_component::Icon::empty().path(ic))
                        .tooltip(tip)
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, _, _| {
                            if !disabled {
                                this.plugin_action(&pl_c, act.clone());
                            }
                        }))
                        .into_any_element()
                })
                .collect(),
            None => vec![],
        };
        let card = v_flex()
            .size_full()
            .min_w_0()
            .bg(p.card)
            .rounded(z(8.))
            .border_1()
            .border_color(p.border)
            .overflow_hidden()
            .child(
                h_flex()
                    .h(z(34.))
                    .flex_none()
                    .px(z(8.))
                    .gap(z(4.))
                    .bg(p.chrome)
                    .font_weight(FontWeight::MEDIUM)
                    .border_b_1()
                    .border_color(p.line)
                    .text_size(z(13.))
                    .text_color(p.muted)
                    .child(header_left)
                    .children(header_actions)
                    // Claude's "+": every pane + plugin views as checkbox items.
                    .child(
                        gpui_component::button::Button::new(SharedString::from(format!("pane-add-{pane:?}")))
                            .ghost()
                            .small()
                            .icon(gpui_component::Icon::empty().path(ph!("plus")))
                            .tooltip(self.i18n.t("panel-add"))
                            .dropdown_menu(move |menu, _, _| {
                                let mut menu = menu.min_w(z(240.));
                                for (q, label, on) in &items {
                                    let (e, q) = (menu_entity.clone(), *q);
                                    menu = menu.item(gpui_component::menu::PopupMenuItem::new(format!("{label}   {}", pane_shortcut(q))).checked(*on).on_click(move |_, window, cx| e.update(cx, |m, cx| m.toggle_pane(q, window, cx))));
                                }
                                if !plugin_menu_items.is_empty() {
                                    menu = menu.separator();
                                    for (pl, vid, label, on) in &plugin_menu_items {
                                        let (e, pl, vid) = (menu_entity.clone(), pl.clone(), vid.clone());
                                        menu = menu.item(gpui_component::menu::PopupMenuItem::new(label.clone()).checked(*on).on_click(move |_, _, cx| {
                                            e.update(cx, |m, cx| m.toggle_plugin_view(sid, pl.clone(), vid.clone(), cx));
                                        }));
                                    }
                                }
                                menu
                            }),
                    )
                    .child(
                        gpui_component::button::Button::new(SharedString::from(format!("pane-x-{pane:?}")))
                            .ghost()
                            .small()
                            .icon(gpui_component::Icon::empty().path(ph!("x")))
                            .tooltip(self.i18n.t("panel-close"))
                            .on_click(cx.listener(move |this, _, window, cx| this.toggle_pane(pane, window, cx))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
            .with_animation(
                SharedString::from(format!("pane-in-{pane:?}-{}", self.panels.opened.get(&pane).copied().unwrap_or(0))),
                gpui::Animation::new(Duration::from_millis(300)).with_easing(ease_out_quart),
                |el, t| el.opacity(t).relative().left(px((1. - t) * 24.)),
            );
        div().size_full().min_w_0().min_h_0().p(z(4.)).child(card).into_any_element()
    }

    fn pane_choices(&self, sid: u64) -> Vec<Pane> {
        let mut panes = Pane::MENU.to_vec();
        if self.sessions.iter().any(|s| s.id == sid && !s.t.artifacts.is_empty()) {
            panes.push(Pane::Artifact);
        }
        panes
    }

    /// No pane chosen: the list, centered, with shortcuts.
    fn picker(&self, sid: u64, plugin_views: &[((String, String), moe_plugins::wit_ui::View)], p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let mut list = v_flex().gap(z(4.)).w_full().max_w(z(340.)).px(z(12.));
        for q in self.pane_choices(sid) {
            let label = self.i18n.t(pane_key(q));
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("pick-{q:?}")))
                    .h(z(36.))
                    .px(z(10.))
                    .gap(z(12.))
                    .rounded(z(8.))
                    .cursor_pointer()
                    .hover(move |st| st.bg(p.hover))
                    .child(crate::view::icon(pane_icon(q), 18., p.muted))
                    .child(div().flex_1().text_size(z(15.)).text_color(p.text).child(label))
                    .child(div().text_size(z(13.)).text_color(p.subtle).child(pane_shortcut(q)))
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle_pane(q, window, cx))),
            );
        }
        if !plugin_views.is_empty() {
            list = list
                .child(div().h(z(1.)).my(z(8.)).bg(p.line))
                .child(
                    div()
                        .px(z(10.))
                        .pb(z(2.))
                        .text_size(z(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.subtle)
                        .child(self.i18n.t("panel-plugins-section")),
                );
            for (idx, ((pl, id), v)) in plugin_views.iter().enumerate() {
                let (pl_c, id_c) = (pl.clone(), id.clone());
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("pick-pl-{idx}-{pl}-{id}")))
                        .h(z(38.))
                        .px(z(10.))
                        .gap(z(12.))
                        .rounded(z(8.))
                        .cursor_pointer()
                        .hover(move |st| st.bg(p.hover))
                        .child(crate::view::icon(plugin_icon_path(v.icon.as_deref()), 18., p.muted))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_size(z(14.)).text_color(p.text).truncate().child(v.title.clone()))
                                .when_some(v.subtitle.clone(), |d, sub| {
                                    d.child(div().text_size(z(11.5)).text_color(p.subtle).truncate().child(sub))
                                }),
                        )
                        .when_some(v.badge.as_ref(), |d, b| d.child(plugin_badge(b, &p)))
                        .on_click(cx.listener(move |this, _, _, cx| this.show_plugin_view(sid, pl_c.clone(), id_c.clone(), cx))),
                );
            }
        }
        div().id("pane-picker").size_full().overflow_y_scroll()
            .child(div().min_h_full().flex().items_center().justify_center().child(list))
            .into_any_element()
    }
}

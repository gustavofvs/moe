//! The session's tile layout, after Claude Desktop's side panes: the chat and the panes
//! the user opens (Alterações, Navegador, Terminal, Conversa paralela, Tarefas) are tiles
//! of one tree (crate::tiles), resized by dragging the splitters between them, remembered
//! per session. With no pane chosen, the side area lists them, like Claude's.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AnyElement, Bounds, Context, CursorStyle, DragMoveEvent, FocusHandle, FontWeight, Hsla, IntoElement, KeyDownEvent, Pixels, Render, SharedString, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use gpui_component::text::TextView;
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::DropdownMenu as _;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use moe_core::Item;

use crate::app::Moe;
use crate::bx;
use crate::theme::{Pal, z};
use crate::tiles::{Dir, Layout, Node, Pane};

/// State the panes keep across renders.
pub struct Panels {
    pub terms: HashMap<u64, moe_term::Term>,
    pub term_focus: FocusHandle,
    pub term_size: (u16, u16),
    pub term_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub ticking: bool,
    pub web: Option<Rc<moe_web::Web>>,
    pub web_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub web_url: gpui::Entity<InputState>,
    /// Main session → its side conversation.
    pub side: HashMap<u64, u64>,
    pub side_input: gpui::Entity<TextareaState>,
    /// Alterações: (when read, files with +/−), and the file whose diff is open.
    pub changes: Option<(Instant, Vec<(String, u64, u64)>)>,
    pub change_open: Option<String>,
    last_save: Option<Instant>,
}

impl Panels {
    pub fn new(window: &mut Window, cx: &mut Context<Moe>, placeholder: String) -> Self {
        Panels {
            terms: HashMap::new(),
            term_focus: cx.focus_handle(),
            term_size: (0, 0),
            term_bounds: Rc::new(Cell::new(Bounds::default())),
            ticking: false,
            web: None,
            web_bounds: Rc::new(Cell::new(Bounds::default())),
            web_url: cx.new(|cx| InputState::new(window, cx).placeholder("localhost:3000")),
            side: HashMap::new(),
            side_input: cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 6).submit_on_enter(true).placeholder(placeholder)),
            changes: None,
            change_open: None,
            last_save: None,
        }
    }
}

/// A splitter being dragged: which stack, after which child.
#[derive(Clone)]
pub struct SplitDrag {
    stack: u64,
    index: usize,
}

impl Render for SplitDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// flex-grow with a weight (GPUI only has flex_grow() = 1).
fn grow(mut d: gpui::Div, w: f32) -> gpui::Div {
    d.style().flex_grow = Some(w);
    d
}

fn rgb(c: moe_term::Rgb) -> Hsla {
    gpui::Rgba { r: f32::from(c.r) / 255., g: f32::from(c.g) / 255., b: f32::from(c.b) / 255., a: 1. }.into()
}

pub fn pane_icon(p: Pane) -> &'static str {
    match p {
        Pane::Changes => bx!("git-branch"),
        Pane::Browser => bx!("globe"),
        Pane::Terminal => bx!("terminal"),
        Pane::Side => bx!("chat"),
        Pane::Tasks => bx!("list-check"),
        Pane::Chat | Pane::Picker => bx!("columns"),
    }
}

pub fn pane_key(p: Pane) -> &'static str {
    match p {
        Pane::Changes => "changes",
        Pane::Browser => "panel-browser",
        Pane::Terminal => "panel-terminal",
        Pane::Side => "panel-side",
        Pane::Tasks => "panel-tasks",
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
    /// The current session's layout (loaded from the database the first time).
    pub fn layout_of(&self, sid: u64) -> Layout {
        self.layouts.get(&sid).cloned().unwrap_or_default()
    }

    fn layout_mut(&mut self, sid: u64) -> &mut Layout {
        if !self.layouts.contains_key(&sid) {
            let key = self.sessions.iter().find(|s| s.id == sid).map(|s| s.key.clone()).unwrap_or_default();
            let saved = crate::store::with("tiles", |db| db.setting(&format!("tiles:{key}"))).flatten().and_then(|t| serde_json::from_str::<Layout>(&t).ok());
            self.layouts.insert(sid, saved.unwrap_or_default());
        }
        self.layouts.get_mut(&sid).expect("inserted above")
    }

    fn save_layout(&mut self, sid: u64, force: bool) {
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
        if opened && pane == Pane::Terminal {
            window.focus(&self.panels.term_focus, cx);
        }
        if opened && pane == Pane::Side {
            self.panels.side_input.update(cx, |s, cx| s.focus(window, cx));
        }
        self.save_layout(sid, true);
        cx.notify();
    }

    /// The title bar's side-area button: open it (with the pane list) or close every pane.
    pub fn toggle_side_area(&mut self, cx: &mut Context<Self>) {
        let Some(sid) = self.current else { return };
        let flex = self.pane_flex;
        let l = self.layout_mut(sid);
        if l.side_open() {
            l.close_side();
        } else {
            l.open_picker(flex);
        }
        self.save_layout(sid, true);
        cx.notify();
    }

    /// The session's tiles, with `chat` as the chat tile.
    pub fn tiles_view(&mut self, sid: u64, chat: AnyElement, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut layout = self.layout_of(sid);
        layout.alloc_ids();
        let browsing = layout.has(Pane::Browser);
        if !browsing && let Some(w) = &self.panels.web {
            w.set_visible(false);
        }
        let mut chat = Some(chat);
        self.node(sid, &layout.root, &mut chat, p, window, cx)
    }

    fn node(&mut self, sid: u64, n: &Node, chat: &mut Option<AnyElement>, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        match n {
            Node::Tile { pane: Pane::Chat, .. } => chat.take().unwrap_or_else(|| div().into_any_element()),
            Node::Tile { pane, .. } => self.pane_tile(sid, *pane, &p, window, cx),
            Node::Stack { id, dir, children, .. } => {
                let stack = *id;
                let row = *dir == Dir::Row;
                let mut el = if row { h_flex() } else { v_flex() }.size_full().min_w_0().min_h_0();
                for (i, c) in children.iter().enumerate() {
                    if i > 0 {
                        // The splitter between child i-1 and i (a hairline that grabs a few px).
                        let handle = div()
                            .id(SharedString::from(format!("split-{stack}-{i}")))
                            .flex_none()
                            .flex()
                            .justify_center()
                            .when(row, |d| d.w(px(5.)).h_full().cursor(CursorStyle::ResizeLeftRight).child(div().w(px(1.)).h_full().bg(p.line)))
                            .when(!row, |d| d.h(px(5.)).w_full().cursor(CursorStyle::ResizeUpDown).child(div().h(px(1.)).w_full().bg(p.line)))
                            .on_drag(SplitDrag { stack, index: i - 1 }, |d, _, _, cx| cx.new(|_| d.clone()));
                        el = el.child(handle);
                    }
                    let inner = self.node(sid, c, chat, &p, window, cx);
                    el = el.child(grow(div().flex_shrink(1.).flex_basis(px(0.)).min_w_0().min_h_0().h_full(), c.flex()).child(inner));
                }
                el.on_drag_move::<SplitDrag>(cx.listener(move |this, ev: &DragMoveEvent<SplitDrag>, _, cx| {
                    let d = ev.drag(cx).clone();
                    if d.stack != stack {
                        return;
                    }
                    let b = ev.bounds;
                    let frac = if row { (ev.event.position.x - b.left()) / b.size.width } else { (ev.event.position.y - b.top()) / b.size.height };
                    if let Some(s) = this.current {
                        this.layout_mut(s).drag(stack, d.index, frac);
                        this.save_layout(s, false);
                        cx.notify();
                    }
                }))
                .into_any_element()
            }
        }
    }

    /// A pane in its tile: a header (what it is, close) over its content.
    fn pane_tile(&mut self, sid: u64, pane: Pane, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let title = self.i18n.t(pane_key(pane));
        let body = match pane {
            Pane::Picker => self.picker(&p, cx),
            Pane::Terminal => self.terminal_panel(sid, &p, window, cx),
            Pane::Browser => self.browser_panel(&p, window, cx),
            Pane::Side => self.side_panel(sid, &p, cx),
            Pane::Changes => self.changes_panel(sid, &p, cx),
            Pane::Tasks => self.tasks_panel(sid, &p, cx),
            Pane::Chat => div().into_any_element(),
        };
        let menu_entity = cx.entity();
        let open_now = self.layout_of(sid).panes();
        let items: Vec<(Pane, String, bool)> = Pane::MENU.iter().map(|q| (*q, self.i18n.t(pane_key(*q)), open_now.contains(q))).collect();
        v_flex()
            .size_full()
            .min_w_0()
            .bg(p.content)
            // Below the window's title bar (it floats over the chat, not over panes).
            .pt(z(44.))
            .child(
                h_flex()
                    .h(z(36.))
                    .flex_none()
                    .px(z(10.))
                    .gap(z(8.))
                    .border_b_1()
                    .border_color(p.line)
                    .text_size(z(13.))
                    .text_color(p.muted)
                    .when(pane != Pane::Picker, |d| d.child(crate::view::icon(pane_icon(pane), 14., p.muted)).child(div().flex_1().min_w_0().truncate().child(title)))
                    .when(pane == Pane::Picker, |d| d.child(div().flex_1()))
                    // Claude's "+": every pane as a checkbox item.
                    .child(
                        gpui_component::button::Button::new(SharedString::from(format!("pane-add-{pane:?}")))
                            .ghost()
                            .xsmall()
                            .icon(gpui_component::Icon::empty().path(bx!("plus")))
                            .dropdown_menu(move |menu, _, _| {
                                let mut menu = menu.min_w(z(240.));
                                for (q, label, on) in &items {
                                    let (e, q) = (menu_entity.clone(), *q);
                                    menu = menu.item(gpui_component::menu::PopupMenuItem::new(format!("{label}   {}", pane_shortcut(q))).checked(*on).on_click(move |_, window, cx| e.update(cx, |m, cx| m.toggle_pane(q, window, cx))));
                                }
                                menu
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("pane-x-{pane:?}")))
                            .size(z(22.))
                            .rounded(z(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |st| st.bg(p.hover))
                            .child(crate::view::icon(bx!("x"), 13., p.subtle))
                            .on_click(cx.listener(move |this, _, window, cx| this.toggle_pane(pane, window, cx))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// No pane chosen: the list, centered, with shortcuts (Claude's empty side pane).
    fn picker(&self, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let mut list = v_flex().gap(z(4.)).w_full().max_w(z(340.)).px(z(12.));
        for q in Pane::MENU {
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
        div().size_full().flex().items_center().justify_center().child(list).into_any_element()
    }

    // ---- Terminal -----------------------------------------------------------------------

    fn terminal_panel(&mut self, sid: u64, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let mono = cx.theme().mono_font_family.clone();
        // Grid size from the space the panel has (cell ≈ 0.6em wide, 1.35em tall).
        let font = z(12.5);
        let (cw, lh) = (f32::from(font) * 0.6, f32::from(font) * 1.35);
        // Grid from the tile's last painted size.
        let b = self.panels.term_bounds.get();
        let (bw, bh) = if b.size.width > px(0.) { (f32::from(b.size.width), f32::from(b.size.height)) } else { (f32::from(z(480.)), f32::from(window.viewport_size().height) * 0.6) };
        let cols = ((bw - f32::from(z(24.))) / cw).max(20.) as u16;
        let rows = ((bh - f32::from(z(24.))) / lh).max(5.) as u16;
        let cwd = self.sessions.iter().find(|s| s.id == sid).map_or_else(|| self.cwd.clone(), |s| s.cwd.clone());
        if !self.panels.terms.contains_key(&sid) {
            match moe_term::Term::spawn(&cwd, rows, cols) {
                Ok(t) => {
                    tracing::info!(sid, cwd = %cwd.display(), rows, cols, "terminal started");
                    self.panels.terms.insert(sid, t);
                }
                Err(e) => return div().p(z(16.)).text_color(p.red).child(format!("{e}")).into_any_element(),
            }
        }
        let term = &self.panels.terms[&sid];
        if self.panels.term_size != (rows, cols) {
            term.resize(rows, cols);
            self.panels.term_size = (rows, cols);
        }
        let grid = term.snapshot();
        let exited = term.exited();
        self.ensure_term_ticking(cx);
        let mut lines = v_flex().font_family(mono).text_size(font).line_height(px(lh));
        for (r, row) in grid.rows.iter().enumerate() {
            // Runs of cells with the same look become one span.
            let mut line = h_flex().h(px(lh));
            let mut run = String::new();
            let mut style: Option<(Hsla, Option<Hsla>, bool)> = None;
            let flush = |line: gpui::Div, run: &mut String, style: &Option<(Hsla, Option<Hsla>, bool)>| {
                if run.is_empty() {
                    return line;
                }
                let (fg, bg, bold) = style.unwrap_or((p.text, None, false));
                let t = std::mem::take(run);
                line.child(div().text_color(fg).when_some(bg, |d, b| d.bg(b)).when(bold, |d| d.font_weight(FontWeight::BOLD)).child(t))
            };
            for (c, cell) in row.iter().enumerate() {
                let cursor = grid.cursor_visible && grid.cursor == (r as u16, c as u16);
                let (mut fg, mut bg) = (rgb(cell.fg), cell.bg.map(rgb));
                if cell.inverse {
                    let old = fg;
                    fg = bg.unwrap_or(p.content);
                    bg = Some(old);
                }
                if cursor {
                    bg = Some(p.text.opacity(0.75));
                    fg = p.content;
                }
                let st = Some((fg, bg, cell.bold));
                if st != style {
                    line = flush(line, &mut run, &style);
                    style = st;
                }
                run.push(if cell.ch == '\0' { ' ' } else { cell.ch });
            }
            line = flush(line, &mut run, &style);
            lines = lines.child(line);
        }
        if exited {
            lines = lines.child(div().pt(z(8.)).text_color(p.subtle).child(self.i18n.t("term-exited")));
        }
        let cell = self.panels.term_bounds.clone();
        div()
            .id("terminal")
            .relative()
            .size_full()
            .overflow_hidden()
            .child(gpui::canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().size_full())
            .p(z(12.))
            .bg(gpui::rgb(0x111111))
            .track_focus(&self.panels.term_focus)
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, window, cx| window.focus(&this.panels.term_focus, cx)))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| this.term_key(sid, ev, cx)))
            .child(lines)
            .into_any_element()
    }

    fn term_key(&mut self, sid: u64, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        // The shell ended (exit, ^D): any key opens a new one.
        if self.panels.terms.get(&sid).is_some_and(moe_term::Term::exited) {
            self.panels.terms.remove(&sid);
            self.panels.term_size = (0, 0);
            tracing::info!(sid, "terminal reopened");
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let Some(term) = self.panels.terms.get(&sid) else { return };
        let m = &ev.keystroke.modifiers;
        if m.platform {
            return; // ⌘ shortcuts stay Moe's
        }
        let bytes = match (&ev.keystroke.key_char, m.control) {
            (Some(s), false) if !s.is_empty() => s.as_bytes().to_vec(),
            _ => moe_term::key_bytes_mode(&ev.keystroke.key, m.control, m.alt, m.shift, term.app_cursor()),
        };
        if !bytes.is_empty() {
            term.write(&bytes);
            cx.stop_propagation();
        }
    }

    /// Redraws the terminal while its panel is open and the shell writes.
    fn ensure_term_ticking(&mut self, cx: &mut Context<Self>) {
        if self.panels.ticking {
            return;
        }
        self.panels.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(33)).await;
                let go = this.update(cx, |this, cx| {
                    let open = this.current.is_some_and(|s| this.layout_of(s).has(Pane::Terminal));
                    if !open {
                        this.panels.ticking = false;
                        return false;
                    }
                    if this.current.and_then(|s| this.panels.terms.get(&s)).is_some_and(moe_term::Term::changed) {
                        cx.notify();
                    }
                    true
                });
                if !matches!(go, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    // ---- Navegador ----------------------------------------------------------------------

    fn browser_panel(&mut self, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        if self.panels.web.is_none() {
            let url = self.panels.web_url.read(cx).value().to_string();
            // A placeholder rect: the canvas below moves the view onto the tile once painted.
            match moe_web::Web::new(&*window, moe_web::Rect { x: 0., y: 0., w: 1., h: 1. }, &url) {
                Ok(w) => {
                    tracing::info!(%url, "browser pane opened");
                    self.panels.web = Some(Rc::new(w));
                }
                Err(e) => return div().p(z(16.)).text_color(p.red).child(format!("{e}")).into_any_element(),
            }
        }
        if let Some(u) = self.panels.web.as_ref().and_then(|w| w.url())
            && u != "about:blank"
            && self.panels.web_url.read(cx).value() != u
            && !gpui::Focusable::focus_handle(self.panels.web_url.read(cx), cx).is_focused(window)
        {
            self.panels.web_url.update(cx, |s, cx| s.set_value(u, window, cx));
        }
        let nav = |id: &'static str, ic: &'static str, cx: &mut Context<Self>, f: fn(&moe_web::Web)| {
            div()
                .id(id)
                .size(z(26.))
                .rounded(z(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |st| st.bg(p.hover))
                .child(crate::view::icon(ic, 16., p.muted))
                .on_click(cx.listener(move |this, _, _, _| {
                    if let Some(w) = &this.panels.web {
                        f(w);
                    }
                }))
        };
        let web = self.panels.web.clone();
        let last = self.panels.web_bounds.clone();
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .h(z(40.))
                    .flex_none()
                    .px(z(8.))
                    .gap(z(4.))
                    .border_b_1()
                    .border_color(p.line)
                    .child(nav("web-back", bx!("chevron-left"), cx, moe_web::Web::back))
                    .child(nav("web-fwd", bx!("chevron-right"), cx, moe_web::Web::forward))
                    .child(nav("web-reload", bx!("revision"), cx, moe_web::Web::reload))
                    .child(div().flex_1().child(Input::new(&self.panels.web_url).small())),
            )
            // The native WKWebView sits over this area. Its frame is set after the frame is
            // painted (cx.defer): moving a native view mid-paint re-enters GPUI.
            .child(div().flex_1().min_h_0().child(gpui::canvas(
                move |b, _, _| b,
                move |b, _, _, cx| {
                    if last.get() != b {
                        last.set(b);
                        let web = web.clone();
                        cx.defer(move |_| {
                            if let Some(w) = web {
                                w.set_bounds(moe_web::Rect { x: f64::from(f32::from(b.left())), y: f64::from(f32::from(b.top())), w: f64::from(f32::from(b.size.width)), h: f64::from(f32::from(b.size.height)) });
                                w.set_visible(true);
                            }
                        });
                    }
                },
            ).size_full()))
            .into_any_element()
    }

    /// Enter in the address bar.
    pub fn web_go(&mut self, cx: &mut Context<Self>) {
        let url = moe_web::normalize_url(self.panels.web_url.read(cx).value().trim());
        tracing::info!(%url, "browser go");
        if let Some(w) = &self.panels.web {
            w.load(&url);
        }
        cx.notify();
    }

    // ---- Alterações ----------------------------------------------------------------------

    fn changes_panel(&mut self, sid: u64, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let cwd = self.sessions.iter().find(|s| s.id == sid).map_or_else(|| self.cwd.clone(), |s| s.cwd.clone());
        let stale = self.panels.changes.as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(3));
        if stale {
            let out = std::process::Command::new("git").arg("-C").arg(&cwd).args(["diff", "--numstat", "HEAD"]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
            let files = out.lines().filter_map(|l| {
                let mut it = l.split('\t');
                let (a, r, f) = (it.next()?, it.next()?, it.next()?);
                Some((f.to_string(), a.parse().unwrap_or(0), r.parse().unwrap_or(0)))
            }).collect();
            self.panels.changes = Some((Instant::now(), files));
        }
        let files = self.panels.changes.as_ref().map(|(_, f)| f.clone()).unwrap_or_default();
        let open = self.panels.change_open.clone();
        let mut list = v_flex().gap(z(2.)).p(z(8.));
        if files.is_empty() {
            list = list.child(div().p(z(12.)).text_size(z(13.)).text_color(p.subtle).child(self.i18n.t("changes-none")));
        }
        for (f, a, r) in &files {
            let fp = f.clone();
            let on = open.as_deref() == Some(f.as_str());
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("chg-{f}")))
                    .h(z(30.))
                    .px(z(8.))
                    .gap(z(8.))
                    .rounded(z(6.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.sel))
                    .hover(move |st| st.bg(p.hover))
                    .text_size(z(13.))
                    .child(div().flex_1().min_w_0().truncate().child(f.clone()))
                    .child(div().text_color(p.green).child(format!("+{a}")))
                    .child(div().text_color(p.red).child(format!("−{r}")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.panels.change_open = if this.panels.change_open.as_deref() == Some(fp.as_str()) { None } else { Some(fp.clone()) };
                        cx.notify();
                    })),
            );
        }
        let diff = open.map(|f| {
            let out = std::process::Command::new("git").arg("-C").arg(&cwd).args(["diff", "HEAD", "--"]).arg(&f).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
            div().px(z(12.)).pb(z(12.)).text_size(z(12.)).child(TextView::markdown(SharedString::from(format!("chg-diff-{f}")), format!("```diff\n{out}\n```")).selectable(true))
        });
        div().id("changes").size_full().overflow_y_scroll().child(list).when_some(diff, |d, x| d.child(x)).into_any_element()
    }

    // ---- Tarefas em segundo plano -------------------------------------------------------

    fn tasks_panel(&mut self, sid: u64, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let kids: Vec<(u64, String, &'static str, bool)> = self
            .sessions
            .iter()
            .filter(|s| s.parent == Some(sid) && !s.archived)
            .map(|s| (s.id, s.display_title().to_string(), s.status(), s.running || s.connecting))
            .collect();
        let mut list = v_flex().gap(z(2.)).p(z(8.));
        if kids.is_empty() {
            list = list.child(div().p(z(12.)).text_size(z(13.)).text_color(p.subtle).child(self.i18n.t("tasks-none")));
        }
        for (id, title, status, busy) in kids {
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("task-{id}")))
                    .h(z(32.))
                    .px(z(8.))
                    .gap(z(8.))
                    .rounded(z(6.))
                    .cursor_pointer()
                    .hover(move |st| st.bg(p.hover))
                    .text_size(z(13.))
                    .child(div().size(z(7.)).rounded_full().bg(if busy { p.acc } else { p.subtle }))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .child(div().text_color(p.subtle).child(status))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx))),
            );
        }
        div().id("tasks").size_full().overflow_y_scroll().child(list).into_any_element()
    }

    // ---- Conversa paralela ------------------------------------------------------------

    fn side_panel(&mut self, sid: u64, p: &Pal, _cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let i = &self.i18n;
        let side = self.panels.side.get(&sid).and_then(|id| self.sessions.iter().find(|s| s.id == *id));
        let mut col = v_flex().gap(z(10.)).p(z(14.));
        match side {
            None => {
                col = col.child(div().pt(z(24.)).text_center().text_size(z(14.)).text_color(p.subtle).child(i.t("side-empty")));
            }
            Some(s) => {
                for (n, it) in s.t.items.iter().enumerate() {
                    let k = (s.id << 20) as usize + n;
                    match it {
                        Item::User { text, .. } => {
                            col = col.child(h_flex().justify_end().child(div().max_w(relative_85()).px(z(12.)).py(z(8.)).rounded(z(12.)).bg(p.fill).text_size(z(14.)).child(text.clone())));
                        }
                        Item::Agent { text, .. } => {
                            col = col.child(div().text_size(z(14.)).line_height(z(21.)).child(TextView::markdown(SharedString::from(format!("side-md-{k}")), text.clone()).selectable(true)));
                        }
                        Item::Tool(t) => {
                            col = col.child(div().text_size(z(13.)).text_color(p.subtle).truncate().child(t.title.clone()));
                        }
                        Item::Error { text } => col = col.child(div().text_size(z(13.)).text_color(p.red).child(text.clone())),
                        _ => {}
                    }
                }
                if s.running || s.connecting {
                    col = col.child(h_flex().gap(z(8.)).text_size(z(13.)).text_color(p.subtle).child(crate::view::glyph("side-glyph", p.acc)).child(i.t("thinking")));
                }
            }
        }
        v_flex()
            .size_full()
            .child(div().id("side-scroll").flex_1().min_h_0().overflow_y_scroll().child(col))
            .child(div().p(z(10.)).child(div().rounded(z(12.)).border_1().border_color(p.border).bg(p.card).px(z(10.)).py(z(6.)).text_size(z(14.)).child(Textarea::new(&self.panels.side_input).appearance(false))))
            .into_any_element()
    }

    /// A message in the side chat: its own session (hidden from the sidebar) that got the
    /// main conversation as context and is told not to change anything unless asked.
    pub fn side_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.panels.side_input.read(cx).value().trim().to_string();
        let Some(main) = self.current else { return };
        if text.is_empty() {
            return;
        }
        self.panels.side_input.update(cx, |s, cx| s.set_value("", window, cx));
        let existing = self.panels.side.get(&main).copied().filter(|id| self.sessions.iter().any(|s| s.id == *id));
        let id = match existing {
            Some(id) => id,
            None => {
                let Some(m) = self.sessions.iter().find(|s| s.id == main) else { return };
                let (agent, cwd, title, context) = (m.agent, m.cwd.clone(), m.display_title().to_string(), crate::app::transcript_markdown(m));
                let id = self.create_session(agent, cwd, Some(main), cx);
                if let Some(s) = self.session_mut(id) {
                    s.role = "side".into();
                    s.title = format!("↳ {title}");
                    s.preamble = Some(format!(
                        "This is a side conversation next to the main one below. Answer questions about it, explore, explain; do not change files or run anything with side effects unless the user here asks for it explicitly.\n\n--- main conversation ---\n{context}"
                    ));
                }
                self.panels.side.insert(main, id);
                tracing::info!(main, side = id, "side chat started");
                id
            }
        };
        if self.sessions.iter().any(|s| s.id == id && s.running) {
            return;
        }
        self.send_user(id, text, vec![], cx);
        cx.notify();
    }
}

fn relative_85() -> gpui::DefiniteLength {
    gpui::relative(0.85)
}

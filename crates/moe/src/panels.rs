//! The session's tile layout, after Claude Desktop's side panes: the chat and the panes
//! the user opens (Alterações, Navegador, Terminal, Conversa paralela, Tarefas) are tiles
//! of one tree (crate::tiles), resized by dragging the splitters between them, remembered
//! per session. With no pane chosen, the side area lists them, like Claude's.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AnimationExt as _, AnyElement, Bounds, Context, CursorStyle, DragMoveEvent, FocusHandle, FontWeight, Hsla, IntoElement, KeyDownEvent, Pixels, Render, SharedString, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use gpui_component::text::TextView;
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::DropdownMenu as _;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use moe_core::{BgTask, Item, TaskStatus};

use crate::app::Moe;
use crate::bx;
use crate::theme::{Pal, z};
use crate::tiles::{Dir, Layout, Node, Pane};

/// State the panes keep across renders.
pub struct Panels {
    /// Session → its Terminal tabs (the user's and the ones its agent opened).
    pub terms: HashMap<u64, Vec<TermTab>>,
    /// Session → the tab on screen.
    pub term_tab: HashMap<u64, u32>,
    next_tab: u32,
    /// Pane → how many times it was opened (keys its entrance animation).
    pub opened: HashMap<Pane, u64>,
    pub term_focus: FocusHandle,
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
    /// Tarefas: background tasks expanded to their summary, and "Concluído" folded.
    pub tasks_open: HashSet<String>,
    pub tasks_done_closed: bool,
    /// A 1 s redraw is pending for the live elapsed times.
    tasks_tick: bool,
}

impl Panels {
    pub fn new(window: &mut Window, cx: &mut Context<Moe>, placeholder: String) -> Self {
        Panels {
            terms: HashMap::new(),
            term_tab: HashMap::new(),
            next_tab: 1,
            opened: HashMap::new(),
            term_focus: cx.focus_handle(),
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
            tasks_open: HashSet::new(),
            tasks_done_closed: false,
            tasks_tick: false,
        }
    }
}

/// One tab of a session's Terminal pane, after Claude's (the agent can open, type into,
/// read and stop tabs; the user sees and controls the same tabs).
pub struct TermTab {
    pub id: u32,
    pub title: String,
    pub cwd: std::path::PathBuf,
    pub term: moe_term::Term,
    pub by_agent: bool,
    size: (u16, u16),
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
                // The chat's colour shows between the pane cards (no band in the window's chrome colour).
                let mut el = if row { h_flex() } else { v_flex() }.size_full().min_w_0().min_h_0().bg(p.content);
                for (i, c) in children.iter().enumerate() {
                    if i > 0 {
                        // The splitter between child i-1 and i: an invisible strip that grabs a few px
                        // (the pane cards' outlines already mark the edge).
                        let handle = div()
                            .id(SharedString::from(format!("split-{stack}-{i}")))
                            .flex_none()
                            .when(row, |d| d.w(px(6.)).h_full().cursor(CursorStyle::ResizeLeftRight))
                            .when(!row, |d| d.h(px(6.)).w_full().cursor(CursorStyle::ResizeUpDown))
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
        // A card, like Claude Desktop's tiles: 1px outline, rounded, content clipped, room around it.
        let card = v_flex()
            .size_full()
            .min_w_0()
            .bg(p.content)
            .rounded(z(12.))
            .border_1()
            .border_color(p.border)
            .overflow_hidden()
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
            .with_animation(
                SharedString::from(format!("pane-in-{pane:?}-{}", self.panels.opened.get(&pane).copied().unwrap_or(0))),
                gpui::Animation::new(Duration::from_millis(300)).with_easing(ease_out_quart),
                |el, t| el.opacity(t).relative().left(px((1. - t) * 24.)),
            );
        div().size_full().min_w_0().min_h_0().p(z(6.)).child(card).into_any_element()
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
        if self.panels.terms.get(&sid).is_none_or(Vec::is_empty)
            && let Err(e) = self.open_term_tab(sid, &cwd, None, false, rows, cols)
        {
            return div().p(z(16.)).text_color(p.red).child(format!("{e}")).into_any_element();
        }
        let active = self.panels.term_tab.get(&sid).copied();
        let tabs = self.panels.terms.get_mut(&sid).expect("opened above");
        let idx = tabs.iter().position(|t| Some(t.id) == active).unwrap_or(0);
        if tabs[idx].size != (rows, cols) {
            tabs[idx].term.resize(rows, cols);
            tabs[idx].size = (rows, cols);
        }
        let grid = tabs[idx].term.snapshot();
        let exited = tabs[idx].term.exited();
        let active_id = tabs[idx].id;
        let strip: Vec<(u32, String, bool)> = tabs.iter().map(|t| (t.id, t.term.title().unwrap_or_else(|| t.title.clone()), t.term.exited())).collect();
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
        // Tabs show once there is more than one (the agent's own runs, dev servers, …).
        let tab_strip = (strip.len() > 1).then(|| {
            h_flex().flex_none().gap(z(2.)).px(z(6.)).py(z(4.)).bg(gpui::rgb(0x161616)).children(strip.into_iter().map(|(id, title, dead)| {
                let on = id == active_id;
                h_flex()
                    .id(SharedString::from(format!("term-tab-{id}")))
                    .px(z(8.))
                    .h(z(24.))
                    .rounded(z(6.))
                    .text_size(z(12.))
                    .max_w(z(180.))
                    .text_color(if on { p.text } else { p.muted })
                    .when(on, |d| d.bg(p.fill))
                    .hover(|d| d.bg(p.hover))
                    .child(div().truncate().when(dead, |d| d.line_through()).child(title))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.panels.term_tab.insert(sid, id);
                        window.focus(&this.panels.term_focus, cx);
                        cx.notify();
                    }))
            }))
        });
        v_flex().size_full().children(tab_strip).child(div()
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
            .child(lines))
            .into_any_element()
    }

    /// Opens a Terminal tab for `sid` running the user's login shell in `cwd`.
    pub fn open_term_tab(&mut self, sid: u64, cwd: &std::path::Path, title: Option<String>, by_agent: bool, rows: u16, cols: u16) -> moe_term::Result<u32> {
        let term = moe_term::Term::spawn(cwd, rows, cols)?;
        let id = self.panels.next_tab;
        self.panels.next_tab += 1;
        tracing::info!(sid, id, cwd = %cwd.display(), by_agent, rows, cols, "terminal tab opened");
        let title = title.unwrap_or_else(|| self.i18n.t("panel-terminal"));
        self.panels.terms.entry(sid).or_default().push(TermTab { id, title, cwd: cwd.to_path_buf(), term, by_agent, size: (rows, cols) });
        // The user's own shell stays on screen; an agent's first tab shows when there is none.
        if !by_agent || !self.panels.term_tab.contains_key(&sid) {
            self.panels.term_tab.insert(sid, id);
        }
        Ok(id)
    }

    /// The tab on screen for `sid`.
    pub fn active_term(&self, sid: u64) -> Option<&moe_term::Term> {
        let tabs = self.panels.terms.get(&sid)?;
        let active = self.panels.term_tab.get(&sid);
        tabs.iter().find(|t| Some(&t.id) == active).or(tabs.first()).map(|t| &t.term)
    }

    /// A session's tab by id; none or "0" is the one on screen (Claude's primary tab).
    fn term_tab_for(&self, sid: u64, tab: Option<&str>) -> Option<&TermTab> {
        let tabs = self.panels.terms.get(&sid)?;
        match tab.filter(|t| !t.is_empty() && *t != "0") {
            Some(t) => tabs.iter().find(|x| x.id.to_string() == t),
            None => {
                let active = self.panels.term_tab.get(&sid);
                tabs.iter().find(|t| Some(&t.id) == active).or(tabs.first())
            }
        }
    }

    /// Text `read_terminal` would see, to tell when new output arrived.
    pub fn term_probe(&self, sid: Option<u64>, tab: Option<&str>) -> Option<String> {
        self.term_tab_for(sid?, tab).map(|t| t.term.tail(50))
    }

    /// The agent's Terminal tools (Claude Desktop's run_in_terminal, read_terminal,
    /// open_terminal_tab, list_terminal_tabs, stop_terminal_tab).
    pub fn terminal_tool(&mut self, tool: &str, a: &serde_json::Value, from: Option<u64>, cx: &mut Context<Self>) -> Result<String, String> {
        use serde_json::json;
        let sid = from.ok_or("the Terminal tools work from inside a Moe session")?;
        let tab = a["tab_id"].as_str().map(str::to_string).or_else(|| a["tab_id"].as_u64().map(|n| n.to_string()));
        let result = match tool {
            "list_terminal_tabs" => {
                let tabs: Vec<serde_json::Value> = self.panels.terms.get(&sid).map(|v| {
                    v.iter().map(|t| json!({"tab_id": t.id.to_string(), "title": t.term.title().unwrap_or_else(|| t.title.clone()), "cwd": t.cwd, "running": !t.term.exited(), "opened_by_you": t.by_agent})).collect()
                }).unwrap_or_default();
                Ok(if tabs.is_empty() { "No Terminal tabs in this session.".into() } else { serde_json::to_string_pretty(&tabs).unwrap_or_default() })
            }
            "read_terminal" => {
                let lines = a["lines"].as_u64().unwrap_or(200).clamp(1, 1000) as usize;
                let t = self.term_tab_for(sid, tab.as_deref()).ok_or("No such Terminal tab (list_terminal_tabs shows them; the user has not opened one yet if there is none).")?;
                Ok(format!("[tab {} · {} · {}]\n{}", t.id, t.cwd.display(), if t.term.exited() { "shell ended" } else { "running" }, t.term.tail(lines)))
            }
            "run_in_terminal" | "open_terminal_tab" => {
                let command = a["command"].as_str().map(str::trim).filter(|c| !c.is_empty());
                if tool == "run_in_terminal" && command.is_none() {
                    return Err("command is required".into());
                }
                if command.is_some_and(|c| c.contains('\n')) {
                    return Err("command must be one line".into());
                }
                let existing = tab.as_deref().filter(|_| tool == "run_in_terminal").map(|t| {
                    self.term_tab_for(sid, Some(t)).filter(|x| !x.term.exited()).map(|x| x.id).ok_or_else(|| format!("No running tab \"{t}\"; omit tab_id to open a new one."))
                });
                let id = match existing {
                    Some(r) => r?,
                    None => {
                        let cwd = a["cwd"].as_str().map(std::path::PathBuf::from).filter(|p| p.is_absolute() && p.is_dir())
                            .or_else(|| self.sessions.iter().find(|s| s.id == sid).map(|s| s.cwd.clone()))
                            .unwrap_or_else(|| self.cwd.clone());
                        self.open_term_tab(sid, &cwd, a["title"].as_str().map(str::to_string), true, 30, 110).map_err(|e| e.to_string())?
                    }
                };
                let t = self.panels.terms.get(&sid).and_then(|v| v.iter().find(|t| t.id == id)).expect("tab just found or opened");
                if let Some(c) = command {
                    tracing::info!(sid, tab = id, command = c, "agent typed into a terminal tab");
                    t.term.write(format!("{c}\r").as_bytes());
                }
                let info = json!({"tab_id": id.to_string(), "cwd": t.cwd}).to_string();
                Ok(format!("{info}\nRead its output with read_terminal {{\"tab_id\": \"{id}\", \"wait_for_output_ms\": 2000}}; stop it with stop_terminal_tab {{\"tab_id\": \"{id}\"}} (the user can too, with Ctrl-C in that tab)."))
            }
            "stop_terminal_tab" => {
                let t = tab.ok_or("tab_id is required")?;
                let tabs = self.panels.terms.get_mut(&sid).ok_or("No Terminal tabs in this session.")?;
                let i = tabs.iter().position(|x| x.id.to_string() == t).ok_or_else(|| format!("No tab \"{t}\"."))?;
                if !tabs[i].by_agent {
                    return Err("That is the user's tab: you can only stop tabs you opened.".into());
                }
                if a["close"].as_bool() == Some(true) {
                    tabs.remove(i);
                    tracing::info!(sid, tab = %t, "agent closed a terminal tab");
                    Ok(format!("Closed tab {t}."))
                } else {
                    tabs[i].term.write(b"\x03");
                    Ok(format!("Sent Ctrl-C to tab {t}."))
                }
            }
            other => Err(format!("unknown tool {other}")),
        };
        cx.notify();
        result
    }

    fn term_key(&mut self, sid: u64, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        // The shell ended (exit, ^D): any key opens a new one.
        if self.active_term(sid).is_some_and(moe_term::Term::exited) {
            let active = self.panels.term_tab.remove(&sid);
            if let Some(tabs) = self.panels.terms.get_mut(&sid) {
                tabs.retain(|t| Some(t.id) != active || !t.term.exited());
                if let Some(first) = tabs.first() {
                    self.panels.term_tab.insert(sid, first.id);
                }
            }
            tracing::info!(sid, "dead terminal tab closed");
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let Some(term) = self.active_term(sid) else { return };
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
                    if this.current.and_then(|s| this.active_term(s)).is_some_and(moe_term::Term::changed) {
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
            // shortcut: the native WKWebView ignores GPUI clipping, so it sits 4px inside the card
            // to keep its square corners off the 12px rounded ones; round its layer if this shows.
            .child(div().flex_1().min_h_0().px(px(4.)).pb(px(4.)).child(gpui::canvas(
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
            .filter(|s| s.parent == Some(sid) && !s.archived && s.role != "side")
            .map(|s| (s.id, s.display_title().to_string(), s.status(), s.running || s.connecting))
            .collect();
        let tasks: Vec<BgTask> = self.sessions.iter().find(|s| s.id == sid).map(|s| s.t.tasks.clone()).unwrap_or_default();
        let mut list = v_flex().gap(z(2.)).p(z(8.));
        if kids.is_empty() && tasks.is_empty() {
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
        // Claude Code's own background tasks, laid out like Claude Desktop's panel:
        // "Running" and a foldable "Finished", each task followed by its children.
        let now = moe_core::now_ms();
        let tree = task_tree(&tasks);
        let mut sections = v_flex().min_w(z(220.)).px(z(12.)).py(z(12.)).gap(z(32.));
        for running in [true, false] {
            let mut rows: Vec<(usize, &BgTask)> = vec![];
            let mut in_section = false;
            for &(depth, i) in &tree {
                if depth == 0 {
                    in_section = (tasks[i].status == TaskStatus::Running) == running;
                }
                if in_section {
                    rows.push((depth, &tasks[i]));
                }
            }
            if rows.is_empty() {
                continue;
            }
            let closed = !running && self.panels.tasks_done_closed;
            let mut head = h_flex().id(if running { "bg-running" } else { "bg-finished" }).h(z(24.)).px(z(6.)).gap(z(4.)).text_size(z(12.)).font_weight(FontWeight::MEDIUM).text_color(p.subtle).child(self.i18n.t(if running { "tasks-running" } else { "tasks-finished" }));
            if !running {
                head = head.cursor_pointer().child(crate::view::icon(if closed { bx!("chevron-right") } else { bx!("chevron-down") }, 12., p.subtle)).on_click(cx.listener(|this, _, _, cx| {
                    this.panels.tasks_done_closed = !this.panels.tasks_done_closed;
                    cx.notify();
                }));
            }
            let mut sec = v_flex().child(head);
            for (depth, t) in rows.into_iter().filter(|_| !closed) {
                sec = sec.child(self.task_row(depth, t, now, &p, cx));
            }
            sections = sections.child(sec);
        }
        if tasks.iter().any(|t| t.status == TaskStatus::Running) && !self.panels.tasks_tick {
            // The live times: one redraw a second while the pane shows a running task.
            self.panels.tasks_tick = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update(cx, |this, cx| {
                    this.panels.tasks_tick = false;
                    cx.notify();
                });
            })
            .detach();
        }
        div().id("tasks").size_full().overflow_y_scroll().child(list).when(!tasks.is_empty(), |d| d.child(sections)).into_any_element()
    }

    /// One background task: 36 px row indented 20 px a level, title, then status and time on
    /// the right in footnote; a click unfolds its summary (Claude Desktop's `JV` and row-output).
    fn task_row(&self, depth: usize, t: &BgTask, now: u64, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let (i, p) = (&self.i18n, *p);
        let open = self.panels.tasks_open.contains(&t.id);
        let top = depth == 0;
        let status = match t.status {
            TaskStatus::Failed => Some((i.t("tasks-failed"), p.red)),
            TaskStatus::Stopped => Some((i.t("tasks-stopped"), p.subtle)),
            _ => None,
        };
        let pad = z(6. + 20. * depth as f32);
        let tid = t.id.clone();
        let row = h_flex()
            .id(SharedString::from(format!("bg-{}", t.id)))
            .h(z(36.))
            .w_full()
            .min_w_0()
            .gap(z(4.))
            .pl(pad)
            .pr(z(6.))
            .rounded(z(6.))
            .cursor_pointer()
            .hover(move |st| st.bg(p.hover))
            .text_size(z(if top { 14. } else { 12. }))
            .text_color(if top { p.text } else { p.subtle })
            .child(crate::view::icon(if open { bx!("chevron-down") } else { bx!("chevron-right") }, 12., p.subtle))
            .child(div().flex_1().min_w_0().truncate().child(moe_core::one_line(&t.title)))
            .child(
                h_flex()
                    .flex_none()
                    .gap(z(6.))
                    .text_size(z(12.))
                    .text_color(p.subtle)
                    .when_some(status, |d, (s, c)| d.child(div().text_color(c).child(s)))
                    .child(crate::view::secs_text(t.elapsed_ms(now) / 1000)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.panels.tasks_open.remove(&tid) {
                    this.panels.tasks_open.insert(tid.clone());
                }
                cx.notify();
            }));
        let body = open.then(|| {
            let text = if t.summary.is_empty() {
                i.t(if t.status == TaskStatus::Running { "tasks-no-output-yet" } else { "tasks-no-output" })
            } else {
                t.summary.clone()
            };
            div().pl(pad + z(16.)).pr(z(6.)).pb(z(8.)).text_size(z(12.)).text_color(p.subtle).child(text)
        });
        v_flex().child(row).children(body).into_any_element()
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
                    // Claude's /btw: a quiet fork on a small model, no orchestrator, never
                    // auto-approved, and nothing it says goes back to the main conversation.
                    s.role = "side".into();
                    s.title = format!("↳ {title}");
                    s.level = moe_core::Level::Off;
                    if agent == moe_acp::AgentKind::Claude {
                        s.model = Some("haiku".into());
                    }
                    if matches!(s.perm_mode.as_str(), "auto" | "bypassPermissions") {
                        s.perm_mode = "default".into();
                    }
                    s.preamble = Some(format!(
                        "## The user forked this session from another session\n\nThe user forked this session at this point to ask something on the side; continue from here on whatever they ask. Nothing you say here is reported automatically to the original session this conversation was forked from. Do not change files or run anything with side effects unless the user here asks for it explicitly.\n\n--- the conversation so far ---\n{context}"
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

/// Tasks depth-first under their parents, as (depth, index); a task whose parent isn't listed
/// (or is itself) is a root.
fn task_tree(tasks: &[BgTask]) -> Vec<(usize, usize)> {
    fn walk(tasks: &[BgTask], parent: Option<&str>, depth: usize, out: &mut Vec<(usize, usize)>) {
        for (i, t) in tasks.iter().enumerate() {
            let here = match parent {
                Some(p) => t.parent.as_deref() == Some(p) && t.id != p,
                None => t.parent.as_ref().is_none_or(|p| *p == t.id || !tasks.iter().any(|x| &x.id == p)),
            };
            if here {
                out.push((depth, i));
                walk(tasks, Some(&t.id), depth + 1, out);
            }
        }
    }
    let mut out = vec![];
    walk(tasks, None, 0, &mut out);
    out
}

/// Claude's --cds-ease-out, cubic-bezier(.165, .84, .44, 1), is the quartic ease-out.
fn ease_out_quart(t: f32) -> f32 {
    1. - (1. - t).powi(4)
}

fn relative_85() -> gpui::DefiniteLength {
    gpui::relative(0.85)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bg(id: &str, parent: Option<&str>) -> BgTask {
        BgTask { id: id.into(), kind: String::new(), title: id.into(), status: TaskStatus::Running, started_at: 0, ended_at: None, duration_ms: None, summary: String::new(), output_file: None, parent: parent.map(str::to_string) }
    }

    #[test]
    fn tasks_follow_their_parents() {
        let tasks = [bg("w", None), bg("x", None), bg("s1", Some("w")), bg("s2", Some("s1")), bg("orphan", Some("gone")), bg("loop", Some("loop"))];
        assert_eq!(task_tree(&tasks), [(0, 0), (1, 2), (2, 3), (0, 1), (0, 4), (0, 5)]);
    }
}

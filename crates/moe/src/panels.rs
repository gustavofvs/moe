//! The right-hand panel, like Claude Desktop's: Visão geral (the inspector), Terminal
//! (a real PTY in the session's folder), Navegador (a WKWebView over the panel, to preview
//! what the session builds) and Conversa paralela (a side chat that sees the main
//! conversation but does not change it).

use std::collections::HashMap;
use std::time::Duration;

use gpui::{AnyElement, Context, FocusHandle, FontWeight, Hsla, IntoElement, KeyDownEvent, SharedString, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use gpui_component::text::TextView;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use moe_core::Item;

use crate::app::Moe;
use crate::bx;
use crate::theme::{Pal, z};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightPanel {
    Overview,
    Terminal,
    Browser,
    Side,
}

/// Width of the work panels (the overview keeps its own).
pub const PANEL_W: f32 = 500.;
const HEADER_H: f32 = 40.;
const ADDRESS_H: f32 = 40.;

/// State the panels keep across renders.
pub struct Panels {
    pub terms: HashMap<u64, moe_term::Term>,
    pub term_focus: FocusHandle,
    pub term_size: (u16, u16),
    pub ticking: bool,
    pub web: Option<moe_web::Web>,
    pub web_url: gpui::Entity<InputState>,
    /// Main session → its side conversation.
    pub side: HashMap<u64, u64>,
    pub side_input: gpui::Entity<TextareaState>,
}

impl Panels {
    pub fn new(window: &mut Window, cx: &mut Context<Moe>, placeholder: String) -> Self {
        Panels {
            terms: HashMap::new(),
            term_focus: cx.focus_handle(),
            term_size: (0, 0),
            ticking: false,
            web: None,
            web_url: cx.new(|cx| InputState::new(window, cx).placeholder("localhost:3000")),
            side: HashMap::new(),
            side_input: cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 6).submit_on_enter(true).placeholder(placeholder)),
        }
    }
}

fn rgb(c: moe_term::Rgb) -> Hsla {
    gpui::Rgba { r: f32::from(c.r) / 255., g: f32::from(c.g) / 255., b: f32::from(c.b) / 255., a: 1. }.into()
}

impl Moe {
    /// Opens a panel (or closes it when it is already the open one).
    pub fn show_panel(&mut self, panel: RightPanel, window: &mut Window, cx: &mut Context<Self>) {
        if self.inspector_open && self.right_panel == panel {
            self.inspector_open = false;
        } else {
            self.right_panel = panel;
            self.inspector_open = true;
            self.artifact_open = None;
        }
        tracing::info!(?panel, open = self.inspector_open, "right panel");
        if self.inspector_open && panel == RightPanel::Terminal {
            window.focus(&self.panels.term_focus, cx);
        }
        if self.inspector_open && panel == RightPanel::Side {
            self.panels.side_input.update(cx, |s, cx| s.focus(window, cx));
        }
        self.save_settings();
        cx.notify();
    }

    /// The panel's header: what is open, a switcher, close.
    pub(crate) fn panel_header(&self, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *p;
        let i = &self.i18n;
        let tab = |id: &'static str, ic: &'static str, panel: RightPanel, tip: String, cx: &mut Context<Self>| {
            let on = self.right_panel == panel;
            div()
                .id(id)
                .size(z(28.))
                .rounded(z(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(on, |d| d.bg(p.sel))
                .hover(move |st| st.bg(p.hover))
                .child(crate::view::icon(ic, 16., if on { p.text } else { p.muted }))
                .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| this.show_panel(panel, window, cx)))
        };
        h_flex()
            .h(z(HEADER_H))
            .px(z(10.))
            .gap(z(2.))
            .border_b_1()
            .border_color(p.line)
            .child(tab("pt-overview", bx!("columns"), RightPanel::Overview, format!("{} (⌥⌘I)", i.t("overview")), cx))
            .child(tab("pt-term", bx!("terminal"), RightPanel::Terminal, format!("{} (⌘J)", i.t("panel-terminal")), cx))
            .child(tab("pt-web", bx!("globe"), RightPanel::Browser, format!("{} (⇧⌘B)", i.t("panel-browser")), cx))
            .child(tab("pt-side", bx!("chat"), RightPanel::Side, format!("{} (⌘;)", i.t("panel-side")), cx))
    }

    /// The open work panel (terminal, browser or side chat), or None for the overview.
    pub fn work_panel(&mut self, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let browsing = self.inspector_open && self.right_panel == RightPanel::Browser && self.current.is_some() && self.board.is_none();
        if !browsing && let Some(w) = &self.panels.web {
            w.set_visible(false);
        }
        if !self.inspector_open || self.right_panel == RightPanel::Overview {
            return None;
        }
        let sid = self.current?;
        let body = match self.right_panel {
            RightPanel::Terminal => self.terminal_panel(sid, p, window, cx),
            RightPanel::Browser => self.browser_panel(p, window, cx),
            RightPanel::Side => self.side_panel(sid, p, cx),
            RightPanel::Overview => return None,
        };
        Some(
            v_flex()
                .w(z(PANEL_W))
                .h_full()
                .flex_none()
                .bg(p.content)
                .border_l_1()
                .border_color(p.line)
                .child(self.panel_header(p, cx))
                .child(div().flex_1().min_h_0().child(body))
                .into_any_element(),
        )
    }

    // ---- Terminal -----------------------------------------------------------------------

    fn terminal_panel(&mut self, sid: u64, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let mono = cx.theme().mono_font_family.clone();
        // Grid size from the space the panel has (cell ≈ 0.6em wide, 1.35em tall).
        let font = z(12.5);
        let (cw, lh) = (f32::from(font) * 0.6, f32::from(font) * 1.35);
        let view = window.viewport_size();
        let cols = ((f32::from(z(PANEL_W)) - f32::from(z(24.))) / cw).max(20.) as u16;
        let rows = ((f32::from(view.height) - f32::from(z(44. + HEADER_H + 16.))) / lh).max(5.) as u16;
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
        div()
            .id("terminal")
            .size_full()
            .p(z(12.))
            .bg(gpui::rgb(0x111111))
            .track_focus(&self.panels.term_focus)
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, window, cx| window.focus(&this.panels.term_focus, cx)))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| this.term_key(sid, ev, cx)))
            .child(lines)
            .into_any_element()
    }

    fn term_key(&mut self, sid: u64, ev: &KeyDownEvent, cx: &mut Context<Self>) {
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
                    let open = this.inspector_open && this.right_panel == RightPanel::Terminal;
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

    // ---- Browser ------------------------------------------------------------------------

    fn browser_panel(&mut self, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let view = window.viewport_size();
        // The native view sits over the panel's body, under the header and address bar.
        let top = f32::from(z(44. + HEADER_H + ADDRESS_H));
        let bounds = moe_web::Rect { x: f64::from(f32::from(view.width) - f32::from(z(PANEL_W)) + 1.), y: f64::from(top), w: f64::from(f32::from(z(PANEL_W)) - 1.), h: f64::from((f32::from(view.height) - top).max(0.)) };
        match &self.panels.web {
            Some(w) => {
                w.set_bounds(bounds);
                w.set_visible(true);
            }
            None => {
                let url = self.panels.web_url.read(cx).value().to_string();
                let url = if url.trim().is_empty() { "about:blank".to_string() } else { url };
                match moe_web::Web::new(&*window, bounds, &url) {
                    Ok(w) => {
                        tracing::info!(%url, "browser panel opened");
                        self.panels.web = Some(w);
                    }
                    Err(e) => return div().p(z(16.)).text_color(p.red).child(format!("{e}")).into_any_element(),
                }
            }
        }
        if let Some(u) = self.panels.web.as_ref().and_then(moe_web::Web::url)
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
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .h(z(ADDRESS_H))
                    .px(z(8.))
                    .gap(z(4.))
                    .border_b_1()
                    .border_color(p.line)
                    .child(nav("web-back", bx!("chevron-left"), cx, moe_web::Web::back))
                    .child(nav("web-fwd", bx!("chevron-right"), cx, moe_web::Web::forward))
                    .child(nav("web-reload", bx!("revision"), cx, moe_web::Web::reload))
                    .child(div().flex_1().child(Input::new(&self.panels.web_url).small())),
            )
            .child(div().flex_1())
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

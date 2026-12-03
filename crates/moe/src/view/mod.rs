//! Rendering: projects → branches → sessions on
//! the left, an Overview inspector on the right, thinking shown while it streams.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, ElementId, FontWeight, Hsla, IntoElement, Render, Window, div,
    ease_out_quint, prelude::*, svg};

use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::DropdownMenu as _;
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};

use crate::app::{Moe, NewSession, Stop, ToggleSidebar, ToggleInspector, ToggleLang, OpenFolder, AttachImage, CopyLast, OpenSettings, GoBack, ShowTerminal, ShowBrowser, ShowSide, ShowChanges, ToggleSideArea, OpenBoard, Minimize, Zoom, GoForward, FocusComposer, ClearSelection, FindInChat, FindNext, FindPrev, CloseFind};
use crate::theme::{Pal, z};

mod artifacts;
mod ask;
mod bands;
mod card_badge;
pub(crate) use card_badge::sent_back;
mod chat;
pub(crate) use chat::transcript_rows;
mod chrome;
mod composer;
mod inspector;
mod iobox;
mod items;
mod markdown;
mod popovers;
mod sidebar;
mod tools;

use popovers::ContextPopover;
use artifacts::ImgPreview;
use popovers::LimitRow;
use artifacts::artifact_icon;
use chrome::cds_icon_btn;
use artifacts::chart_view;
use popovers::context_ring;
use popovers::context_ring_img;
use artifacts::diff_view;
use markdown::leading_card_id;
use items::legacy_error_text;
use artifacts::mermaid_view;
use popovers::render_limit_rows;
use popovers::session_context_usage;
use tools::steps_summary;
use artifacts::svg_for_theme;
use artifacts::svg_view;
use tools::tool_label;

// Workspace dimensions shared by the rail, toolbar, and transcript.
const COLUMN: f32 = 744.;

const GUTTER: f32 = 32.;

const SIDEBAR_W: f32 = 248.;

const INSPECTOR_W: f32 = 292.;

const BAR_H: f32 = 40.;

const ROW_H: f32 = 30.;

// Claude Desktop (CDS) icon scale calibrated for Moe's ZOOM (1.2):
// md = 20px (z(17.) ≈ 20.4px), sm = 16px (z(14.) ≈ 16.8px), xs = 12-13px (z(11.5) ≈ 13.8px).
pub(crate) const IC_XS: f32 = 11.5;

pub(crate) const IC_SM: f32 = 14.;

pub(crate) const IC_MD: f32 = 17.;

/// Keys in `Moe::open` for the inspector's expandable sections (never a transcript index).
const CTX_KEY: usize = usize::MAX - 1;

const MCP_KEY: usize = usize::MAX - 2;

const MCP_MORE_KEY: usize = usize::MAX - 3;

pub(super) fn eid(name: &'static str, n: u64) -> ElementId {
    ElementId::NamedInteger(name.into(), n)
}

/// Stable per-row key across sessions.
pub(super) fn key(sid: u64, idx: usize) -> u64 {
    sid * 1_000_000 + idx as u64
}

pub(super) fn hash(s: &str) -> u64 {
    s.bytes().fold(1469598103934665603u64, |h, b| (h ^ u64::from(b)).wrapping_mul(1099511628211))
}

pub(crate) fn icon(path: &'static str, size: f32, color: Hsla) -> gpui::Svg {
    svg().path(path).size(z(size)).flex_none().text_color(color)
}

/// Fixed 18×18 centered slot so leading sidebar icons and labels share one vertical grid.
pub(super) fn icon_slot(el: impl IntoElement) -> gpui::Div {
    div().size(z(18.)).flex_none().flex().items_center().justify_center().child(el)
}

/// Claude's step-in: 220 ms ease-out, 4 px rise.
pub(super) fn enter(el: impl IntoElement, id: ElementId) -> impl IntoElement {
    div().relative().w_full().child(el).with_animation(id, Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()), |el, v| el.opacity(v).top(z(4. * (1. - v))))
}

pub(crate) fn secs_text(s: u64) -> String {
    if s >= 3600 { format!("{}h{:02}m", s / 3600, s / 60 % 60) } else if s >= 60 { format!("{}m{:02}s", s / 60, s % 60) } else { format!("{s}s") }
}

pub(super) fn tokens_text(n: u64) -> String {
    if n >= 1_000_000 { format!("{:.1}M", n as f64 / 1e6) } else if n >= 1000 { format!("{:.1}k", n as f64 / 1e3) } else { n.to_string() }
}

pub(crate) fn color_of(p: &Pal, c: moe_plugins::wit_ui::Color) -> Hsla {
    use moe_plugins::wit_ui::Color;
    match c {
        Color::Accent => p.acc,
        Color::Red => p.red,
        Color::Amber => p.amber,
        Color::Green => p.green,
        Color::Muted => p.subtle,
    }
}

/// Expanded content at its full height, fading and sliding in as it opens. A measured
/// height reveal clipped text that grew after it was measured (streamed, selectable).
pub(super) fn reveal(id: ElementId, open: bool, content: impl IntoElement) -> AnyElement {
    if !open {
        return div().into_any_element();
    }
    div()
        .w_full()
        .child(content)
        .with_animation(id, Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()), |el, v| el.opacity(v).mt(z(-6. * (1. - v))))
        .into_any_element()
}

/// What a dragged session row carries, and its drag preview.
#[derive(Clone)]
pub struct DragSession {
    id: u64,
    title: String,
}

impl Render for DragSession {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        div().px(z(10.)).py(z(5.)).rounded(z(8.)).bg(p.card).border_1().border_color(p.border).shadow_md().text_size(z(14.)).text_color(p.text).child(self.title.clone())
    }
}

/// Claude Code's working glyph: ·✢✳✶✻✽ and back, 120 ms a frame.
pub(super) fn glyph_n(id: &'static str, n: u64, color: Hsla) -> impl IntoElement {
    thinking_glyph(eid(id, n), color)
}

pub(crate) fn glyph(id: &'static str, color: Hsla) -> impl IntoElement {
    thinking_glyph(ElementId::Name(id.into()), color)
}

pub(super) fn thinking_glyph(id: ElementId, color: Hsla) -> impl IntoElement {
    const FRAMES: [&str; 10] = ["·", "✢", "✳", "✶", "✻", "✽", "✻", "✶", "✳", "✢"];
    div().w(z(14.)).flex().justify_center().text_color(color).font_weight(FontWeight::BOLD).with_animation(id, Animation::new(Duration::from_millis(1200)).repeat(), |el, v| {
        let f = ((v * FRAMES.len() as f32) as usize).min(FRAMES.len() - 1);
        el.child(FRAMES[f])
    })
}

impl Render for Moe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        self.sync_placeholder(window, cx);
        // A new question card takes the keyboard, unless the user is mid-message (Claude yields to a draft too).
        if self.ask_autofocus.is_some() && self.ask_autofocus == self.current {
            self.ask_autofocus = None;
            if self.composer.read(cx).value().trim().is_empty() {
                window.focus(&self.ask_focus, cx);
            }
        }
        for im in self.attachments.clone() {
            self.texture(&im);
        }
        let board = self.board.clone();
        let viewport = window.viewport_size().width;
        let mut chat_width = viewport;
        if self.sidebar_open {
            chat_width -= z(SIDEBAR_W);
        }
        if let (Some(sid), None) = (self.current, &board) {
            if self.inspector_open {
                chat_width -= Self::inspector_width(viewport);
            }
            let layout = self.layout_mut(sid);
            if layout.side_open()
                && let Some(flex) = layout.side_flex()
            {
                chat_width = (chat_width - gpui::px(crate::panels::SPLITTER_HIT)) / (1. + flex);
            }
        }
        let gutter = z(if chat_width <= z(560.) { 16. } else { GUTTER });
        let chat = match &board {
            Some(project) => self.board_view(project, &p, cx),
            None => self.chat(&p, gutter, cx),
        };
        // The chat column is the session's main tile; panes open beside it (crate::tiles).
        let chat_col = v_flex().size_full().min_w_0().overflow_hidden().bg(p.content).child(chat).when(board.is_none(), |d| d.child(self.bands(&p, gutter, cx)).child(self.agent_band(&p, gutter, cx)).child(self.composer(&p, gutter, cx))).into_any_element();
        let main_area = if let (Some(sid), None) = (self.current, &board) { div().flex_1().min_w_0().h_full().pt(z(BAR_H)).child(self.tiles_view(sid, chat_col, &p, window, cx)).into_any_element() } else {
            self.hide_browser();
            div().flex_1().min_w_0().h_full().pt(z(BAR_H)).child(chat_col).into_any_element()
        };
        let booting = self.booting;
        v_flex()
            .relative()
            .size_full()
            .overflow_hidden()
            // One material behind the rail and title bar avoids stacking translucent fills.
            .bg(if self.sidebar_open { p.rail() } else { p.chrome })
            .key_context("Moe")
            .track_focus(&self.focus)
            .text_color(p.text)
            .on_action(cx.listener(|this, _: &NewSession, window, cx| this.new_session(window, cx)))
            .on_action(cx.listener(|this, _: &Stop, window, cx| this.stop(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &ToggleInspector, _, cx| this.toggle_inspector(cx)))
            .on_action(cx.listener(|this, _: &ToggleLang, window, cx| this.toggle_lang(window, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, _, cx| this.pick_folder(cx)))
            .on_action(cx.listener(|this, _: &AttachImage, _, cx| this.pick_images(cx)))
            .on_action(cx.listener(|this, _: &CopyLast, _, cx| this.copy_last(cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx)))
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.go(true, cx)))
            .on_action(cx.listener(|this, _: &ShowTerminal, window, cx| this.toggle_pane(crate::tiles::Pane::Terminal, window, cx)))
            .on_action(cx.listener(|this, _: &ShowBrowser, window, cx| this.toggle_pane(crate::tiles::Pane::Browser, window, cx)))
            .on_action(cx.listener(|this, _: &ShowSide, window, cx| this.toggle_pane(crate::tiles::Pane::Side, window, cx)))
            .on_action(cx.listener(|this, _: &ShowChanges, window, cx| this.toggle_pane(crate::tiles::Pane::Changes, window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSideArea, window, cx| this.toggle_side_area(window, cx)))
            .on_action(cx.listener(|this, _: &OpenBoard, _, cx| {
                let project = this.cur().map_or_else(|| this.cwd.clone(), |s| s.card_id.and_then(|c| crate::store::with("card", |db| db.card(c))).map_or_else(|| s.cwd.clone(), |c| PathBuf::from(c.project)));
                this.open_board(project, cx);
            }))
            .on_action(cx.listener(|_, _: &Minimize, window, _| window.minimize_window()))
            .on_action(cx.listener(|_, _: &Zoom, window, _| window.zoom_window()))
            .on_action(cx.listener(|this, _: &GoForward, _, cx| this.go(false, cx)))
            .on_action(cx.listener(|this, _: &FocusComposer, window, cx| this.composer.update(cx, |s, cx| s.focus(window, cx))))
            .on_action(cx.listener(|this, _: &ClearSelection, _, cx| this.clear_session_selection(cx)))
            .on_action(cx.listener(|this, _: &FindInChat, window, cx| this.open_chat_find(window, cx)))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.step_chat_find(true, cx)))
            .on_action(cx.listener(|this, _: &FindPrev, _, cx| this.step_chat_find(false, cx)))
            .on_action(cx.listener(|this, _: &CloseFind, window, cx| this.close_chat_find(window, cx)))
            // The workspace bar stays above the scrollable columns.
            .child(
                h_flex()
                    .w_full()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.sidebar(&p, cx))
                    .child(main_area)
                    .when(self.current.is_some() && board.is_none(), |d| {
                        d.child(div().h_full().pt(z(BAR_H)).child(div().h_full().bg(p.content).child(self.inspector(&p, viewport, cx))))
                    }),
            )
            .child(div().absolute().top_0().left_0().right_0().child(self.title_bar(&p, cx)))
            .child(self.toast_stack(&p, cx))
            .when(booting, |d| d.child(self.splash(&p)))
    }
}

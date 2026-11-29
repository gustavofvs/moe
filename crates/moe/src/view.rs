//! Rendering, after Claude Desktop's Code tab (docs/claude-desktop-rendering-re.md) with
//! Antigravity's best ideas (docs/antigravity-ui-re.md): projects → branches → sessions on
//! the left, an Overview inspector on the right, thinking shown while it streams.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, ElementId, ExternalPaths, FontWeight, Hsla, IntoElement, ObjectFit, Render, SharedString, Window, div,
    ease_out_quint, img, prelude::*, pulsating_between, relative, svg,
};
use gpui_component::button::{Button, ButtonVariants as _};
use moe_acp::AgentKind;
use gpui_component::input::{self, Textarea};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::shimmer::ShimmerText;
use gpui_component::text::TextView;
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, TitleBar, h_flex, v_flex};
use moe_core::{Artifact, ChartKind, ChartSpec, Decision, Diff, Img, Item, Next, Permission, Segment, Step, StepStatus, Tool, ToolStatus, one_line};

use crate::app::*;
use crate::bx;
use crate::session::{Session, ago};
use crate::spinner::ispinner;
use crate::theme::{Pal, z};

// Claude's CSS values (scaled by z()): chat column, gutter, --df-sidebar-width 288px,
// right panel 320px, --df-chrome-bar-height 44px, --df-row-h 2rem.
const COLUMN: f32 = 768.;
const GUTTER: f32 = 32.;
const SIDEBAR_W: f32 = 288.;
const INSPECTOR_W: f32 = 320.;
const ARTIFACT_W: f32 = 480.;
const BAR_H: f32 = 44.;
const ROW_H: f32 = 32.;
/// Keys in `Moe::open` for the inspector's expandable sections (never a transcript index).
const CTX_KEY: usize = usize::MAX - 1;
const MCP_KEY: usize = usize::MAX - 2;
const MCP_MORE_KEY: usize = usize::MAX - 3;

fn solid(v: &serde_json::Value) -> bool {
    v.as_str().is_none_or(|s| !s.trim().is_empty())
}

/// A plugin note's shape (see `Moe::ui_note`): whether it is a column, its copy, and its buttons.
/// None unless it is texts then buttons in a row, or a column ending in a row of buttons.
fn note_split(node: &serde_json::Value) -> Option<(bool, Vec<&serde_json::Value>, Vec<&serde_json::Value>)> {
    let is_btn = |v: &serde_json::Value| v["type"] == "Button";
    let kids: Vec<&serde_json::Value> = node["children"].as_array()?.iter().filter(|v| solid(v)).collect();
    let column = node["props"]["flexDirection"] == "column";
    let (copy, btns) = if column {
        let (last, rest) = kids.split_last()?;
        let btns = if is_btn(last) {
            vec![*last]
        } else if last["type"] == "Box" && last["props"]["flexDirection"] != "column" {
            last["children"].as_array()?.iter().filter(|v| solid(v)).collect()
        } else {
            return None;
        };
        (rest.to_vec(), btns)
    } else {
        let i = kids.iter().position(|v| is_btn(v))?;
        (kids[..i].to_vec(), kids[i..].to_vec())
    };
    (!copy.is_empty() && !btns.is_empty() && btns.iter().all(|v| is_btn(v))).then_some((column, copy, btns))
}

/// Desktop's Xg: the note's first Box holds one Text whose first child is the title
/// ("Heads up ·" → "Heads up"); returns it and that Text without it, set to wrap.
fn note_title(first: &serde_json::Value) -> Option<(String, serde_json::Value)> {
    let texts: Vec<&serde_json::Value> = first["children"].as_array()?.iter().filter(|v| solid(v)).collect();
    let [t] = texts[..] else { return None };
    let parts = t["children"].as_array().filter(|c| t["type"] == "Text" && c.len() > 1 && !c[0].is_string())?;
    let title = ui_text(&parts[0]).trim_matches(|c: char| !c.is_alphanumeric()).to_string();
    let mut rest = t.clone();
    rest["children"] = serde_json::Value::Array(parts[1..].to_vec());
    rest["props"]["wrap"] = serde_json::Value::Null;
    (!title.is_empty()).then_some((title, rest))
}

/// Ink's named colours on Moe's palette.
fn ui_tone(c: &serde_json::Value, p: &Pal) -> Option<gpui::Hsla> {
    match c.as_str() {
        Some("suggestion") => Some(p.acc),
        Some("inactive") => Some(p.subtle),
        Some("warning") => Some(p.amber),
        Some("success") => Some(p.green),
        Some("error") => Some(p.red),
        _ => None,
    }
}

/// Note copy as one paragraph that wraps at the band's width, like Desktop's inline copyLine:
/// GPUI flex items don't shrink below their text, so one div per Text overflowed the band.
fn ui_paragraph(nodes: &[&serde_json::Value], p: &Pal) -> AnyElement {
    fn walk(v: &serde_json::Value, style: gpui::HighlightStyle, p: &Pal, s: &mut String, runs: &mut Vec<(std::ops::Range<usize>, gpui::HighlightStyle)>) {
        if let Some(t) = v.as_str() {
            let start = s.len();
            s.push_str(t);
            if style != gpui::HighlightStyle::default() {
                runs.push((start..s.len(), style));
            }
            return;
        }
        let props = &v["props"];
        let mut style = style;
        if let Some(c) = ui_tone(&props["color"], p).or((props["dimColor"] == true).then_some(p.subtle)) {
            style.color = Some(c);
        }
        if props["bold"] == true {
            style.font_weight = Some(FontWeight::SEMIBOLD);
        }
        for c in v["children"].as_array().into_iter().flatten() {
            walk(c, style, p, s, runs);
        }
    }
    let (mut s, mut runs) = (String::new(), vec![]);
    for v in nodes {
        // Siblings of a row Box sit apart, as Ink's gap does.
        if !s.is_empty() && !s.ends_with(char::is_whitespace) {
            s.push(' ');
        }
        walk(v, gpui::HighlightStyle::default(), p, &mut s, &mut runs);
    }
    div().w_full().min_w_0().child(gpui::StyledText::new(s).with_highlights(runs)).into_any_element()
}

/// The text of a plugin UI node: its label, or its strings in order.
fn ui_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        _ => v["props"]["label"].as_str().map_or_else(|| v["children"].as_array().into_iter().flatten().map(ui_text).collect(), str::to_string),
    }
}

fn eid(name: &'static str, n: u64) -> ElementId {
    ElementId::NamedInteger(name.into(), n)
}

/// Stable per-row key across sessions.
fn key(sid: u64, idx: usize) -> u64 {
    sid * 1_000_000 + idx as u64
}

fn hash(s: &str) -> u64 {
    s.bytes().fold(1469598103934665603u64, |h, b| (h ^ u64::from(b)).wrapping_mul(1099511628211))
}

pub(crate) fn icon(path: &'static str, size: f32, color: Hsla) -> gpui::Svg {
    svg().path(path).size(z(size)).flex_none().text_color(color)
}

/// Claude's step-in: 220 ms ease-out, 4 px rise.
fn enter(el: impl IntoElement, id: ElementId) -> impl IntoElement {
    div().relative().w_full().child(el).with_animation(id, Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()), |el, v| el.opacity(v).top(z(4. * (1. - v))))
}

pub(crate) fn secs_text(s: u64) -> String {
    if s >= 3600 { format!("{}h{:02}m", s / 3600, s / 60 % 60) } else if s >= 60 { format!("{}m{:02}s", s / 60, s % 60) } else { format!("{s}s") }
}

fn tokens_text(n: u64) -> String {
    if n >= 1_000_000 { format!("{:.1}M", n as f64 / 1e6) } else if n >= 1000 { format!("{:.1}k", n as f64 / 1e3) } else { n.to_string() }
}

fn color_of(p: &Pal, c: moe_plugins::wit_ui::Color) -> Hsla {
    use moe_plugins::wit_ui::Color;
    match c {
        Color::Accent => p.acc,
        Color::Red => p.red,
        Color::Amber => p.amber,
        Color::Green => p.green,
        Color::Muted => p.subtle,
    }
}

/// A project's icon: a logo found in the repo, else its initial on a tinted square.
/// The project's discovered icon (Orca-style, resolved in the background), else a
/// colored initial.
fn project_icon(dir: &std::path::Path, found: Option<&PathBuf>, p: &Pal) -> AnyElement {
    if let Some(f) = found {
        return img(f.clone()).size(z(18.)).rounded(z(5.)).flex_none().into_any_element();
    }
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let hues = [0.02, 0.08, 0.13, 0.33, 0.52, 0.6, 0.75, 0.9];
    let hue = hues[(hash(&name) % hues.len() as u64) as usize];
    let bg = gpui::hsla(hue, 0.55, if p.dark { 0.45 } else { 0.55 }, 1.);
    div()
        .size(z(18.))
        .flex_none()
        .rounded(z(5.))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(z(11.))
        .font_weight(FontWeight::BOLD)
        .text_color(gpui::white())
        .child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default())
        .into_any_element()
}

impl Moe {
    // ---- top ---------------------------------------------------------------

    /// Claude's chrome bar (.dframe-chrome-bar): 44px, solid surface, 1px line under it,
    /// spanning the window. Left of the title: traffic-light spacer (74px), the sidebar
    /// toggle and back/forward; the title follows them (15px, regular) with its menu.
    /// Right: the outline toggle and the right-panel toggle (selected = alpha-2 fill).
    fn title_bar(&self, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let i = &self.i18n;
        let p = *p;
        let open = self.sidebar_open;
        let iopen = (self.inspector_open || self.artifact_open.is_some()) && self.current.is_some();
        let title = match self.cur() {
            Some(s) => s.display_title().to_string(),
            None => self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        };
        let entity = cx.entity();
        let awake = self.keep_awake.is_some();
        let view_mode = self.view_mode;
        let editors: Vec<&'static str> = ["Zed", "Visual Studio Code", "Cursor", "Xcode"].into_iter().filter(|a| std::path::Path::new(&format!("/Applications/{a}.app")).exists()).collect();
        let tr: Vec<String> = [
            "m-open-in", "m-rename", "m-fork", "m-share", "m-view", "m-keep-awake", "m-keep-awake-hint", "m-archive", "m-delete", "view-normal", "view-thinking", "view-verbose", "finder", "terminal",
        ]
        .iter()
        .map(|k| i.t(k))
        .collect();
        let has_session = self.current.is_some();
        // A 28px ghost square like Claude's toolbar buttons; "on" uses the selected fill.
        let tool = move |id: &'static str, ic: &'static str, on: bool, enabled: bool, tip: String| {
            div()
                .id(id)
                .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                .size(z(28.))
                .flex_none()
                .rounded(z(6.))
                .flex()
                .items_center()
                .justify_center()
                .when(on, |d| d.bg(p.sel))
                .when(enabled, |d| d.cursor_pointer().hover(move |st| st.bg(p.hover)))
                .child(icon(ic, 18., if enabled { p.muted } else { p.subtle.opacity(0.5) }))
        };
        let title_el: AnyElement = if self.renaming.is_some() {
            div().w(z(320.)).child(gpui_component::input::Input::new(&self.rename_input).small()).into_any_element()
        } else {
            h_flex()
                .gap(z(4.))
                .min_w_0()
                .child(
                    div()
                        .id("tb-title")
                        .min_w_0()
                        .truncate()
                        .text_size(z(15.))
                        .text_color(p.text)
                        .child(title)
                        // Double-click renames, like Claude.
                        .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| {
                            if ev.click_count() >= 2 {
                                this.start_rename(window, cx);
                            }
                        })),
                )
                .when(has_session, |d| {
                    d.child(Button::new("session-menu").ghost().xsmall().icon(Icon::empty().path(bx!("chevron-down"))).dropdown_menu(move |menu, window, cx| {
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
                            .item(PopupMenuItem::new(tr[2].clone()).on_click(move |_, _, cx| e2.update(cx, |m, cx| m.fork(cx))))
                            .separator()
                            .item(PopupMenuItem::new(tr[3].clone()).on_click(move |_, _, cx| e3.update(cx, |m, cx| m.share(cx))))
                            .separator()
                            .item(PopupMenuItem::submenu(tr[4].clone(), view_sub))
                            .separator()
                            .item(PopupMenuItem::new(tr[5].clone()).checked(awake).on_click(move |_, _, cx| e4.update(cx, |m, cx| m.toggle_keep_awake(cx))))
                            .separator()
                            .item(PopupMenuItem::new(tr[7].clone()).on_click(move |_, _, cx| e5.update(cx, |m, cx| m.archive(cx))))
                            .item(PopupMenuItem::new(tr[8].clone()).on_click(move |_, _, cx| e6.update(cx, |m, cx| m.delete_current(cx))))
                    }))
                })
                .into_any_element()
        };
        let (back, fwd) = (self.can_go(true), self.can_go(false));
        let side_on = self.current.is_some_and(|s| self.layout_of(s).side_open());
        // Over the chat the bar is the content colour, opaque (the user's call): the window's
        // blur no longer tints it. Nothing scrolls under it; the content starts below.
        let veil = p.content;
        TitleBar::new().h(z(BAR_H)).pl(z(74.)).when(!open, |d| d.bg(veil).border_b_1().border_color(p.line)).child(
            h_flex()
                .w_full()
                .h_full()
                .child(
                    h_flex()
                        .when(open, |d| d.w(z(SIDEBAR_W - 74.)))
                        .gap(z(2.))
                        .child(tool("toggle-sidebar", bx!("sidebar"), open, true, format!("{} (⌃⌘S)", i.t("sidebar"))).on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx))))
                        .child(tool("tb-back", bx!("chevron-left"), false, back, format!("{} (⌘[)", i.t("m-back"))).when(back, |d| d.on_click(cx.listener(|this, _, _, cx| this.go(true, cx)))))
                        .child(tool("tb-fwd", bx!("chevron-right"), false, fwd, format!("{} (⌘])", i.t("m-forward"))).when(fwd, |d| d.on_click(cx.listener(|this, _, _, cx| this.go(false, cx))))),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .pr(z(8.))
                        .when(open, |d| d.bg(veil).border_b_1().border_color(p.line))
                        .child(div().flex_1().min_w_0().pl(z(14.)).child(title_el))
                        .when(self.current.is_some(), |d| {
                    d.child(
                        h_flex()
                            .gap(z(4.))
                            // Claude's two: the activity panel and the side panes.
                            .child(tool("tb-activity", bx!("list-check"), iopen, true, format!("{} (⌥⌘I)", i.t("activity-panel"))).on_click(cx.listener(|this, _, _, cx| this.toggle_inspector(cx))))
                            .child(tool("tb-panes", bx!("columns"), side_on, true, i.t("panes")).on_click(cx.listener(|this, _, _, cx| this.toggle_side_area(cx)))),
                    )
                        }),
                ),
        )
    }

    // ---- sidebar: projects → branches → sessions --------------------------

    fn status_icon(&self, s: &Session, p: Pal) -> AnyElement {
        if s.running || s.connecting || s.t.awake.is_some() {
            return icon(bx!("pulse"), 14., p.amber)
                .with_animation(eid("pulse", s.id), Animation::new(Duration::from_millis(1100)).repeat().with_easing(pulsating_between(0.35, 1.)), |el, v| el.opacity(v))
                .into_any_element();
        }
        if s.failed {
            return icon(bx!("x-circle"), 14., p.red).into_any_element();
        }
        if s.t.usage.turns > 0 {
            return icon(bx!("check-circle"), 14., p.green).into_any_element();
        }
        div().size(z(14.)).flex_none().into_any_element()
    }

    fn session_row(&self, s: &Session, indent: f32, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.current == Some(s.id);
        let id = s.id;
        let title = if s.display_title().is_empty() { self.i18n.t("untitled") } else { s.display_title().to_string() };
        h_flex()
            .id(eid("srow", id))
            .w_full()
            .h(z(ROW_H))
            .pl(z(indent))
            .pr(z(8.))
            .gap(z(8.))
            .rounded(z(8.))
            .cursor_pointer()
            .text_size(z(14.))
            .when(on, |d| d.bg(p.sel))
            .when(!on, |d| d.text_color(p.muted).hover(move |st| st.bg(p.hover).text_color(p.text)))
            // Status icon with the agent's logo as a badge on its corner.
            .child(
                div()
                    .relative()
                    .size(z(18.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.status_icon(s, p))
                    .child(
                        div()
                            .absolute()
                            .right(z(-4.))
                            .bottom(z(-3.))
                            .size(z(11.))
                            .rounded_full()
                            .bg(p.chrome)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(img(format!("agents/{}.svg", s.agent.code())).size(z(9.))),
                    ),
            )
            .child(div().flex_1().min_w_0().truncate().child(title.clone()))
            .child(div().flex_none().w(z(30.)).text_right().text_size(z(12.)).text_color(p.subtle).child(ago(s.last_activity)))
            .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
            // Drag a row onto another to reorder; the order is remembered.
            .on_drag(DragSession { id, title: title.clone() }, |d, _, _, cx| cx.new(|_| d.clone()))
            .drag_over::<DragSession>(move |st, _, _, _| st.border_t_2().border_color(p.acc))
            .on_drop(cx.listener(move |this, d: &DragSession, _, cx| this.move_session(d.id, id, cx)))
            .context_menu({
                let entity = cx.entity();
                let tr = [self.i18n.t("m-rename"), self.i18n.t("m-fork"), self.i18n.t("m-share"), self.i18n.t(if s.archived { "m-unarchive" } else { "m-archive" }), self.i18n.t("m-delete")];
                move |menu, _, _| {
                    let act = |f: fn(&mut Moe, &mut Window, &mut Context<Moe>)| {
                        let e = entity.clone();
                        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                            e.update(cx, |m, cx| {
                                m.select(id, cx);
                                f(m, window, cx);
                            });
                        }
                    };
                    menu.item(PopupMenuItem::new(tr[0].clone()).on_click(act(|m, w, cx| m.start_rename(w, cx))))
                        .item(PopupMenuItem::new(tr[1].clone()).on_click(act(|m, _, cx| m.fork(cx))))
                        .item(PopupMenuItem::new(tr[2].clone()).on_click(act(|m, _, cx| m.share(cx))))
                        .separator()
                        .item(PopupMenuItem::new(tr[3].clone()).on_click(act(|m, _, cx| m.archive(cx))))
                        .item(PopupMenuItem::new(tr[4].clone()).on_click(act(|m, _, cx| m.delete_current(cx))))
                }
            })
    }

    fn branch_row(&self, key_n: u64, branch: &str, main: bool, last: Option<std::time::SystemTime>, dir: PathBuf, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id(eid("branch", key_n))
            .group("branch")
            .w_full()
            .h(z(ROW_H))
            .pl(z(10.))
            .pr(z(8.))
            .gap(z(8.))
            .rounded(z(8.))
            .text_size(z(14.))
            .text_color(p.text)
            .hover(move |st| st.bg(p.hover))
            .child(icon(bx!("git-branch"), 15., p.muted))
            .child(div().min_w_0().truncate().child(branch.to_string()))
            .when(main, |d| d.child(icon(bx!("home-alt"), 13., p.subtle)))
            .child(div().flex_1())
            .child(
                div()
                    .id(eid("branch-new", key_n))
                    .invisible()
                    .group_hover("branch", |st| st.visible())
                    .cursor_pointer()
                    .child(icon(bx!("plus"), 14., p.muted))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.new_in(dir.clone(), window, cx);
                    })),
            )
            .when_some(last, |d, t| d.child(div().text_size(z(12.)).text_color(p.subtle).child(ago(t))))
    }

    fn sidebar(&self, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let i = &self.i18n;
        let (open, w) = (self.sidebar_open, SIDEBAR_W);
        let p = *p;
        let mut list = v_flex().gap(z(1.));
        for (n, proj) in self.projects.iter().enumerate() {
            let name = self.project_name(proj);
            let folded = self.collapsed.contains(proj);
            let (pa, pb) = (proj.clone(), proj.clone());
            list = list.child(
                h_flex()
                    .id(eid("proj", n as u64))
                    .group("proj")
                    .w_full()
                    .h(z(ROW_H))
                    .mt(z(if n == 0 { 0. } else { 12. }))
                    .px(z(8.))
                    .gap(z(8.))
                    .rounded(z(8.))
                    .cursor_pointer()
                    .text_size(z(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(move |st| st.bg(p.hover))
                    .child(project_icon(proj, self.project_icon_file(proj).as_ref(), &p))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child({
                        let pc = proj.clone();
                        div()
                            .id(eid("proj-board", n as u64))
                            .tooltip({
                                let t = format!("{} (⌘B)", i.t("m-board"));
                                move |window, cx| gpui_component::tooltip::Tooltip::new(t.clone()).build(window, cx)
                            })
                            .invisible()
                            .group_hover("proj", |st| st.visible())
                            .child(icon(bx!("columns"), 15., p.muted))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_board(pc.clone(), cx);
                            }))
                    })
                    .child(
                        div()
                            .id(eid("proj-new", n as u64))
                            .tooltip({
                                let t = i.t("new-session");
                                move |window, cx| gpui_component::tooltip::Tooltip::new(t.clone()).build(window, cx)
                            })
                            .invisible()
                            .group_hover("proj", |st| st.visible())
                            .child(icon(bx!("plus"), 15., p.muted))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.select_project(pa.clone(), window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_project(pb.clone(), cx)))
                    .context_menu({
                        let (entity, proj) = (cx.entity(), proj.clone());
                        let tr = (i.t("proj-branch"), i.t("finder"), i.t("proj-remove"), i.t("m-board"), i.t("proj-edit-menu"));
                        move |menu, window, cx| {
                            // Branches are read when the menu opens, so the list is current.
                            let branches = crate::app::local_branches(&proj);
                            let (e1, p1) = (entity.clone(), proj.clone());
                            let sub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                for (b, current) in &branches {
                                    let (e, p, b) = (e1.clone(), p1.clone(), b.clone());
                                    m = m.item(PopupMenuItem::new(b.clone()).checked(*current).on_click(move |_, window, cx| {
                                        let (p, b) = (p.clone(), b.clone());
                                        e.update(cx, |m, cx| m.switch_branch(p, b, window, cx));
                                    }));
                                }
                                m.max_h(z(420.)).scrollable(true)
                            });
                            let (e2, p2, e3, p3, e4, p4) = (entity.clone(), proj.clone(), entity.clone(), proj.clone(), entity.clone(), proj.clone());
                            let (e5, p5) = (entity.clone(), proj.clone());
                            menu.item(PopupMenuItem::new(tr.4.clone()).on_click(move |_, window, cx| e5.update(cx, |m, cx| m.edit_project(p5.clone(), window, cx))))
                                .item(PopupMenuItem::submenu(tr.0.clone(), sub))
                                .item(PopupMenuItem::new(tr.3.clone()).on_click(move |_, _, cx| e4.update(cx, |m, cx| m.open_board(p4.clone(), cx))))
                                .item(PopupMenuItem::new(tr.1.clone()).on_click(move |_, _, _| {
                                    let _ = std::process::Command::new("open").arg(&p2).spawn();
                                    let _ = &e2;
                                }))
                                .separator()
                                .item(PopupMenuItem::new(tr.2.clone()).on_click(move |_, _, cx| e3.update(cx, |m, cx| m.remove_project(&p3, cx))))
                        }
                    }),
            );
            if folded {
                continue;
            }
            // The orchestrator is the project's main agent: its own row under the project,
            // outside any branch, with its workers beneath it.
            {
                let coord = self.coordinator(proj).and_then(|c| self.sessions.iter().find(|s| s.id == c));
                let busy = coord.is_some_and(|c| c.running || c.connecting);
                let on = coord.is_some_and(|c| self.current == Some(c.id));
                let pc = proj.clone();
                list = list.child(
                    h_flex()
                        .id(eid("orch-row", n as u64))
                        .w_full()
                        .h(z(ROW_H))
                        .pl(z(10.))
                        .pr(z(8.))
                        .gap(z(8.))
                        .rounded(z(8.))
                        .cursor_pointer()
                        .text_size(z(14.))
                        .when(on, |d| d.bg(p.sel))
                        .when(!on, |d| d.hover(move |st| st.bg(p.hover)))
                        .child(if busy { glyph_n("orch-row-glyph", n as u64, p.acc).into_any_element() } else { icon(bx!("sitemap"), 15., if coord.is_some() { p.muted } else { p.subtle }).into_any_element() })
                        .child(div().flex_1().min_w_0().truncate().text_color(if coord.is_some() { p.text } else { p.muted }).child(i.t("orchestrator")))
                        .when_some(coord.map(|c| c.last_activity), |d, t| d.child(div().text_size(z(12.)).text_color(p.subtle).child(ago(t))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.start_orchestrator(pc.clone(), cx);
                        }))
                        .context_menu({
                            let (entity, proj) = (cx.entity(), proj.clone());
                            let limit = crate::orchestra::wip_limit(&proj);
                            let tr = (i.t("orch-wip"), i.t("orch-open"), i.t(if coord.is_some() { "orch-stop" } else { "orch-start" }), i.t("m-board"), i.t("orch-base"));
                            let tr2 = (i.t("orch-agent"), i.t("orch-workers"), i.t("model-default"), i.t("orch-agent-next"));
                            let orch_agent = crate::orchestra::project_pick(&proj, "orch_agent").and_then(|c| AgentKind::from_code(&c)).unwrap_or(self.agent);
                            let worker_agent = crate::orchestra::project_pick(&proj, "worker_agent").and_then(|c| AgentKind::from_code(&c));
                            let worker_model = crate::orchestra::project_pick(&proj, "worker_model");
                            // Models: what a live session of that agent reported, else the built-in list.
                            let models_of = |a: AgentKind| self.sessions.iter().find(|s| s.agent == a && !s.models.is_empty()).map_or_else(|| crate::session::default_models(a), |s| s.models.clone());
                            let worker_models = worker_agent.map(models_of).unwrap_or_default();
                            let base = crate::orchestra::base_branch(&proj);
                            let running = coord.is_some();
                            move |menu, window, cx| {
                                let (e1, p1) = (entity.clone(), proj.clone());
                                let sub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                    for n in 1..=6_i64 {
                                        let (e, p) = (e1.clone(), p1.clone());
                                        m = m.item(PopupMenuItem::new(n.to_string()).checked(n == limit).on_click(move |_, _, cx| {
                                            crate::orchestra::set_wip_limit(&p, n);
                                            e.update(cx, |m, cx| m.board_changed(cx));
                                        }));
                                    }
                                    m
                                });
                                let (e2, p2, e3, p3, e4, p4) = (entity.clone(), proj.clone(), entity.clone(), proj.clone(), entity.clone(), proj.clone());
                                let (e6, p6, base6) = (entity.clone(), proj.clone(), base.clone());
                                let bsub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                    for (b, _) in crate::app::local_branches(&p6) {
                                        let (e, p, b2) = (e6.clone(), p6.clone(), b.clone());
                                        m = m.item(PopupMenuItem::new(b.clone()).checked(base6.as_deref() == Some(b.as_str())).on_click(move |_, _, cx| {
                                            crate::orchestra::set_base_branch(&p, &b2);
                                            e.update(cx, |m, cx| m.board_changed(cx));
                                        }));
                                    }
                                    m.max_h(z(420.)).scrollable(true)
                                });
                                // The project's main agent (applies when the orchestrator next starts).
                                let (e7, p7, tr7) = (entity.clone(), proj.clone(), tr2.3.clone());
                                let asub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                    for a in AgentKind::ALL {
                                        let (e, p) = (e7.clone(), p7.clone());
                                        m = m.item(PopupMenuItem::new(a.name()).checked(a == orch_agent).on_click(move |_, _, cx| {
                                            crate::orchestra::set_project_pick(&p, "orch_agent", Some(a.code()));
                                            e.update(cx, |m, cx| m.board_changed(cx));
                                        }));
                                    }
                                    m.separator().item(PopupMenuItem::new(tr7.clone()).disabled(true))
                                });
                                // Workers: agent (or the orchestrator's choice) and that agent's model.
                                let (e8, p8, def8, models8, wm8) = (entity.clone(), proj.clone(), tr2.2.clone(), worker_models.clone(), worker_model.clone());
                                let wsub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                    let (e, p) = (e8.clone(), p8.clone());
                                    m = m.item(PopupMenuItem::new(def8.clone()).checked(worker_agent.is_none()).on_click(move |_, _, cx| {
                                        crate::orchestra::set_project_pick(&p, "worker_agent", None);
                                        crate::orchestra::set_project_pick(&p, "worker_model", None);
                                        e.update(cx, |m, cx| m.board_changed(cx));
                                    }));
                                    for a in AgentKind::ALL {
                                        let (e, p) = (e8.clone(), p8.clone());
                                        m = m.item(PopupMenuItem::new(a.name()).checked(worker_agent == Some(a)).on_click(move |_, _, cx| {
                                            crate::orchestra::set_project_pick(&p, "worker_agent", Some(a.code()));
                                            crate::orchestra::set_project_pick(&p, "worker_model", None);
                                            e.update(cx, |m, cx| m.board_changed(cx));
                                        }));
                                    }
                                    if !models8.is_empty() {
                                        m = m.separator();
                                        for md in &models8 {
                                            let (e, p, id) = (e8.clone(), p8.clone(), md.id.clone());
                                            let on = wm8.as_deref() == Some(md.id.as_str());
                                            m = m.item(PopupMenuItem::new(md.name.clone()).checked(on).on_click(move |_, _, cx| {
                                                crate::orchestra::set_project_pick(&p, "worker_model", if on { None } else { Some(&id) });
                                                e.update(cx, |m, cx| m.board_changed(cx));
                                            }));
                                        }
                                    }
                                    m
                                });
                                menu.item(PopupMenuItem::new(tr.3.clone()).on_click(move |_, _, cx| e4.update(cx, |m, cx| m.open_board(p4.clone(), cx))))
                                    .item(PopupMenuItem::new(tr.1.clone()).disabled(!running).on_click(move |_, _, cx| {
                                        e2.update(cx, |m, cx| {
                                            m.start_orchestrator(p2.clone(), cx);
                                        });
                                    }))
                                    .item(PopupMenuItem::submenu(tr2.0.clone(), asub))
                                    .item(PopupMenuItem::submenu(tr2.1.clone(), wsub))
                                    .item(PopupMenuItem::submenu(tr.0.clone(), sub))
                                    .item(PopupMenuItem::submenu(tr.4.clone(), bsub))
                                    .separator()
                                    .item(PopupMenuItem::new(tr.2.clone()).on_click(move |_, _, cx| {
                                        e3.update(cx, |m, cx| {
                                            if running {
                                                m.stop_orchestrator(&p3, cx);
                                            } else {
                                                m.start_orchestrator(p3.clone(), cx);
                                            }
                                        });
                                    }))
                            }
                        }),
                );
                if let Some(c) = coord {
                    for w in self.sessions.iter().filter(|w| w.parent == Some(c.id) && !w.archived && w.role != "side") {
                        list = list.child(self.session_row(w, 26., p, cx));
                    }
                }
            }
            // Worktrees nobody opened a session in yet stay folded, like Claude's "Hiding N worktrees".
            let wts = self.worktrees.get(proj).cloned().unwrap_or_default();
            let unused: Vec<_> = wts.iter().filter(|w| !self.sessions.iter().any(|s| s.cwd == w.path)).cloned().collect();
            if !unused.is_empty() {
                let shown = self.show_worktrees.contains(proj);
                let pc = proj.clone();
                list = list.child(
                    h_flex()
                        .id(eid("wt-hidden", n as u64))
                        .h(z(26.))
                        .pl(z(10.))
                        .gap(z(8.))
                        .cursor_pointer()
                        .text_size(z(13.))
                        .text_color(p.subtle)
                        .hover(move |st| st.text_color(p.muted))
                        .child(icon(if shown { bx!("chevron-down") } else { bx!("chevron-right") }, 13., p.subtle))
                        .child(div().truncate().child(i.ta(if shown { "wt-showing" } else { "wt-hidden" }, &[("n", unused.len().into())])))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.show_worktrees.remove(&pc) {
                                this.show_worktrees.insert(pc.clone());
                            }
                            cx.notify();
                        })),
                );
                if shown {
                    for (k, w) in unused.iter().enumerate() {
                        list = list.child(self.branch_row(hash(&w.path.display().to_string()) ^ k as u64, &w.branch, false, None, w.path.clone(), p, cx));
                    }
                }
            }
            // Sessions grouped by (folder, branch): the main checkout first, then worktrees.
            let mut groups: Vec<(PathBuf, String, bool)> = vec![];
            for s in self.sessions.iter().filter(|s| s.parent.is_none() && !s.archived && s.role == "chat" && (&s.cwd == proj || wts.iter().any(|w| w.path == s.cwd))) {
                let b = s.branch_name.clone().unwrap_or_else(|| "—".into());
                if !groups.iter().any(|(d, gb, _)| d == &s.cwd && gb == &b) {
                    groups.push((s.cwd.clone(), b, &s.cwd == proj));
                }
            }
            groups.sort_by_key(|g| !g.2);
            for (dir, b, main) in groups {
                let in_group: Vec<&Session> = self.sessions.iter().filter(|s| s.parent.is_none() && !s.archived && s.role == "chat" && s.cwd == dir && s.branch_name.clone().unwrap_or_else(|| "—".into()) == b).collect();
                let last = in_group.iter().map(|s| s.last_activity).max();
                list = list.child(self.branch_row(hash(&format!("{}{b}", dir.display())), &b, main, last, dir.clone(), p, cx));
                for s in in_group {
                    list = list.child(self.session_row(s, 26., p, cx));
                    for child in self.sessions.iter().filter(|c| c.parent == Some(s.id) && c.role != "side") {
                        list = list.child(self.session_row(child, 44., p, cx));
                    }
                }
            }
        }
        let content = v_flex()
            .w(z(w))
            .h_full()
            .flex_none()
            .px(z(8.))
            // Claude's sidebar runs under the traffic lights; the window's own blur shows through it.
            .pt(z(BAR_H + 4.))
            .gap(z(4.))
            .bg(p.chrome.opacity(0.72))
            .border_r_1()
            .border_color(p.line)
            .child(
                h_flex()
                    .px(z(8.))
                    .pt(z(6.))
                    .pb(z(4.))
                    .text_size(z(13.))
                    .text_color(p.subtle)
                    .child(div().flex_1().child(i.t("projects")))
                    .child(Button::new("add-project").ghost().xsmall().icon(Icon::empty().path(bx!("plus"))).tooltip(format!("{} (⌘O)", i.t("add-project"))).on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx)))),
            )
            .child(div().id("projects").flex_1().min_h_0().overflow_y_scroll().pb(z(12.)).child(list).when(self.show_archived, |d| {
                let mut arch = v_flex().pt(z(12.)).child(div().px(z(8.)).pb(z(4.)).text_size(z(13.)).text_color(p.subtle).child(i.t("archived")));
                for s in self.sessions.iter().filter(|s| s.archived) {
                    arch = arch.child(self.session_row(s, 10., p, cx));
                }
                d.child(arch)
            }))
            .child(
                v_flex()
                    .py(z(8.))
                    .border_t_1()
                    .border_color(p.line)
                    .when(self.sessions.iter().any(|s| s.archived), |d| {
                        let n = self.sessions.iter().filter(|s| s.archived).count();
                        d.child(
                            h_flex()
                                .id("archived-toggle")
                                .h(z(32.))
                                .px(z(8.))
                                .gap(z(10.))
                                .rounded(z(8.))
                                .cursor_pointer()
                                .text_size(z(14.))
                                .text_color(p.muted)
                                .hover(move |st| st.bg(p.hover))
                                .child(icon(bx!("bookmark"), 16., p.muted))
                                .child(i.ta("archived-n", &[("n", n.into())]))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_archived = !this.show_archived;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        h_flex()
                            .id("sidebar-settings")
                            .h(z(32.))
                            .px(z(8.))
                            .gap(z(10.))
                            .rounded(z(8.))
                            .cursor_pointer()
                            .text_size(z(14.))
                            .text_color(p.muted)
                            .hover(move |st| st.bg(p.hover))
                            .child(icon(bx!("cog"), 16., p.muted))
                            .child(i.t("settings"))
                            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
                    ),
            );
        div().flex_none().h_full().overflow_hidden().child(content).with_animation(
            eid("sidebar", self.sidebar_anim),
            Animation::new(Duration::from_millis(240)).with_easing(ease_out_quint()),
            move |el, v| {
                let t = if open { v } else { 1. - v };
                el.w(z(w * t)).opacity(t)
            },
        )
    }

    // ---- right: Overview ----------------------------------------------------

    fn inspector(&self, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let Some(s) = self.cur() else { return div().into_any_element() };
        let i = &self.i18n;
        let p = *p;
        let (open, w) = (self.inspector_open, INSPECTOR_W);
        let u = &s.t.usage;
        let section = |title: String| div().px(z(4.)).pt(z(14.)).pb(z(6.)).text_size(z(13.)).text_color(p.subtle).child(title);
        let row = |ic: &'static str, text: String| h_flex().h(z(ROW_H)).gap(z(12.)).text_size(z(15.)).child(icon(ic, 16., p.muted)).child(div().min_w_0().truncate().child(text));
        let ctx_pct = if u.ctx_size > 0 { (u.ctx_used as f32 / u.ctx_size as f32).min(1.) } else { 0. };
        let ctx_color = if ctx_pct > 0.8 { p.red } else if ctx_pct > 0.6 { p.amber } else { p.acc };
        // Review: every diff of the session, per file.
        let mut files: Vec<(String, usize, usize)> = vec![];
        for t in s.t.tools() {
            for d in &t.diffs {
                let (r, a) = d.stats();
                let path = d.path.replace(&format!("{}/", s.cwd.display()), "");
                match files.iter_mut().find(|f| f.0 == path) {
                    Some(f) => {
                        f.1 += a;
                        f.2 += r;
                    }
                    None => files.push((path, a, r)),
                }
            }
        }
        let (add, rem) = files.iter().fold((0, 0), |acc, f| (acc.0 + f.1, acc.1 + f.2));
        let children: Vec<&Session> = self.sessions.iter().filter(|c| c.parent == Some(s.id) && c.role != "side").collect();
        let panels: Vec<((String, String), moe_plugins::wit_ui::Panel)> = self.plugins.shared.lock().unwrap().panels.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let cost = u.cost.as_ref().map(|(a, c)| if c == "USD" { format!("{}{a:.2}", '$') } else { format!("{a:.2} {c}") });
        let home = std::env::var("HOME").unwrap_or_default();
        let parent = s.cwd.parent().map(|p| p.display().to_string().replace(&home, "~")).unwrap_or_default();
        let connectors = if s.t.mcp.is_empty() { self.plugins.mcp_servers().len() + 1 } else { s.t.mcp.len() };
        let attention = s.t.mcp.iter().filter(|m| matches!(m.status.as_str(), "failed" | "needs-auth")).count();
        let sid = s.id;
        let (ctx_open, mcp_open) = (self.open.contains(&(sid, CTX_KEY)), self.open.contains(&(sid, MCP_KEY)));
        let changes = self.git_changes.get(&s.cwd).copied();
        let label_row = |t: String| h_flex().h(z(ROW_H)).text_size(z(15.)).text_color(p.text).child(t);
        let content = v_flex()
            .w(z(w))
            .h_full()
            .flex_none()
            .px(z(16.))
            .pt(z(8.))
            .bg(p.content)
            .border_l_1()
            .border_color(p.line)
            .child(label_row(i.t("env")))
            .child(row(bx!("laptop"), i.t("this-computer")))
            .child(row(bx!("folder"), format!("{} · {parent}", s.folder())))
            .when_some(s.branch_name.clone(), |d, b| d.child(row(bx!("git-branch"), b)))
            .child(div().h(z(1.)).my(z(10.)).bg(p.line))
            .child(
                h_flex()
                    .id("insp-ctx")
                    .h(z(36.))
                    .px(z(4.))
                    .gap(z(10.))
                    .text_size(z(15.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, CTX_KEY, cx)))
                    .child(i.t("context-title"))
                    .child(icon(if ctx_open { bx!("chevron-down") } else { bx!("chevron-right") }, 14., p.subtle))
                    .child(div().flex_1())
                    .child(div().text_color(p.muted).child(if u.ctx_size > 0 { format!("{:.0}%", ctx_pct * 100.) } else { "—".into() }))
                    .child(div().w(z(36.)).h(z(8.)).rounded_full().bg(p.fill).child(div().h_full().rounded_full().min_w(z(8.)).w(relative(ctx_pct)).bg(ctx_color))),
            )
            .child(
                h_flex()
                    .px(z(4.))
                    .pb(z(4.))
                    .gap(z(6.))
                    .text_size(z(13.))
                    .text_color(p.subtle)
                    .child(
                        [cost, Some(format!("{} {}", tokens_text(u.tokens), i.t("st-tokens"))), Some(i.ta("st-turns", &[("n", u.turns.into())])), Some(secs_text(u.agent_secs + s.turn_started.map_or(0, |t| t.elapsed().as_secs())))]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(" · "),
                    ),
            )
            .when(ctx_open, |d| d.child(self.context_breakdown(s, &p)))
            .child(div().h(z(1.)).my(z(10.)).bg(p.line))
            .child(
                h_flex()
                    .id("insp-mcp")
                    .h(z(36.))
                    .px(z(4.))
                    .gap(z(10.))
                    .text_size(z(15.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, MCP_KEY, cx)))
                    .child(i.t("connectors"))
                    .child(icon(if mcp_open { bx!("chevron-down") } else { bx!("chevron-right") }, 14., p.subtle))
                    .child(div().flex_1())
                    .child(div().text_color(if attention > 0 { p.amber } else { p.muted }).child(if attention > 0 { i.ta("connectors-attention", &[("n", attention.into())]) } else { i.ta("connectors-n", &[("n", connectors.into())]) })),
            )
            .when(mcp_open, |d| d.child(self.connectors_list(s, &p, cx)))
            .when_some(changes, |d, (add, del, n)| {
                d.child(div().h(z(1.)).my(z(10.)).bg(p.line)).child(label_row(i.t("changes"))).child(
                    h_flex()
                        .h(z(40.))
                        .px(z(4.))
                        .gap(z(10.))
                        .text_size(z(15.))
                        .child(icon(bx!("file"), 18., p.muted))
                        .child(div().text_color(p.green).child(format!("+{add}")))
                        .child(div().text_color(p.red).child(format!("−{del}")))
                        .child(div().text_size(z(13.)).text_color(p.subtle).child(i.ta("files-n", &[("n", n.into())]))),
                )
                .when(n > 0, |d| {
                    d.child(div().px(z(4.)).pt(z(4.)).child(Button::new("commit").small().w_full().label(i.t("commit-changes")).on_click(cx.listener(|this, _, _, cx| this.commit_changes(cx)))))
                })
            })
            .when(!s.t.artifacts.is_empty(), |d| {
                let mut latest: Vec<&Artifact> = vec![];
                for a in s.t.artifacts.iter().rev() {
                    if !latest.iter().any(|x| x.id == a.id) {
                        latest.push(a);
                    }
                }
                d.child(div().h(z(1.)).my(z(10.)).bg(p.line)).child(section(i.ta("artifacts-n", &[("n", latest.len().into())]))).children(latest.into_iter().map(|a| {
                    let (sid, id) = (s.id, a.id.clone());
                    h_flex()
                        .id(SharedString::from(format!("insp-art-{}", a.id)))
                        .h(z(34.))
                        .px(z(4.))
                        .gap(z(12.))
                        .rounded(z(8.))
                        .cursor_pointer()
                        .text_size(z(15.))
                        .hover(move |st| st.bg(p.hover))
                        .child(icon(artifact_icon(&a.kind), 18., p.muted))
                        .child(div().min_w_0().truncate().child(a.title.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.artifact_open = Some((sid, id.clone(), None));
                            cx.notify();
                        }))
                }))
            })
            .when(!files.is_empty(), |d| {
                d.child(div().h(z(1.)).my(z(8.)).bg(p.line)).child(
                    h_flex()
                        .h(z(32.))
                        .px(z(4.))
                        .gap(z(10.))
                        .text_size(z(14.))
                        .child(icon(bx!("file"), 16., p.muted))
                        .child(i.t("review"))
                        .child(div().text_color(p.green).child(format!("+{add}")))
                        .child(div().text_color(p.red).child(format!("−{rem}"))),
                )
                .children(files.iter().take(12).map(|(f, a, r)| {
                    h_flex()
                        .h(z(26.))
                        .pl(z(30.))
                        .pr(z(4.))
                        .gap(z(6.))
                        .text_size(z(13.))
                        .text_color(p.muted)
                        .child(div().flex_1().min_w_0().truncate().child(f.clone()))
                        .child(div().text_color(p.green).child(format!("+{a}")))
                        .child(div().text_color(p.red).child(format!("−{r}")))
                }))
            })
            ;
        let mut content = content;
        if !children.is_empty() {
            content = content.child(div().h(z(1.)).my(z(8.)).bg(p.line)).child(section(i.ta("subagents", &[("n", children.len().into())])));
            for c in &children {
                content = content.child(self.session_row(c, 4., p, cx));
            }
        }
        for ((plugin, _), panel) in panels {
            content = content.child({
                let action = panel.action.clone();
                let plugin2 = plugin.clone();
                v_flex()
                    .child(div().h(z(1.)).my(z(8.)).bg(p.line))
                    .child(
                        div()
                            .id(SharedString::from(format!("panel-{plugin}")))
                            .px(z(4.))
                            .pt(z(6.))
                            .pb(z(6.))
                            .text_size(z(13.))
                            .text_color(p.subtle)
                            .when(action.is_some(), |d| d.cursor_pointer().hover(move |st| st.text_color(p.text)))
                            .child(panel.title.clone())
                            .on_click(cx.listener(move |this, _, _, _| {
                                if let Some(a) = &action {
                                    this.plugin_action(&plugin2, a.clone());
                                }
                            })),
                    )
                    .children({
                        let mut rows = vec![];
                        for (n, it) in panel.items.into_iter().enumerate() {
                        let plugin = plugin.clone();
                        let act = it.action.clone();
                        rows.push(h_flex()
                            .id(SharedString::from(format!("panel-{plugin}-{n}")))
                            .h(z(26.))
                            .px(z(4.))
                            .gap(z(8.))
                            .text_size(z(13.))
                            .text_color(p.muted)
                            .when(act.is_some(), |d| d.cursor_pointer().hover(move |st| st.text_color(p.text)))
                            .child(div().size(z(6.)).flex_none().rounded_full().bg(color_of(&p, it.color)))
                            .child(div().truncate().child(it.text))
                            .on_click(cx.listener(move |this, _, _, _| {
                                if let Some(a) = &act {
                                    this.plugin_action(&plugin, a.clone());
                                }
                            })));
                        }
                        rows
                    })
            });
        }
        div()
            .flex_none()
            .h_full()
            .overflow_hidden()
            .flex()
            .justify_end()
            .child(div().id("inspector").h_full().overflow_y_scroll().child(content))
            .with_animation(eid("inspector", self.inspector_anim), Animation::new(Duration::from_millis(240)).with_easing(ease_out_quint()), move |el, v| {
                let t = if open { v } else { 1. - v };
                el.w(z(w * t)).opacity(t)
            })
            .into_any_element()
    }

    // ---- chat ------------------------------------------------------------

    /// Contexto, expanded: what fills the window, by category (Claude's /context).
    fn context_breakdown(&self, s: &Session, p: &Pal) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let Some(c) = &s.t.context else {
            return div().px(z(4.)).pb(z(6.)).text_size(z(13.)).text_color(p.subtle).child(i.t("ctx-after-turn")).into_any_element();
        };
        let max = c.max.max(1) as f64;
        let color = |name: &str| match name {
            "Messages" => p.acc,
            "MCP tools" => gpui::hsla(0.06, 0.75, 0.55, 1.),
            "System tools" => p.green,
            "Skills" => p.amber,
            _ => p.subtle,
        };
        let mut bar = h_flex().w_full().h(z(6.)).rounded_full().bg(p.fill).overflow_hidden();
        for (name, tokens, kind) in &c.categories {
            if kind == "used" && *tokens > 0 {
                bar = bar.child(div().h_full().w(relative((*tokens as f64 / max) as f32)).bg(color(name)));
            }
        }
        let mut rows = v_flex().gap(z(4.)).pt(z(8.));
        for (name, tokens, kind) in &c.categories {
            let pct = if kind == "deferred" { "—".to_string() } else { format!("{:.1}%", *tokens as f64 / max * 100.) };
            rows = rows.child(
                h_flex()
                    .gap(z(8.))
                    .text_size(z(13.))
                    .child(div().size(z(9.)).rounded(z(2.)).flex_none().bg(if kind == "free" { p.fill } else { color(name) }))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.muted).child(i.t_or(&format!("ctx-{}", name.to_lowercase().replace([' ', '(', ')'], "-").trim_end_matches('-')), name)))
                    .child(div().text_color(p.subtle).child(tokens_text(*tokens)))
                    .child(div().w(z(44.)).text_right().text_color(p.subtle).child(pct)),
            );
        }
        v_flex()
            .px(z(4.))
            .pb(z(6.))
            .gap(z(6.))
            .child(h_flex().text_size(z(13.)).child(div().flex_1().text_color(p.text).child(i.ta("ctx-used", &[("pct", format!("{:.0}", c.total as f64 / max * 100.).into())]))).child(div().text_color(p.subtle).child(format!("{} / {}", tokens_text(c.total), tokens_text(c.max)))))
            .child(bar)
            .child(rows)
            .into_any_element()
    }

    /// Conectores, expanded: the agent's MCP servers with their state.
    fn connectors_list(&self, s: &Session, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let sid = s.id;
        let servers: Vec<moe_core::McpServer> = if s.t.mcp.is_empty() {
            let mut v: Vec<moe_core::McpServer> = self.plugins.mcp_servers().iter().filter_map(|m| m["name"].as_str()).map(|n| moe_core::McpServer { name: n.into(), status: "pending".into(), error: None }).collect();
            v.push(moe_core::McpServer { name: "moe".into(), status: "pending".into(), error: None });
            v
        } else {
            s.t.mcp.clone()
        };
        let more = self.open.contains(&(sid, MCP_MORE_KEY));
        let n = servers.len();
        let mut list = v_flex().gap(z(2.)).pb(z(4.));
        for m in servers.iter().take(if more { usize::MAX } else { 6 }) {
            // "plugin:linear:linear" → "linear"
            let name = m.name.rsplit(':').next().unwrap_or(&m.name).to_string();
            let (dot, label) = match m.status.as_str() {
                "connected" => (p.green, String::new()),
                "needs-auth" => (p.amber, i.t("mcp-needs-auth")),
                "failed" => (p.red, i.t("mcp-failed")),
                "disabled" => (p.subtle, i.t("mcp-disabled")),
                _ => (p.subtle, i.t("mcp-pending")),
            };
            let err = m.error.clone();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("mcp-{}", m.name)))
                    .h(z(30.))
                    .px(z(4.))
                    .gap(z(10.))
                    .rounded(z(6.))
                    .text_size(z(14.))
                    .child(div().size(z(20.)).rounded(z(5.)).bg(p.fill).flex().items_center().justify_center().text_size(z(11.)).text_color(p.muted).child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .when(!label.is_empty(), |d| d.child(div().text_size(z(12.)).text_color(dot).child(label)))
                    .child(div().size(z(6.)).rounded_full().bg(dot))
                    .when_some(err, |d, e| d.tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(e.clone()).build(window, cx))),
            );
        }
        if n > 6 {
            list = list.child(
                div()
                    .id("mcp-more")
                    .px(z(4.))
                    .py(z(4.))
                    .text_size(z(13.))
                    .text_color(p.subtle)
                    .cursor_pointer()
                    .hover(move |st| st.text_color(p.text))
                    .child(i.t(if more { "show-less" } else { "show-more" }))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, MCP_MORE_KEY, cx))),
            );
        }
        list.into_any_element()
    }

    /// The orchestrator's welcome: what it does, the board at a glance, ways to start.
    fn orchestrator_empty(&self, project: PathBuf, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let cards = Self::board_cards(&project);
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
            .flex_1()
            .items_center()
            .justify_center()
            .gap(z(16.))
            .px(z(GUTTER))
            // enter() spans the width: each piece centers itself inside it.
            .child(enter(
                div().flex().justify_center().child(div().size(z(64.)).rounded(z(18.)).bg(p.acc.opacity(0.14)).flex().items_center().justify_center().child(icon(bx!("sitemap"), 30., p.acc))),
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
            .child(h_flex().gap(z(8.)).flex_wrap().justify_center().max_w(z(640.)).children(sugs.iter().enumerate().map(|(n, k)| {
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
            .flex_1()
            .items_center()
            .justify_center()
            .gap(z(14.))
            .px(z(GUTTER))
            .child(enter(div().flex().justify_center().child(img("moe/mark.png").size(z(56.))), eid("hero-i", 0)))
            .child(enter(div().text_center().text_size(z(26.25)).font_weight(FontWeight::SEMIBOLD).child(i.t("hero-title")), eid("hero-t", 0)))
            .child(enter(div().text_center().text_color(p.muted).child(i.ta("hero-sub-in", &[("name", self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().into())])), eid("hero-s", 0)))
            .child(h_flex().gap(z(8.)).flex_wrap().justify_center().children(sugs.iter().enumerate().map(|(n, k)| {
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
                    .with_animation(eid("sug-in", n as u64), Animation::new(Duration::from_millis(300 + n as u64 * 70)).with_easing(ease_out_quint()), |el, v| el.opacity(v))
            })))
            .into_any_element()
    }

    fn chat(&mut self, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let Some(sid) = self.current else { return self.hero(p, cx) };
        let Some(s) = self.sessions.iter().find(|s| s.id == sid) else { return self.hero(p, cx) };
        if s.t.items.is_empty() && !s.connecting {
            return self.hero(p, cx);
        }
        // An orchestrator nobody has talked to yet (or just /clear-ed): its own welcome.
        if s.role == "coordinator" && !s.running && !s.connecting && s.t.items.iter().all(|it| matches!(it, Item::User { system: Some(_), .. })) {
            return self.orchestrator_empty(s.cwd.clone(), p, cx);
        }
        let imgs: Vec<Img> = s
            .t
            .items
            .iter()
            .flat_map(|it| match it {
                Item::User { images, .. } | Item::Agent { images, .. } => images.clone(),
                Item::Tool(t) => t.images.clone(),
                _ => vec![],
            })
            .collect();
        for im in &imgs {
            self.texture(im);
        }
        let s = self.sessions.iter().find(|s| s.id == sid).expect("checked above");
        // Claude: 15 px between turns, 10 px inside one.
        let mut col = v_flex().w_full().max_w(z(COLUMN + 2. * GUTTER)).mx_auto().px(z(GUTTER)).pt(z(20.)).pb(z(12.)).gap(z(10.));
        // Claude Code groups a run of actions into one "Worked for …" row.
        let is_step = |it: &Item| matches!(it, Item::Tool(_)) || matches!(it, Item::Permission(p) if p.answer.is_some());
        let mut idx = 0;
        while idx < s.t.items.len() {
            let it = &s.t.items[idx];
            if is_step(it) {
                let start = idx;
                while idx < s.t.items.len() && is_step(&s.t.items[idx]) {
                    idx += 1;
                }
                let row = self.steps(s, start, idx, p, cx);
                col = col.child(enter(row, eid("row", key(sid, start))));
                continue;
            }
            if !matches!(it, Item::TurnEnd { .. }) {
                let row = self.item(s, idx, it, p, cx);
                let top = if matches!(it, Item::User { .. }) && idx > 0 { 5. } else { 0. };
                col = col.child(div().pt(z(top)).child(enter(row, eid("row", key(sid, idx)))));
            }
            idx += 1;
        }
        // Claude shows its own indicator only when nothing else on screen is moving:
        // not while a tool runs, thinking streams or the answer is being written.
        let busy_elsewhere = match s.t.items.last() {
            Some(Item::Tool(t)) => matches!(t.status, ToolStatus::Running | ToolStatus::Pending),
            Some(Item::Thought { .. } | Item::Agent { .. }) => s.running || s.t.awake.is_some(),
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
        div()
            .id("chat")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|this, e: &gpui::ScrollEvent, _, _| this.chat_scrolled(e.delta.pixel_delta(gpui::px(16.)).y)))
            .child(col)
            .into_any_element()
    }

    fn thumb(&self, image: &Img, max: f32, p: &Pal) -> AnyElement {
        match self.texture_cached(image) {
            Some(t) => div().flex_none().rounded(z(8.)).overflow_hidden().border_1().border_color(p.border).child(img(t).max_w(z(max)).max_h(z(max)).object_fit(ObjectFit::Contain)).into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn item(&self, s: &Session, idx: usize, it: &Item, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let k = key(s.id, idx);
        let sid = s.id;
        let p = *p;
        match it {
            Item::User { text, system: Some(kind), .. } => {
                // Moe's own messages to the agent: one compact, expandable row.
                let open = self.open.contains(&(sid, idx));
                let label = match kind.as_str() {
                    "orchestrator" => i.t("sys-orchestrator"),
                    "worker" => i.t("sys-worker"),
                    _ => text.lines().next().unwrap_or_default().trim_start_matches("[moe] ").to_string(),
                };
                let more = kind != "note" || text.lines().count() > 1;
                v_flex()
                    .w_full()
                    .gap(z(6.))
                    .child(
                        h_flex()
                            .id(eid("sys", k))
                            .gap(z(8.))
                            .min_w_0()
                            .text_size(z(14.))
                            .text_color(p.subtle)
                            .when(more, |d| d.cursor_pointer().hover(move |st| st.text_color(p.muted)).on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, idx, cx))))
                            .child(icon(if kind == "note" { bx!("bolt-circle") } else { bx!("sitemap") }, 14., p.subtle))
                            .child(div().min_w_0().truncate().child(label))
                            .when(more, |d| d.child(icon(if open { bx!("chevron-down") } else { bx!("chevron-right") }, 13., p.subtle))),
                    )
                    .child(reveal(
                        eid("sysc", k),
                        open && more,
                        div().ml(z(22.)).pl(z(12.)).border_l_2().border_color(p.line).text_size(z(13.)).line_height(z(19.)).text_color(p.muted).child(TextView::markdown(eid("sysmd", k), text.clone()).selectable(true)),
                    ))
                    .into_any_element()
            }
            Item::User { text, images, at, .. } => {
                let ago_text = (*at > 0).then(|| ago(std::time::UNIX_EPOCH + Duration::from_secs(*at)));
                let copy_text = text.clone();
                let act = |id: &'static str, ic: &'static str, tip: String| {
                    div()
                        .id(eid(id, k))
                        .size(z(26.))
                        .rounded(z(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |st| st.bg(p.hover))
                        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                        .child(icon(ic, 16., p.subtle))
                };
                v_flex()
                    .group("umsg")
                    .w_full()
                    .items_end()
                    .gap(z(4.))
                    .child(
                        v_flex()
                            .max_w(relative(0.85))
                            .min_w_0()
                            .gap(z(8.))
                            .items_end()
                            .when(!images.is_empty(), |d| d.child(h_flex().gap(z(6.)).flex_wrap().justify_end().children(images.iter().map(|im| self.thumb(im, 200., &p)))))
                            .when(!text.is_empty(), |d| {
                                // max_w_full: a long message wraps inside the column instead of growing past it.
                                d.child(div().max_w_full().min_w_0().px(z(16.)).py(z(12.)).rounded(z(14.)).bg(p.fill).text_size(z(15.)).line_height(z(22.)).child(TextView::markdown(eid("umd", k), text.clone()).selectable(true)))
                            }),
                    )
                    // Claude's footer under your message, on hover: time, fork, retry, edit, copy.
                    .child(
                        h_flex()
                            .invisible()
                            .group_hover("umsg", |st| st.visible())
                            .gap(z(2.))
                            .text_size(z(13.))
                            .text_color(p.subtle)
                            .when_some(ago_text, |d, a| d.child(div().pr(z(6.)).child(i.ta("ago", &[("t", a.into())]))))
                            .child(act("u-fork", bx!("git-repo-forked"), i.t("u-fork")).on_click(cx.listener(move |this, _, _, cx| this.fork_at(sid, idx, cx))))
                            .child(act("u-retry", bx!("revision"), i.t("u-retry")).on_click(cx.listener(move |this, _, _, cx| this.retry(sid, idx, cx))))
                            .child(act("u-edit", bx!("edit"), i.t("u-edit")).on_click(cx.listener(move |this, _, window, cx| this.edit_message(sid, idx, window, cx))))
                            .child(act("u-copy", bx!("copy"), i.t("u-copy")).on_click(cx.listener(move |_, _, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()))))),
                    )
                    .into_any_element()
            }
            Item::Agent { text, images } => {
                let shown = s.shown(idx, text.len());
                let streaming = s.running && idx + 1 == s.t.items.len();
                v_flex()
                    .w_full()
                    .gap(z(8.))
                    .text_size(z(16.))
                    .line_height(z(25.))
                    // Prose as Markdown; chart/svg/mermaid fences drawn natively in between.
                    .children(moe_core::segments(&text[..shown]).into_iter().enumerate().map(|(n, seg)| match seg {
                        Segment::Text(t) => TextView::markdown(eid("md", k * 64 + n as u64), t).selectable(true).stream_fade(streaming).into_any_element(),
                        Segment::Chart(c) => chart_view(&c, k * 64 + n as u64, &p),
                        Segment::Svg(svg) => svg_view(&svg, 420.),
                        Segment::Mermaid(src) => mermaid_view(&src, &p, cx.theme().mono_font_family.clone()),
                    }))
                    .when(streaming, |d| {
                        d.child(div().size(z(7.)).rounded_full().bg(p.text).with_animation(eid("caret", k), Animation::new(Duration::from_millis(900)).repeat().with_easing(pulsating_between(0.2, 0.9)), |el, v| el.opacity(v)))
                    })
                    .when(!images.is_empty(), |d| d.child(h_flex().gap(z(8.)).flex_wrap().children(images.iter().map(|im| self.thumb(im, 360., &p)))))
                    .into_any_element()
            }
            Item::Thought { text } => self.thought(s, idx, text, &p, cx),
            Item::Tool(t) => self.tool(s, idx, t, &p, cx),
            Item::Plan(steps) => self.plan(k, steps, &p),
            Item::Permission(perm) => self.permission(sid, idx, perm, &p, cx),
            Item::Orchestrator { decision: Decision::Done, .. } => div().into_any_element(),
            Item::Orchestrator { decision, sent } => {
                let color = match decision {
                    Decision::Done => p.green,
                    Decision::Continue(Next::FixNow { .. }) => p.red,
                    Decision::Continue(Next::Verify) => p.amber,
                    Decision::Continue(_) => p.acc,
                    Decision::Stop { .. } => p.subtle,
                };
                h_flex()
                    .gap(z(8.))
                    .text_size(z(13.))
                    .text_color(color)
                    .child(icon(bx!("sitemap"), 14., color))
                    .child(div().flex_1().min_w_0().child(decision_text(i, decision)))
                    .when(matches!(decision, Decision::Continue(_)) && !*sent, |d| {
                        d.child(Button::new(eid("orch-send", k)).primary().xsmall().label(i.t("orch-send")).on_click(cx.listener(move |this, _, _, cx| this.send_suggestion(sid, idx, cx))))
                    })
                    .into_any_element()
            }
            Item::Artifact { id, version } => self.artifact_card(s, id, *version, &p, cx),
            Item::Compact { done: false, .. } => h_flex()
                .gap(z(8.))
                .text_size(z(15.))
                .text_color(p.subtle)
                .child(thinking_glyph(eid("cglyph", k), p.acc))
                .child(ShimmerText::new(self.i18n.t("compacting")).id(eid("compact-sh", k)).highlight_color(p.text).duration(Duration::from_millis(3000)))
                .into_any_element(),
            Item::Compact { from, .. } => {
                let label = if *from > 0 { self.i18n.ta("compacted-from", &[("tokens", tokens_text(*from).into())]) } else { self.i18n.t("compacted") };
                h_flex()
                    .gap(z(10.))
                    .py(z(4.))
                    .child(div().flex_1().h(z(1.)).bg(p.line))
                    .child(div().text_size(z(13.)).text_color(p.subtle).child(label))
                    .child(div().flex_1().h(z(1.)).bg(p.line))
                    .into_any_element()
            }
            Item::Chapter { title } => h_flex()
                .gap(z(10.))
                .py(z(4.))
                .child(div().flex_1().h(z(1.)).bg(p.line))
                .child(div().text_size(z(12.)).font_weight(FontWeight::SEMIBOLD).text_color(p.subtle).child(title.clone()))
                .child(div().flex_1().h(z(1.)).bg(p.line))
                .into_any_element(),
            Item::Error { text } => h_flex()
                .gap(z(8.))
                .p(z(10.))
                .rounded(z(8.))
                .bg(p.red.opacity(0.08))
                .text_color(p.red)
                .text_size(z(14.))
                .child(icon(bx!("error-circle"), 16., p.red))
                .child(div().flex_1().min_w_0().child(text.clone()))
                .into_any_element(),
            Item::TurnEnd { secs, stop } => {
                let plan = s.t.items[..idx].iter().rev().take_while(|x| !matches!(x, Item::User { .. })).find_map(|x| if let Item::Plan(p) = x { Some(p) } else { None });
                h_flex()
                    .gap(z(6.))
                    .text_size(z(13.))
                    .text_color(p.subtle)
                    .child(i.ta("worked-for", &[("secs", secs_text(*secs).into())]))
                    .when_some(plan, |d, plan| {
                        let done = plan.iter().filter(|x| x.status == StepStatus::Done).count();
                        d.child("›").child(i.ta("steps", &[("done", done.into()), ("total", plan.len().into())]))
                    })
                    .when(stop != "end_turn", |d| d.child("·").child(stop.clone()))
                    .into_any_element()
            }
        }
    }

    /// Antigravity's lifecycle: streaming → "Thinking…" with light sweeping over it and the
    /// text open (capped, scrolling); done → a "Thought" row, open if the setting says so.
    fn thought(&self, s: &Session, idx: usize, text: &str, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, idx), *p);
        let streaming = s.running && idx + 1 == s.t.items.len();
        let expanded = self.thinking_expanded || self.view_mode != TranscriptView::Normal;
        let one_line = text.trim().lines().count() <= 1 && text.trim().matches(". ").count() == 0;
        // Open by default while streaming (or when the view says so); a click always flips it.
        let open = !one_line && ((streaming || expanded) ^ self.open.contains(&(sid, idx)));
        // Claude shows the thought itself as a gray line: while streaming its latest sentence
        // (shimmering), afterwards its first one.
        let line = |t: &str, last: bool| {
            let mut parts = t.split(['\n', '.']).map(str::trim).filter(|x| x.len() > 3);
            let x = if last { parts.next_back() } else { parts.next() };
            x.map_or_else(|| i.t("thought"), str::to_string)
        };
        let label: AnyElement = if streaming {
            ShimmerText::new(line(text, true)).id(eid("think-sh", k)).highlight_color(p.text).duration(Duration::from_millis(3000)).into_any_element()
        } else {
            div().min_w_0().truncate().child(line(text, false)).into_any_element()
        };
        v_flex()
            .child(
                h_flex()
                    .id(eid("th", k))
                    .gap(z(6.))
                    .min_w_0()
                    .text_size(z(15.))
                    .text_color(p.subtle)
                    .child(label)
                    // One line (or nothing, e.g. thinking the agent did not send) has no more to show.
                    .when(!one_line, |d| {
                        d.cursor_pointer()
                            .hover(move |st| st.text_color(p.muted))
                            .child(icon(if open { bx!("chevron-down") } else { bx!("chevron-right") }, 14., p.subtle))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, idx, cx)))
                    }),
            )
            .child(
                // Trimmed: thinking ends with blank lines that would pad the block.
                reveal(eid("thc", k), open, div().id(eid("thb", k)).mt(z(6.)).pl(z(12.)).border_l_2().border_color(p.line).text_size(z(14.)).line_height(z(20.)).text_color(p.muted).child(TextView::markdown(eid("thmd", k), text.trim().to_string()).selectable(true).stream_fade(streaming))),
            )
            .into_any_element()
    }

    /// One "Worked for Ns · N steps ›" row for items `from..to` (tools, answered permissions).
    /// Live while the turn runs: the label is the current step, shimmering.
    fn steps(&self, s: &Session, from: usize, to: usize, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, from), *p);
        let items = &s.t.items[from..to];
        let tools: Vec<&Tool> = items.iter().filter_map(|x| if let Item::Tool(t) = x { Some(t) } else { None }).collect();
        // The turn this group belongs to ended if a TurnEnd follows before the next user message.
        let ended = s.t.items[to..].iter().take_while(|x| !matches!(x, Item::User { .. })).find_map(|x| if let Item::TurnEnd { secs, .. } = x { Some(*secs) } else { None });
        // Only the newest group is live; earlier ones in a running turn are settled.
        let live = ended.is_none() && s.running && to == s.t.items.len();
        let failed = tools.iter().any(|t| t.status == ToolStatus::Failed);
        let open = self.open.contains(&(sid, from)) ^ (failed || self.view_mode == TranscriptView::Verbose);
        let base = format!("{}/", s.cwd.display());
        // Claude: live → the current step, shimmering; settled → a summary of what was done
        // ("Ran 4 commands, read icon.png, Used backboard"). Time only past a minute.
        let label: AnyElement = if live {
            let current = tools.last().map(|t| tool_text(i, t, &base)).unwrap_or_default();
            let secs = s.turn_started.map_or(0, |t| t.elapsed().as_secs());
            h_flex()
                .gap(z(6.))
                .min_w_0()
                .child(div().min_w_0().truncate().child(ShimmerText::new(current).id(eid("steps-sh", k)).highlight_color(p.text).duration(Duration::from_millis(3000))))
                .when(secs >= 60, |d| d.child(div().text_color(p.subtle).child(secs_text(secs))))
                .into_any_element()
        } else if let ([t], None | Some(0..60)) = (tools.as_slice(), ended) {
            // One read or edit: "Leu icon.png" with the verb quiet and the file in full ink.
            match t.kind.as_str() {
                "read" | "edit" => {
                    let file = t.title.replace(&base, "");
                    let file = file.split_once(' ').map_or(file.as_str(), |(_, r)| r).to_string();
                    let verb = i.t(if t.kind == "read" { "verb-read" } else { "verb-edited" });
                    h_flex().gap(z(5.)).min_w_0().child(div().text_color(p.subtle).child(verb)).child(div().min_w_0().truncate().text_color(p.text).child(file)).into_any_element()
                }
                _ => div().min_w_0().truncate().child(tool_text(i, t, &base)).into_any_element(),
            }
        } else {
            let mut text = steps_summary(i, &tools, &base);
            if let Some(secs) = ended.filter(|s| *s >= 60) {
                text = format!("{text} · {}", secs_text(secs));
            }
            div().min_w_0().truncate().child(text).into_any_element()
        };
        let header = h_flex()
            .id(eid("steps", k))
            .gap(z(6.))
            .cursor_pointer()
            .text_size(z(15.))
            .line_height(z(21.))
            .text_color(if open { p.text } else { p.muted })
            .hover(move |st| st.text_color(p.text))
            .when(failed, |d| d.child(icon(bx!("error"), 14., p.red)))
            .child(label)
            .child(icon(if open { bx!("chevron-down") } else { bx!("chevron-right") }, 14., p.subtle))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, from, cx)));
        let mut list = v_flex().pt(z(3.)).gap(z(2.));
        if open {
            for (n, it) in items.iter().enumerate() {
                list = list.child(match it {
                    Item::Tool(t) => self.tool(s, from + n, t, &p, cx),
                    Item::Permission(perm) if self.view_mode == TranscriptView::Verbose => self.permission(sid, from + n, perm, &p, cx),
                    _ => div().into_any_element(),
                });
            }
        }
        v_flex().w_full().child(header).child(reveal(eid("stepsc", key(sid, from)), open, list)).into_any_element()
    }

    fn tool(&self, s: &Session, idx: usize, t: &Tool, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, idx), *p);
        let base = format!("{}/", s.cwd.display());
        let rel = |x: &str| x.replace(&base, "");
        let default_open = t.status == ToolStatus::Failed;
        let open = self.open.contains(&(sid, idx)) ^ default_open;
        let mono = cx.theme().mono_font_family.clone();
        let status: AnyElement = match t.status {
            ToolStatus::Pending | ToolStatus::Running => ispinner(eid("tool-sp", k), 14., p.muted).into_any_element(),
            ToolStatus::Done => icon(bx!("check"), 14., p.green)
                .with_animation(eid("check", k), Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()), |el, v| el.opacity(v))
                .into_any_element(),
            ToolStatus::Failed => icon(bx!("error"), 14., p.red).into_any_element(),
        };
        let (rem, add) = t.diffs.iter().map(Diff::stats).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        // Claude says "finished" only for commands.
        let suffix = match t.status {
            // An MCP row already says it ("Failed to use …").
            _ if t.server.is_some() => String::new(),
            ToolStatus::Done if t.kind == "execute" => i.t("tool-done"),
            ToolStatus::Failed => i.t("tool-failed"),
            _ => String::new(),
        };
        let header = h_flex()
            .id(eid("tool", k))
            .gap(z(8.))
            .min_h(z(24.))
            .cursor_pointer()
            .text_size(z(14.))
            .line_height(z(20.))
            .text_color(p.muted)
            .hover(move |st| st.text_color(p.text))
            .child(status)
            .child(div().min_w_0().truncate().child(format!("{} {suffix}", tool_text(i, t, &base))))
            .when(add + rem > 0, |d| {
                d.child(h_flex().gap(z(4.)).text_size(z(12.)).font_family(mono.clone()).child(div().text_color(p.green).child(format!("+{add}"))).child(div().text_color(p.red).child(format!("−{rem}"))))
            })
            .child(icon(if open { bx!("chevron-down") } else { bx!("chevron-right") }, 14., p.subtle))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, idx, cx)));
        let folder = format!("~/…/{} $", s.folder());
        let out_tail: String = {
            let lines: Vec<&str> = t.output.lines().collect();
            let from = lines.len().saturating_sub(400);
            lines[from..].join("\n")
        };
        let has_body = t.command.is_some() || !t.output.is_empty() || !t.diffs.is_empty() || !t.images.is_empty();
        // Claude's command card: 8 px radius, 12×8 header, output on an ink-5% block.
        let body = v_flex()
            .w_full()
            .min_w_0()
            .mt(z(8.))
            .rounded(z(8.))
            .border_1()
            .border_color(p.border)
            .overflow_hidden()
            .font_family(mono)
            .text_size(z(13.))
            .line_height(z(19.))
            .when_some(t.command.clone(), |d, c| {
                d.child(h_flex().gap(z(8.)).px(z(12.)).py(z(8.)).border_b_1().border_color(p.line).child(div().flex_none().text_color(p.subtle).child(folder)).child(div().min_w_0().child(c)))
            })
            .when(!out_tail.is_empty() && t.diffs.is_empty(), |d| {
                // Selectable, like Claude's output block (scrolls past 200px).
                d.child(div().id(eid("out", k)).max_h(z(200.)).overflow_y_scroll().px(z(12.)).py(z(10.)).bg(p.code_bg).text_color(p.muted).child(TextView::markdown(eid("outmd", k), format!("```text\n{out_tail}\n```")).selectable(true)))
            })
            .children(t.diffs.iter().map(|df| diff_view(df, rel(&df.path), &p)))
            .when(!t.images.is_empty(), |d| d.child(h_flex().p(z(10.)).gap(z(8.)).flex_wrap().children(t.images.iter().map(|im| self.thumb(im, 320., &p)))));
        v_flex()
            .w_full()
            .child(header)
            // Indent through a wrapper: a margin on a full-width card would push it past the column.
            .when(has_body, |d| d.child(reveal(eid("toolc", k), open, div().w_full().min_w_0().pl(z(22.)).child(body))))
            .into_any_element()
    }

    /// The plan card with a progress ring like Antigravity's, steps like Claude's task list.
    fn plan(&self, k: u64, steps: &[Step], p: &Pal) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let done = steps.iter().filter(|s| s.status == StepStatus::Done).count();
        let total = steps.len().max(1);
        let (from, to) = (done.saturating_sub(1) as f32 / total as f32, done as f32 / total as f32);
        v_flex()
            .gap(z(4.))
            .p(z(14.))
            .rounded(z(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.card)
            .child(
                h_flex()
                    .gap(z(8.))
                    .text_size(z(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(bx!("list-check"), 15., p.muted))
                    .child(i.t("plan"))
                    .child(div().flex_1())
                    .child(div().text_color(p.subtle).font_weight(FontWeight::NORMAL).child(i.ta("steps", &[("done", done.into()), ("total", steps.len().into())]))),
            )
            .child(
                div().h(z(3.)).my(z(4.)).w_full().rounded_full().bg(p.fill).child(div().h_full().rounded_full().bg(p.green).with_animation(
                    eid("planbar", k * 100 + done as u64),
                    Animation::new(Duration::from_millis(500)).with_easing(ease_out_quint()),
                    move |el, v| el.w(relative(from + (to - from) * v)),
                )),
            )
            .children(steps.iter().enumerate().map(|(n, st)| {
                let marker: AnyElement = match st.status {
                    StepStatus::Done => icon(bx!("check-circle"), 15., p.green).into_any_element(),
                    StepStatus::Running => ispinner(eid("stepsp", k * 100 + n as u64), 15., p.muted).into_any_element(),
                    StepStatus::Pending => div().size(z(13.)).m(z(1.)).rounded_full().border_1().border_color(p.subtle).into_any_element(),
                };
                h_flex()
                    .gap(z(10.))
                    .h(z(26.))
                    .text_size(z(14.))
                    .child(div().w(z(15.)).flex().justify_center().child(marker))
                    .child(div().when(st.status == StepStatus::Done, |d| d.line_through().text_color(p.subtle)).when(st.status == StepStatus::Running, |d| d.font_weight(FontWeight::MEDIUM)).child(st.content.clone()))
            }))
            .into_any_element()
    }

    fn permission(&self, sid: u64, idx: usize, perm: &Permission, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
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
                .child(icon(bx!("shield-quarter"), 13., p.subtle))
                .child(div().min_w_0().truncate().child(format!("{a} · {}", one_line(&perm.title.replace(&base, "")))))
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
                    .child(icon(bx!("shield-quarter"), 16., p.amber))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(i.t("permission")))
                    .child(div().min_w_0().truncate().text_color(p.muted).child(one_line(&perm.title.replace(&base, "")))),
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
                .child(icon(bx!("chat"), 13., p.subtle))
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
                (true, true) => d.border_color(p.acc).bg(p.acc).child(icon(bx!("check"), 12., gpui::white())),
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
                .child(caret("askprev", bx!("chevron-left"), page.saturating_sub(1), page == 0, i.t("ask-prev-q")))
                .child(i.ta("ask-of", &[("position", (page + 1).into()), ("count", total.into())]))
                .child(caret("asknext", bx!("chevron-right"), page + 1, last, i.t("ask-next-q")))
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
                        d.child(Button::new(eid("askx", k)).ghost().xsmall().icon(Icon::empty().path(bx!("x"))).tooltip(i.t("ask-dismiss")).on_click(cx.listener(move |this, _, _, cx| this.answer_permission(sid, idx, o, cx))))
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

    fn artifact_card(&self, s: &Session, id: &str, version: u32, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let Some(a) = s.t.artifact(id, Some(version)) else { return div().into_any_element() };
        let i = &self.i18n;
        let p = *p;
        let (sid, id2) = (s.id, id.to_string());
        let open = self.artifact_open.as_ref().is_some_and(|(o, oid, _)| *o == sid && oid == id);
        h_flex()
            .id(SharedString::from(format!("art-{sid}-{id}-{version}")))
            .w(z(360.))
            .p(z(12.))
            .gap(z(12.))
            .rounded(z(12.))
            .border_1()
            .border_color(if open { p.acc } else { p.border })
            .bg(p.card)
            .cursor_pointer()
            .hover(move |st| st.border_color(p.subtle))
            .child(div().size(z(36.)).flex_none().rounded(z(8.)).bg(p.fill).flex().items_center().justify_center().child(icon(artifact_icon(&a.kind), 18., p.muted)))
            .child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .child(div().truncate().text_size(z(15.)).font_weight(FontWeight::MEDIUM).child(a.title.clone()))
                    .child(div().text_size(z(13.)).text_color(p.subtle).child(format!("{} · v{}", i.t(&format!("art-{}", a.kind)), a.version))),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.artifact_open = Some((sid, id2.clone(), Some(version)));
                this.inspector_open = true;
                cx.notify();
            }))
            .into_any_element()
    }

    /// The open artifact, in place of the Overview.
    fn artifact_panel(&self, p: &Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (sid, id, version) = self.artifact_open.clone()?;
        let s = self.sessions.iter().find(|s| s.id == sid)?;
        let a = s.t.artifact(&id, version)?.clone();
        let versions: Vec<u32> = s.t.artifacts.iter().filter(|x| x.id == id).map(|x| x.version).collect();
        let i = &self.i18n;
        let p = *p;
        let mono = cx.theme().mono_font_family.clone();
        let body: AnyElement = match a.kind.as_str() {
            "chart" => moe_core::parse_chart(&a.content).map_or_else(|| div().text_color(p.red).child(i.t("art-bad-chart")).into_any_element(), |c| chart_view(&c, 9_999, &p)),
            "svg" => svg_view(&a.content, 520.),
            "mermaid" => mermaid_view(&a.content, &p, mono.clone()),
            "diff" => v_flex()
                .font_family(mono.clone())
                .text_size(z(13.))
                .children(a.content.lines().map(|l| {
                    let c = if l.starts_with('+') && !l.starts_with("+++") { Some(p.green) } else if l.starts_with('-') && !l.starts_with("---") { Some(p.red) } else { None };
                    div().px(z(8.)).when_some(c, |d, c| d.text_color(c).bg(c.opacity(0.08))).child(l.to_string())
                }))
                .into_any_element(),
            "code" | "html" => div().font_family(mono.clone()).text_size(z(13.)).child(a.content.clone()).into_any_element(),
            _ => TextView::markdown("art-md", a.content.clone()).selectable(true).into_any_element(),
        };
        let (cid, copy_text) = (a.id.clone(), a.content.clone());
        let html = (a.kind == "html" || a.kind == "svg").then(|| (a.content.clone(), a.kind.clone()));
        Some(
            v_flex()
                .w(z(ARTIFACT_W))
                .h_full()
                .flex_none()
                .bg(p.content)
                .border_l_1()
                .border_color(p.line)
                .child(
                    h_flex()
                        .h(z(48.))
                        .px(z(16.))
                        .gap(z(8.))
                        .border_b_1()
                        .border_color(p.line)
                        .child(icon(artifact_icon(&a.kind), 16., p.muted))
                        .child(div().flex_1().min_w_0().truncate().text_size(z(15.)).font_weight(FontWeight::MEDIUM).child(a.title.clone()))
                        .children(versions.into_iter().map(|v| {
                            let on = v == a.version;
                            let cid = cid.clone();
                            div()
                                .id(SharedString::from(format!("ver-{v}")))
                                .px(z(6.))
                                .rounded(z(6.))
                                .text_size(z(12.))
                                .cursor_pointer()
                                .when(on, |d| d.bg(p.sel))
                                .text_color(if on { p.text } else { p.subtle })
                                .child(format!("v{v}"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.artifact_open = Some((sid, cid.clone(), Some(v)));
                                    cx.notify();
                                }))
                        }))
                        .when_some(html, |d, (content, kind)| {
                            d.child(Button::new("art-browser").ghost().small().icon(Icon::empty().path(bx!("globe"))).tooltip(i.t("art-open-browser")).on_click(move |_, _, _| open_in_browser(&content, &kind)))
                        })
                        .child(Button::new("art-copy").ghost().small().icon(Icon::empty().path(bx!("copy"))).tooltip(i.t("act-copy-content")).on_click(cx.listener(move |_, _, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()));
                        })))
                        .child(Button::new("art-close").ghost().small().icon(Icon::empty().path(bx!("x"))).on_click(cx.listener(|this, _, _, cx| {
                            this.artifact_open = None;
                            cx.notify();
                        }))),
                )
                .child(div().id("art-body").flex_1().min_h_0().overflow_y_scroll().p(z(20.)).text_size(z(15.)).child(body))
                .with_animation(SharedString::from(format!("art-in-{sid}-{id}")), Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()), |el, v| el.opacity(v))
                .into_any_element(),
        )
    }

    // ---- bottom: plugin bands + composer -----------------------------------

    /// Bands plugins drew (chips, buttons, metrics, notice), above the composer.
    /// The agent's plugin band, drawn from the tree Claude Code's engine renders for
    /// Claude Desktop (Box / Text / Button / Svg); presses go back by handle.
    fn agent_band(&self, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let Some(tree) = self.cur().and_then(|s| s.t.above_prompt.clone()) else { return div().into_any_element() };
        let mut n = 0;
        let Some(body) = self.ui_node(&tree, &mut n, p, cx) else { return div().into_any_element() };
        div()
            .w_full()
            .max_w(z(COLUMN + 2. * GUTTER))
            .mx_auto()
            .px(z(GUTTER))
            .pb(z(6.))
            // Desktop: body 0.875rem, at most 11 lines + 40px tall, scrolling past that.
            .child(div().id("agent-band").rounded(z(14.)).bg(p.fill).px(z(10.)).py(z(10.)).max_h(z(11. * 20. + 40.)).overflow_y_scroll().text_size(z(14.)).text_color(p.text).child(body))
            .into_any_element()
    }

    /// Claude Desktop's note layout (band-layout.js m_/s_/o_): a row of texts then buttons, or a
    /// column ending in a row of buttons, becomes copy that wraps plus an actions group (gap-sm,
    /// wrapping under the copy when narrow). role=dismiss leaves the actions as the × at the
    /// right; for the you-should-know plugin (Desktop's keepsButtonsInView) dimColor buttons go
    /// into a ⋯ menu and the first word run becomes the title line above text-secondary copy.
    fn ui_note(&self, node: &serde_json::Value, n: &mut u64, p: &Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        use serde_json::Value;
        let (column, copy, btns) = note_split(node)?;
        let keeps = btns.iter().any(|b| b["press"]["plugin"].as_str().is_some_and(|s| s.contains("you-should-know")));
        let dismiss = btns.iter().find(|b| b["props"]["role"] == "dismiss");
        let (more, acts): (Vec<&Value>, Vec<&Value>) = btns.iter().filter(|b| b["props"]["role"] != "dismiss").partition(|b| keeps && b["props"]["dimColor"] == true);

        let gap = z(8.); // --cds-gap-sm
        let mut actions = h_flex().flex_none().flex_wrap().items_center().gap(gap).max_w_full().children(acts.iter().filter_map(|b| self.ui_node(b, n, p, cx)));
        if !more.is_empty() {
            *n += 1;
            let entity = cx.entity();
            let items: Vec<(String, String, u64)> = more.iter().filter_map(|b| Some((ui_text(b), b["press"]["plugin"].as_str()?.to_string(), b["press"]["handle"].as_u64()?))).collect();
            actions = actions.child(Button::new(eid("agent-more", *n)).ghost().xsmall().icon(Icon::empty().path(bx!("dots-horizontal-rounded"))).tooltip(self.i18n.t("band-more")).dropdown_menu(move |mut menu, _, _| {
                for (label, plugin, h) in &items {
                    let (e, plugin, h) = (entity.clone(), plugin.clone(), *h);
                    menu = menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, cx| e.read(cx).agent_ui_press(&plugin, h)));
                }
                menu
            }));
        }

        let titled = (keeps && column).then(|| note_title(copy[0])).flatten();

        let inner = if column {
            let mut body = v_flex().flex_1().min_w_0().gap(gap);
            let from = if let Some((title, rest)) = &titled {
                let line = div().w_full().min_w_0().text_color(p.muted).child(ui_paragraph(&[rest], p));
                body = body.child(div().whitespace_nowrap().text_color(p.text).child(title.clone())).child(line);
                1
            } else {
                0
            };
            body.children(copy[from..].iter().map(|c| ui_paragraph(&[c], p))).child(actions).into_any_element()
        } else {
            // shortcut: the actions always sit under the copy; Desktop keeps them beside a short one.
            v_flex().flex_1().min_w_0().gap(gap).child(ui_paragraph(&copy, p)).child(actions).into_any_element()
        };
        Some(match dismiss {
            Some(x) => h_flex().w_full().items_start().gap(z(5.)).child(inner).child(div().flex_none().ml(z(5.)).children(self.ui_node(x, n, p, cx))).into_any_element(),
            None => inner,
        })
    }

    fn ui_node(&self, node: &serde_json::Value, n: &mut u64, p: &Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(s) = node.as_str() {
            return Some(div().child(s.to_string()).into_any_element());
        }
        let props = &node["props"];
        let kids = |me: &Self, n: &mut u64, cx: &mut Context<Self>| -> Vec<AnyElement> { node["children"].as_array().into_iter().flatten().filter_map(|c| me.ui_node(c, n, p, cx)).collect() };
        let tone = |c: &serde_json::Value| ui_tone(c, p);
        if node["type"] == "Box"
            && let Some(note) = self.ui_note(node, n, p, cx)
        {
            return Some(note);
        }
        let el = match node["type"].as_str()? {
            "engine" => return None,
            "Box" => {
                let row = props["flexDirection"] != "column";
                // A row of only texts is one line of copy: one paragraph that wraps (GPUI never
                // shrinks a text item below its one-line width, so separate items overflowed).
                let texts: Vec<&serde_json::Value> = node["children"].as_array().into_iter().flatten().filter(|v| solid(v)).collect();
                if row && !texts.is_empty() && texts.iter().all(|v| v.is_string() || (v["type"] == "Text" && v["props"]["wrap"] != "truncate-end")) {
                    return Some(ui_paragraph(&texts, p));
                }
                let gap = z(props["gap"].as_f64().unwrap_or(0.) as f32 * 6.);
                let d = if row { h_flex().gap(gap) } else { v_flex().gap(gap) };
                d.when(props["flexGrow"].as_f64().unwrap_or(0.) > 0., |d| d.flex_1())
                    .when(props["alignItems"] == "center", |d| d.items_center())
                    .children(kids(self, n, cx))
                    .into_any_element()
            }
            "Text" => {
                // Unset colour inherits, as nested Text does in Ink (the note copy is text-secondary).
                let color = tone(&props["color"]).or((props["dimColor"] == true).then_some(p.subtle));
                // Desktop's copyLine: wraps, truncates only when the plugin asks for truncate-end.
                let d = if props["wrap"] == "truncate-end" {
                    h_flex().min_w_0().truncate().children(kids(self, n, cx))
                } else {
                    // Desktop's copyLine wraps; one paragraph so nested runs flow inline too.
                    return Some(div().w_full().min_w_0().when_some(color, Styled::text_color).child(ui_paragraph(&[node], p)).into_any_element());
                };
                d.when_some(color, Styled::text_color).when(props["bold"] == true, |d| d.font_weight(FontWeight::SEMIBOLD)).into_any_element()
            }
            "Button" if props["role"] == "dismiss" => {
                *n += 1;
                let (plugin, handle) = (node["press"]["plugin"].as_str().unwrap_or_default().to_string(), node["press"]["handle"].as_u64());
                Button::new(eid("agent-x", *n))
                    .ghost()
                    .xsmall()
                    .icon(Icon::empty().path(bx!("x")))
                    .tooltip(ui_text(node))
                    .when_some(handle, |b, h| b.on_click(cx.listener(move |this, _, _, _| this.agent_ui_press(&plugin, h))))
                    .into_any_element()
            }
            "Button" => {
                *n += 1;
                let primary = props["variant"] == "primary";
                let (plugin, handle) = (node["press"]["plugin"].as_str().unwrap_or_default().to_string(), node["press"]["handle"].as_u64());
                let content: Vec<AnyElement> = match props["label"].as_str() {
                    Some(l) if node["children"].as_array().is_none_or(Vec::is_empty) => vec![div().child(l.to_string()).into_any_element()],
                    _ => kids(self, n, cx),
                };
                let color = if primary { p.content } else if props["dimColor"] == true { p.subtle } else { p.text };
                let p2 = *p;
                h_flex()
                    .id(eid("agent-btn", *n))
                    .gap(z(4.))
                    .px(z(10.)) // --cds-pad-md
                    .py(z(4.))
                    .rounded(z(7.)) // --cds-radius
                    .text_color(color)
                    .when(primary, |d| d.bg(p.text))
                    .when(!primary, |d| d.hover(move |st| st.bg(p2.hover).text_color(p2.text)))
                    .when_some(handle, |d, h| d.cursor_pointer().on_click(cx.listener(move |this, _, _, _| this.agent_ui_press(&plugin, h))))
                    .children(content)
                    .into_any_element()
            }
            "Svg" => {
                let src = svg_for_theme(props["source"].as_str()?, p.dark);
                let num = |k: &str| src.split(&format!(" {k}=\"")).nth(1).and_then(|r| r.split('"').next()).and_then(|v| v.parse::<f32>().ok());
                let (w, h) = (num("width").unwrap_or(720.), num("height").unwrap_or(64.));
                let image = std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, src.into_bytes()));
                img(image).w_full().max_w(z(w)).h(z(h)).object_fit(ObjectFit::Contain).into_any_element()
            }
            _ => v_flex().children(kids(self, n, cx)).into_any_element(),
        };
        Some(el)
    }

    fn bands(&self, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let bands: Vec<((String, String), moe_plugins::wit_ui::Band)> = self.plugins.shared.lock().unwrap().bands.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        if bands.is_empty() {
            return div().into_any_element();
        }
        let p = *p;
        let mono = cx.theme().mono_font_family.clone();
        let click = |plugin: String, action: String, id: String, cx: &mut Context<Self>| {
            div().id(SharedString::from(id)).cursor_pointer().on_click(cx.listener(move |this, _, _, _| this.plugin_action(&plugin, action.clone())))
        };
        v_flex()
            .w_full()
            .max_w(z(COLUMN + 2. * GUTTER))
            .mx_auto()
            .px(z(GUTTER))
            .gap(z(6.))
            .children(bands.into_iter().map(|((plugin, id), b)| {
                let mut top = h_flex().flex_wrap().gap(z(10.)).font_family(mono.clone()).text_size(z(12.5));
                for (n, c) in b.chips.iter().enumerate() {
                    let el = click(plugin.clone(), c.action.clone(), format!("{plugin}-{id}-chip-{n}"), cx);
                    top = top.child(el.when(c.on, |d| d.text_color(p.acc).font_weight(FontWeight::BOLD).child(format!("[ {} ]", c.label))).when(!c.on, |d| d.text_color(p.subtle).child(c.label.clone())));
                }
                top = top.child(div().flex_1());
                for (n, bt) in b.buttons.iter().enumerate() {
                    let el = click(plugin.clone(), bt.action.clone(), format!("{plugin}-{id}-btn-{n}"), cx);
                    top = top.child(el.text_color(p.muted).hover(move |st| st.text_color(p.text)).child(bt.label.clone()));
                }
                let has_top = !b.chips.is_empty() || !b.buttons.is_empty();
                v_flex()
                    .px(z(12.))
                    .py(z(8.))
                    .rounded(z(12.))
                    .bg(p.code_bg)
                    .gap(z(6.))
                    .when(has_top, |d| d.child(top))
                    .when(!b.metrics.is_empty(), |d| {
                        d.child(h_flex().items_start().font_family(mono.clone()).text_size(z(12.)).children(b.metrics.iter().map(|m| {
                            v_flex()
                                .flex_1()
                                .child(div().text_color(p.subtle).child(m.label.clone()))
                                .child(div().child(m.value.clone()))
                                .when_some(m.sub.clone(), |d, s| d.child(div().text_color(p.subtle).child(s)))
                        })))
                    })
                    .when_some(b.notice.clone(), |d, n| {
                        let mut row = h_flex().gap(z(10.)).text_size(z(12.5)).child(div().text_color(p.acc).child("✦")).child(div().flex_1().child(n.text));
                        for (k, bt) in n.buttons.iter().enumerate() {
                            let el = click(plugin.clone(), bt.action.clone(), format!("{plugin}-{id}-n-{k}"), cx);
                            row = row.child(el.text_color(p.muted).hover(move |st| st.text_color(p.text)).child(bt.label.clone()));
                        }
                        d.child(row)
                    })
                    .with_animation(SharedString::from(format!("band-{plugin}-{id}")), Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()), |el, v| el.opacity(v))
            }))
            .into_any_element()
    }

    /// The model picker: agent (before the session starts), model and effort in one menu.
    fn model_picker(&self, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let i = &self.i18n;
        let entity = cx.entity();
        let (agent, models, model, effort, locked) = match self.cur() {
            Some(s) => (s.agent, s.models.clone(), s.model.clone(), s.effort.clone(), true),
            None => (self.agent, crate::session::default_models(self.agent), self.new_model.clone(), self.new_effort.clone(), false),
        };
        let current = model.as_ref().and_then(|id| models.iter().find(|m| &m.id == id)).or(models.first()).cloned();
        // Claude shows "Opus 5.5 Alto": the model, then the effort; the agent only in the menu.
        let model_name = current.as_ref().map_or_else(|| agent.name().to_string(), |m| m.name.clone());
        let label = match &effort {
            Some(e) => format!("{model_name}  {}", i.t(&format!("effort-{e}"))),
            None => model_name,
        };
        let _ = p;
        let (agents_t, model_t, effort_t) = (i.t("pick-agent"), i.t("pick-model"), i.t("pick-effort"));
        let effort_names: std::collections::HashMap<String, String> = ["low", "medium", "high", "xhigh", "max", "minimal", "none"].iter().map(|e| ((*e).to_string(), i.t(&format!("effort-{e}")))).collect();
        let _ = p;
        Button::new("model-picker").ghost().small().label(label).dropdown_menu(move |menu, _, _| {
            let mut menu = menu.min_w(z(220.));
            if !locked {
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
            menu
        })
    }

    fn composer(&self, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let running = self.cur().is_some_and(|s| s.running);
        let empty = self.composer.read(cx).value().trim().is_empty() && self.attachments.is_empty();
        let send = div()
            .id("send")
            .size(z(32.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(running || !empty, |d| d.bg(p.text))
            .child(icon(if running { bx!("stop") } else { bx!("up-arrow-alt") }, 18., if running || !empty { p.card } else { p.subtle }))
            .on_click(cx.listener(move |this, _, window, cx| if running { this.stop(cx) } else { this.submit(window, cx) }))
            .with_animation(eid("send-morph", u64::from(running) * 2 + u64::from(empty)), Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()), |el, v| el.opacity(0.5 + 0.5 * v));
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
                            .child(icon(bx!("x"), 13., p.card))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if n < this.attachments.len() {
                                    this.attachments.remove(n);
                                }
                                cx.notify();
                            })),
                    )
                    .with_animation(eid("att", n as u64), Animation::new(Duration::from_millis(240)).with_easing(ease_out_quint()), |el, v| el.opacity(v)),
            );
        }
        // "/" lists commands: Moe's own first, then the agent's, filtered by what is typed.
        let typed = self.composer.read(cx).value().to_string();
        let slash = (typed.starts_with('/') && !typed.contains(' ')).then(|| {
            let q = typed.trim_start_matches('/').to_lowercase();
            let mut cmds: Vec<(String, String)> = vec![("clear".into(), i.t("cmd-clear"))];
            if let Some(s) = self.cur() {
                cmds.extend(s.t.commands.iter().filter(|c| c.as_str() != "clear").map(|c| (c.clone(), String::new())));
            }
            cmds.retain(|(c, _)| c.to_lowercase().starts_with(&q) || (!q.is_empty() && c.to_lowercase().contains(&q)));
            cmds.truncate(8);
            cmds
        });
        let slash_list = slash.filter(|c| !c.is_empty()).map(|cmds| {
            let mut list = v_flex().mb(z(6.)).p(z(4.)).rounded(z(12.)).border_1().border_color(p.border).bg(p.card).shadow(p.card_shadow());
            for (n, (name, desc)) in cmds.into_iter().enumerate() {
                let fill = if name == "clear" { "/clear".to_string() } else { format!("/{name} ") };
                list = list.child(
                    h_flex()
                        .id(eid("slash", n as u64))
                        .gap(z(10.))
                        .px(z(10.))
                        .py(z(6.))
                        .rounded(z(8.))
                        .cursor_pointer()
                        .hover(move |st| st.bg(p.hover))
                        .child(div().text_size(z(14.)).text_color(p.text).child(format!("/{name}")))
                        .child(div().min_w_0().truncate().text_size(z(13.)).text_color(p.subtle).child(desc))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let v = fill.clone();
                            this.composer.update(cx, |s, cx| {
                                s.set_value(v, window, cx);
                                s.focus(window, cx);
                            });
                        })),
                );
            }
            list
        });
        // Messages waiting for the turn to end, each removable.
        let queued: Vec<String> = self.cur().map(|s| s.queued.iter().map(|(t, im)| if im.is_empty() { t.clone() } else { format!("[{} img] {t}", im.len()) }).collect()).unwrap_or_default();
        let queue = (!queued.is_empty()).then(|| {
            v_flex().mb(z(6.)).gap(z(4.)).children(queued.into_iter().enumerate().map(|(n, t)| {
                h_flex()
                    .gap(z(8.))
                    .px(z(12.))
                    .py(z(6.))
                    .rounded(z(10.))
                    .border_1()
                    .border_color(p.border)
                    .text_size(z(13.5))
                    .child(icon(bx!("time"), 13., p.subtle))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.muted).child(t.lines().next().unwrap_or_default().to_string()))
                    .child(div().id(eid("unq", n as u64)).cursor_pointer().child(icon(bx!("x"), 13., p.subtle)).on_click(cx.listener(move |this, _, _, cx| this.unqueue(n, cx))))
            }))
        });
        // Claude's composer: 14 px radius, 1 px ring, soft shadow, 32 px controls.
        div()
            .w_full()
            .max_w(z(COLUMN + 2. * GUTTER))
            .mx_auto()
            .px(z(GUTTER))
            .pt(z(8.))
            .pb(z(10.))
            .when_some(slash_list, |d, l| d.child(l))
            .children(queue)
            .child(
                v_flex()
                    .id("composer")
                    .rounded(z(14.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.card)
                    .shadow(p.card_shadow())
                    // Claude's Code composer is one row while short: + · text · send, 6/8 px in.
                    .py(z(6.))
                    .px(z(8.))
                    .gap(z(6.))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.attach_paths(paths.paths(), cx)))
                    .capture_action(cx.listener(|this, _: &input::Paste, _, cx| {
                        if this.paste_image(cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .when(!self.attachments.is_empty(), |d| d.child(atts))
                    .child(
                        h_flex()
                            .items_end()
                            .gap(z(4.))
                            .child(row_box().child(Button::new("attach").ghost().icon(Icon::empty().path(bx!("plus"))).tooltip(i.t("attach")).on_click(cx.listener(|this, _, _, cx| this.pick_images(cx)))))
                            .child(div().flex_1().min_w_0().text_size(z(15.)).child(Textarea::new(&self.composer).appearance(false)))
                            .child(row_box().child(send)),
                    ),
            )
            // Under the box, right-aligned like Claude: model + effort, permission mode, context ring.
            .child(
                h_flex()
                    .pt(z(8.))
                    .gap(z(6.))
                    .justify_end()
                    .text_size(z(14.))
                    .child(self.model_picker(&p, cx))
                    .child(self.mode_picker(&p, cx))
                    .child(context_ring(self.cur().map_or(0., |s| if s.t.usage.ctx_size > 0 { s.t.usage.ctx_used as f32 / s.t.usage.ctx_size as f32 } else { 0. }), &p)),
            )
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
            menu
        })
    }

    /// Startup screen while plugins compile/load.
    fn splash(&self, p: &Pal) -> AnyElement {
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

/// Expanded content at its full height, fading and sliding in as it opens. A measured
/// height reveal clipped text that grew after it was measured (streamed, selectable).
fn reveal(id: ElementId, open: bool, content: impl IntoElement) -> AnyElement {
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

/// A box as tall as one composer row (gpui-component's 1.25rem line + 6 px above and below),
/// so + and send stay centered on the first line and pinned to the bottom as it grows.
fn row_box() -> gpui::Div {
    div().h(z(20.) + gpui::px(12.)).flex().items_center()
}

/// Claude Code's working glyph: ·✢✳✶✻✽ and back, 120 ms a frame.
fn glyph_n(id: &'static str, n: u64, color: Hsla) -> impl IntoElement {
    thinking_glyph(eid(id, n), color)
}

pub(crate) fn glyph(id: &'static str, color: Hsla) -> impl IntoElement {
    thinking_glyph(ElementId::Name(id.into()), color)
}

fn thinking_glyph(id: ElementId, color: Hsla) -> impl IntoElement {
    const FRAMES: [&str; 10] = ["·", "✢", "✳", "✶", "✻", "✽", "✻", "✶", "✳", "✢"];
    div().w(z(14.)).flex().justify_center().text_color(color).font_weight(FontWeight::BOLD).with_animation(id, Animation::new(Duration::from_millis(1200)).repeat(), |el, v| {
        let f = ((v * FRAMES.len() as f32) as usize).min(FRAMES.len() - 1);
        el.child(FRAMES[f])
    })
}

/// A small progress ring for context use (Claude's indicator right of the composer).
fn context_ring(pct: f32, p: &Pal) -> AnyElement {
    let pct = pct.clamp(0., 1.);
    let len = 2. * std::f32::consts::PI * 7.;
    let hex = |h: Hsla| {
        let c = gpui::Rgba::from(h);
        format!("#{:02x}{:02x}{:02x}", (c.r * 255.) as u8, (c.g * 255.) as u8, (c.b * 255.) as u8)
    };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40" viewBox="0 0 20 20"><circle cx="10" cy="10" r="7" fill="none" stroke="{}" stroke-opacity="0.18" stroke-width="2.4"/><circle cx="10" cy="10" r="7" fill="none" stroke="{}" stroke-width="2.4" stroke-linecap="round" stroke-dasharray="{:.2} {:.2}" transform="rotate(-90 10 10)"/></svg>"##,
        hex(p.text),
        hex(p.acc),
        (len * pct).max(0.5),
        len
    );
    let image = std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, svg.into_bytes()));
    div().size(z(28.)).flex().items_center().justify_center().child(img(image).size(z(18.))).into_any_element()
}

/// "Ran 2 commands, read calc.py, Used backboard" for a settled group of steps.
/// A tool's one-line text; an MCP call reads like Claude's: "Used backboard: list tasks".
fn tool_text(i: &moe_i18n::I18n, t: &Tool, base: &str) -> String {
    let title = one_line(&t.title.replace(base, ""));
    if t.server.is_none() {
        return title;
    }
    let key = match t.status {
        ToolStatus::Done => "mcp-used",
        ToolStatus::Failed => "mcp-use-failed",
        ToolStatus::Pending | ToolStatus::Running => "mcp-using",
    };
    i.ta(key, &[("label", title.into())])
}

fn steps_summary(i: &moe_i18n::I18n, tools: &[&Tool], base: &str) -> String {
    let name = |t: &Tool| {
        let s = t.title.replace(base, "");
        let s = s.split_once(' ').map_or(s.as_str(), |(_, r)| r).to_string();
        s.rsplit('/').next().unwrap_or(&s).to_string()
    };
    let mut parts: Vec<String> = vec![];
    let ran = tools.iter().filter(|t| t.kind == "execute").count();
    if ran > 0 {
        parts.push(i.ta("sum-ran", &[("n", ran.into())]));
    }
    let list = |kind: &str| tools.iter().filter(|t| t.kind == kind).map(|t| name(t)).collect::<Vec<_>>();
    for (kind, key) in [("read", "sum-read"), ("edit", "sum-edited")] {
        let v = list(kind);
        if !v.is_empty() {
            let shown = if v.len() > 2 { format!("{}, {} +{}", v[0], v[1], v.len() - 2) } else { v.join(", ") };
            parts.push(i.ta(key, &[("files", shown.into())]));
        }
    }
    if tools.iter().any(|t| t.kind == "search") {
        parts.push(i.t("sum-searched"));
    }
    if tools.iter().any(|t| t.kind == "fetch") {
        parts.push(i.t("sum-fetched"));
    }
    if tools.iter().any(|t| t.title.contains("ToolSearch")) {
        parts.push(i.t("sum-tools"));
    }
    let mut servers: Vec<String> = tools.iter().filter_map(|t| t.server.clone()).collect();
    servers.dedup();
    for s in servers {
        parts.push(i.ta("sum-used", &[("name", s.into())]));
    }
    let other = tools.iter().filter(|t| t.kind == "other" && t.server.is_none() && !t.title.contains("ToolSearch")).count();
    if other > 0 {
        parts.push(i.ta("sum-other", &[("n", other.into())]));
    }
    let mut s = parts.join(", ");
    if let Some(f) = s.get(..1) {
        s = f.to_uppercase() + &s[1..];
    }
    s
}

fn artifact_icon(kind: &str) -> &'static str {
    match kind {
        "chart" => bx!("data"),
        "svg" | "mermaid" => bx!("sitemap"),
        "diff" => bx!("git-merge"),
        "code" | "html" => bx!("terminal"),
        _ => bx!("file"),
    }
}

/// Native chart (gpui-component plots): bar, line, area or pie.
fn chart_view(c: &ChartSpec, key: u64, p: &Pal) -> AnyElement {
    use gpui_component::chart::{AreaChart, BarChart, LineChart, PieChart};
    let data = c.points.clone();
    let palette = [p.acc, p.green, p.amber, p.red, gpui::hsla(0.6, 0.55, 0.55, 1.), gpui::hsla(0.75, 0.45, 0.6, 1.)];
    let acc = p.acc;
    let chart: AnyElement = match c.kind {
        ChartKind::Bar => BarChart::new(data).band(|d: &(String, f64)| d.0.clone()).value(|d| d.1).fill(move |_, _, _, _| acc).id(eid("chart", key)).into_any_element(),
        ChartKind::Line => LineChart::new(data).x(|d: &(String, f64)| d.0.clone()).y(|d| d.1).stroke(acc).id(eid("chart", key)).into_any_element(),
        ChartKind::Area => AreaChart::new(data).x(|d: &(String, f64)| d.0.clone()).y(|d| d.1).into_any_element(),
        ChartKind::Pie => {
            let labels: Vec<String> = c.points.iter().map(|x| x.0.clone()).collect();
            PieChart::new(data)
                .value(|d: &(String, f64)| d.1 as f32)
                .color(move |d: &(String, f64)| palette[labels.iter().position(|l| *l == d.0).unwrap_or(0) % palette.len()])
                .label(|d: &(String, f64)| SharedString::from(d.0.clone()))
                .into_any_element()
        }
    };
    v_flex()
        .w_full()
        .gap(z(8.))
        .p(z(14.))
        .rounded(z(12.))
        .border_1()
        .border_color(p.border)
        .bg(p.card)
        .when_some(c.title.clone(), |d, t| d.child(div().text_size(z(14.)).font_weight(FontWeight::MEDIUM).child(t)))
        .child(div().w_full().h(z(240.)).child(chart))
        .into_any_element()
}

/// An SVG drawn as an image (no scripts: GPUI rasterizes it).
/// Keeps a mod SVG's `prefers-color-scheme: dark` rules only in dark mode (resvg ignores media queries).
fn svg_for_theme(src: &str, dark: bool) -> String {
    const KEY: &str = "@media (prefers-color-scheme:dark){";
    let Some(i) = src.find(KEY) else { return src.to_string() };
    let start = i + KEY.len();
    let mut depth = 1;
    let Some(end) = src[start..].char_indices().find_map(|(j, ch)| {
        match ch {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(start + j)
    }) else {
        return src.to_string();
    };
    format!("{}{}{}", &src[..i], if dark { &src[start..end] } else { "" }, &src[end + 1..])
}

#[cfg(test)]
mod tests {
    #[test]
    fn svg_dark_rules_only_in_dark() {
        let s = "<style>.v{fill:#000}@media (prefers-color-scheme:dark){.v{fill:#fff}.d{stroke:#fff}}</style>";
        assert_eq!(super::svg_for_theme(s, false), "<style>.v{fill:#000}</style>");
        assert_eq!(super::svg_for_theme(s, true), "<style>.v{fill:#000}.v{fill:#fff}.d{stroke:#fff}</style>");
    }
}

fn svg_view(src: &str, max: f32) -> AnyElement {
    let image = std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, src.as_bytes().to_vec()));
    img(image).max_w(z(max)).max_h(z(max)).object_fit(ObjectFit::Contain).into_any_element()
}

/// Mermaid source, shown as code (native rendering is not there yet; the browser button draws it).
fn mermaid_view(src: &str, p: &Pal, mono: SharedString) -> AnyElement {
    v_flex()
        .w_full()
        .rounded(z(8.))
        .border_1()
        .border_color(p.border)
        .child(div().px(z(12.)).py(z(6.)).border_b_1().border_color(p.line).text_size(z(12.)).text_color(p.subtle).child("mermaid"))
        .child(div().px(z(12.)).py(z(10.)).font_family(mono).text_size(z(13.)).text_color(p.muted).child(src.to_string()))
        .into_any_element()
}

/// HTML/SVG artifacts open in the default browser from a temp file (the browser sandboxes them).
fn open_in_browser(content: &str, kind: &str) {
    let dir = std::env::temp_dir().join("moe-artifacts");
    let path = dir.join(format!("{:x}.{}", content.len() ^ content.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize)), if kind == "svg" { "svg" } else { "html" }));
    let r = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, content));
    match r {
        Ok(()) => drop(std::process::Command::new("open").arg(&path).spawn()),
        Err(e) => tracing::warn!(error = %e, "artifact not written"),
    }
}

fn diff_view(df: &Diff, path: String, p: &Pal) -> impl IntoElement {
    let old: Vec<&str> = df.old.as_deref().unwrap_or("").lines().collect();
    let new: Vec<&str> = df.new.lines().collect();
    let removed: Vec<String> = old.iter().filter(|l| !new.contains(l)).take(40).map(|l| format!("- {l}")).collect();
    let added: Vec<String> = new.iter().filter(|l| !old.contains(l)).take(60).map(|l| format!("+ {l}")).collect();
    let p = *p;
    v_flex()
        .border_t_1()
        .border_color(p.line)
        .child(div().px(z(12.)).py(z(6.)).text_color(p.subtle).child(path))
        .children(removed.into_iter().map(move |l| div().px(z(12.)).bg(p.red.opacity(0.10)).text_color(p.red).child(l)))
        .children(added.into_iter().map(move |l| div().px(z(12.)).bg(p.green.opacity(0.10)).text_color(p.green).child(l)))
}

impl Render for Moe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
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
        let chat = match &board {
            Some(project) => self.board_view(project, &p, cx),
            None => self.chat(&p, cx),
        };
        // The chat column is the session's main tile; panes open beside it (crate::tiles).
        let chat_col = v_flex().size_full().min_w_0().overflow_hidden().bg(p.content).child(chat).when(board.is_none(), |d| d.child(self.bands(&p, cx)).child(self.agent_band(&p, cx)).child(self.composer(&p, cx))).into_any_element();
        let main_area = match (self.current, &board) {
            (Some(sid), None) => div().flex_1().min_w_0().h_full().pt(z(BAR_H)).child(self.tiles_view(sid, chat_col, &p, window, cx)).into_any_element(),
            _ => div().flex_1().min_w_0().h_full().pt(z(BAR_H)).child(chat_col).into_any_element(),
        };
        let booting = self.booting;
        v_flex()
            .relative()
            .size_full()
            .key_context("Moe")
            .track_focus(&self.focus)
            .text_color(p.text)
            .on_action(cx.listener(|this, _: &NewSession, window, cx| this.new_session(window, cx)))
            .on_action(cx.listener(|this, _: &Stop, _, cx| this.stop(cx)))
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
            .on_action(cx.listener(|this, _: &ToggleSideArea, _, cx| this.toggle_side_area(cx)))
            .on_action(cx.listener(|this, _: &OpenBoard, _, cx| {
                let project = this.cur().map_or_else(|| this.cwd.clone(), |s| s.card_id.and_then(|c| crate::store::with("card", |db| db.card(c))).map_or_else(|| s.cwd.clone(), |c| PathBuf::from(c.project)));
                this.open_board(project, cx);
            }))
            .on_action(cx.listener(|_, _: &Minimize, window, _| window.minimize_window()))
            .on_action(cx.listener(|_, _: &Zoom, window, _| window.zoom_window()))
            .on_action(cx.listener(|this, _: &GoForward, _, cx| this.go(false, cx)))
            .on_action(cx.listener(|this, _: &FocusComposer, window, cx| this.composer.update(cx, |s, cx| s.focus(window, cx))))
            // The bar floats over the top strip: the chat and panes start below it, and the
            // sidebar runs up under it (no root fill, so the window's blur shows).
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(&p, cx))
                    .child(main_area)
                    .when(self.current.is_some(), |d| match self.artifact_panel(&p, cx) {
                        Some(panel) => d.child(div().h_full().pt(z(BAR_H)).child(div().h_full().bg(p.content).child(panel))),
                        None => d.child(div().h_full().pt(z(BAR_H)).child(div().h_full().bg(p.content).child(self.inspector(&p, cx)))),
                    }),
            )
            .child(div().absolute().top_0().left_0().right_0().child(self.title_bar(&p, cx)))
            .when(booting, |d| d.child(self.splash(&p)))
    }
}

#[cfg(test)]
mod note_tests {
    use super::{note_split, note_title, ui_text};
    use serde_json::json;

    fn btn(label: &str, props: &serde_json::Value) -> serde_json::Value {
        let mut b = json!({"type": "Button", "props": props.clone(), "press": {"plugin": "cc-plugin-you-should-know@builtin", "handle": 1}});
        b["props"]["label"] = json!(label);
        b
    }

    #[test]
    fn heads_up_column_splits_into_title_copy_and_buttons() {
        let text = json!({"type": "Text", "props": {"wrap": "truncate-end"}, "children": [{"type": "Text", "props": {"bold": true}, "children": ["Heads up · "]}, "O restart completo pegou o card #23 no meio."]});
        let buttons = json!({"type": "Box", "props": {"gap": 1}, "children": [btn("Learn more", &json!({})), " ", btn("Dismiss", &json!({"role": "dismiss"}))]});
        let note = json!({"type": "Box", "props": {"flexDirection": "column"}, "children": [{"type": "Box", "children": [text]}, buttons]});

        let (column, copy, btns) = note_split(&note).unwrap();
        assert!(column);
        assert_eq!(copy.len(), 1);
        assert_eq!(btns.iter().map(|b| ui_text(b)).collect::<Vec<_>>(), ["Learn more", "Dismiss"]);

        let (title, rest) = note_title(copy[0]).unwrap();
        assert_eq!(title, "Heads up");
        assert_eq!(ui_text(&rest), "O restart completo pegou o card #23 no meio.");
        assert!(rest["props"]["wrap"].is_null(), "the copy wraps instead of truncating");
    }

    #[test]
    fn row_of_texts_then_buttons_splits_and_others_do_not() {
        let row = json!({"type": "Box", "children": [{"type": "Text", "children": ["hi"]}, btn("Go", &json!({}))]});
        let (column, copy, btns) = note_split(&row).unwrap();
        assert!(!column && copy.len() == 1 && btns.len() == 1);

        let buttons_first = json!({"type": "Box", "children": [btn("Go", &json!({})), {"type": "Text", "children": ["hi"]}]});
        assert!(note_split(&buttons_first).is_none());
        let no_buttons = json!({"type": "Box", "props": {"flexDirection": "column"}, "children": [{"type": "Text", "children": ["a"]}, {"type": "Text", "children": ["b"]}]});
        assert!(note_split(&no_buttons).is_none());
    }
}

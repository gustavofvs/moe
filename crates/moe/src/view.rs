//! Rendering: projects → branches → sessions on
//! the left, an Overview inspector on the right, thinking shown while it streams.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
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
use gpui_component::text::{TextView, TextViewStyle};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, TitleBar, h_flex, v_flex};
use moe_core::{Artifact, ChartKind, ChartSpec, Decision, Diff, Img, Item, Next, Permission, Segment, Step, StepStatus, Tool, ToolStatus, one_line};

use crate::app::{Moe, TranscriptView, decision_text, AskPick, AskUp, AskDown, AskEnter, AskSubmit, QueueAction, NewSession, Stop, ToggleSidebar, ToggleInspector, ToggleLang, OpenFolder, AttachImage, CopyLast, OpenSettings, GoBack, ShowTerminal, ShowBrowser, ShowSide, ShowChanges, ToggleSideArea, OpenBoard, Minimize, Zoom, GoForward, FocusComposer, ClearSelection};
use crate::ph;
use crate::session::{Session, ago};
use crate::spinner::ispinner;
use crate::theme::{Pal, z};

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
fn cds_icon_btn(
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

/// Detects legacy saved duplicate error strings (`"{msg}\n\n**Error:** {msg}"` or `"**Error:** {msg}"`).
fn legacy_error_text(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("**Error:** ") {
        let rest = rest.trim();
        return (!rest.is_empty()).then_some(rest);
    }
    let (before, after) = trimmed.split_once("\n\n**Error:** ")?;
    let (before, after) = (before.trim(), after.trim());
    (before == after && !after.is_empty()).then_some(after)
}

/// Rewrites `#<id>` references to existing board cards as `[#<id>](moe-card://<id>)` links,
/// skipping fenced code blocks, inline code spans, existing markdown links, and URL fragments.
fn linkify_card_refs(md: &str, cards: &std::collections::HashMap<i64, moe_db::Card>) -> String {
    if cards.is_empty() || !md.contains('#') {
        return md.to_string();
    }
    let mut out = String::with_capacity(md.len() + 32);
    let mut in_fence: Option<char> = None;

    for (line_idx, line) in md.split_inclusive('\n').enumerate() {
        let _ = line_idx;
        let trimmed = line.trim_start();
        if let Some(fc) = in_fence {
            out.push_str(line);
            if trimmed.starts_with(fc) && trimmed.chars().take_while(|&c| c == fc).count() >= 3 {
                in_fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = Some('`');
            out.push_str(line);
            continue;
        }
        if trimmed.starts_with("~~~") {
            in_fence = Some('~');
            out.push_str(line);
            continue;
        }

        let bytes = line.as_bytes();
        let mut i = 0;
        let mut code_ticks: usize = 0;
        let mut in_link_text = false;
        let mut in_link_dest = false;

        while i < bytes.len() {
            let b = bytes[i];
            // Inline code span toggle
            if b == b'`' && !in_link_dest {
                let start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                let count = i - start;
                if code_ticks == 0 {
                    code_ticks = count;
                } else if code_ticks == count {
                    code_ticks = 0;
                }
                out.push_str(&line[start..i]);
                continue;
            }
            if code_ticks > 0 {
                let ch = line[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            if in_link_dest {
                let ch = line[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                if ch == ')' {
                    in_link_dest = false;
                }
                continue;
            }
            if b == b'[' {
                // Only treat as markdown link if there's a closing `](` ahead on this line.
                if line[i..].contains("](") {
                    in_link_text = true;
                }
                out.push('[');
                i += 1;
                continue;
            }
            if b == b']' && in_link_text {
                in_link_text = false;
                out.push(']');
                i += 1;
                if i < bytes.len() && bytes[i] == b'(' {
                    in_link_dest = true;
                    out.push('(');
                    i += 1;
                }
                continue;
            }
            if b == b'#' && !in_link_text {
                let prev_ok = if i == 0 {
                    true
                } else {
                    let prev = line[..i].chars().next_back().unwrap();
                    !(prev.is_alphanumeric() || matches!(prev, '_' | '#' | '/' | '&' | '\\'))
                };
                if prev_ok {
                    let mut j = i + 1;
                    while j < bytes.len() && bytes[j].is_ascii_digit() {
                        j += 1;
                    }
                    let digit_len = j - (i + 1);
                    let next_ok = j == bytes.len() || !line[j..].chars().next().unwrap().is_alphanumeric();
                    if (1..=6).contains(&digit_len)
                        && next_ok
                        && let Ok(id) = line[i + 1..j].parse::<i64>()
                        && cards.contains_key(&id)
                    {
                        out.push_str(&format!("[#{id}](moe-card://{id})"));
                        i = j;
                        continue;
                    }
                }
            }
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn leading_card_id(s: &Session) -> Option<i64> {
    if let Some(id) = s.card_id {
        return Some(id);
    }
    let rest = s.display_title().trim_start().strip_prefix('#')?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() { None } else { digits.parse().ok() }
}

fn solid(v: &serde_json::Value) -> bool {
    v.as_str().is_none_or(|s| !s.trim().is_empty())
}

/// The engine can put a single child in a Box to carry layout props.
fn unwrap_band_box(mut node: &serde_json::Value) -> &serde_json::Value {
    while node["type"] == "Box" {
        let Some(children) = node["children"].as_array() else { break };
        let mut children = children.iter().filter(|v| solid(v));
        match (children.next(), children.next()) {
            (Some(child), None) if !child.is_string() => node = child,
            _ => break,
        }
    }
    node
}

/// A band note is either a column ending in actions or a row of copy followed by actions.
fn note_split(node: &serde_json::Value) -> Option<(Vec<&serde_json::Value>, Vec<&serde_json::Value>)> {
    let is_btn = |v: &serde_json::Value| v["type"] == "Button";
    let kids: Vec<_> = node["children"].as_array()?.iter().filter(|v| solid(v)).collect();
    let (copy, btns) = if node["props"]["flexDirection"] == "column" {
        let (last, rest) = kids.split_last()?;
        let last = unwrap_band_box(last);
        let btns = if is_btn(last) {
            vec![last]
        } else if last["type"] == "Box" && last["props"]["flexDirection"] != "column" {
            last["children"].as_array()?.iter().filter(|v| solid(v)).map(unwrap_band_box).collect()
        } else {
            return None;
        };
        // Some plugins put a Text hint after the buttons. Keep it with the copy.
        let end = btns.iter().position(|v| !is_btn(v)).unwrap_or(btns.len());
        if !btns[end..].iter().all(|v| v["type"] == "Text") {
            return None;
        }
        (rest.iter().chain(&btns[end..]).copied().collect(), btns[..end].to_vec())
    } else {
        let i = kids.iter().position(|v| is_btn(unwrap_band_box(v)))?;
        (kids[..i].to_vec(), kids[i..].iter().map(|v| unwrap_band_box(v)).collect())
    };
    (!copy.is_empty() && !btns.is_empty() && btns.iter().all(|v| is_btn(v))).then_some((copy, btns))
}

/// You Should Know sends either a leading Box plus body or an inline title run.
fn note_title(first: &serde_json::Value) -> Option<(String, serde_json::Value)> {
    let title_text = |v| ui_text(v).trim_matches(|c: char| !c.is_alphanumeric()).to_string();
    let node = unwrap_band_box(first);
    if node["type"] == "Box" && node["props"]["flexDirection"] != "column" {
        let mut children = node["children"].as_array()?.iter().filter(|v| solid(v));
        if let (Some(lead), Some(copy), None) = (children.next(), children.next(), children.next())
            && lead["type"] == "Box" && lead["props"]["flexShrink"] == 0
        {
            let title = title_text(lead);
            return (!title.is_empty()).then(|| (title, copy.clone()));
        }
    }
    let parts = node["children"].as_array().filter(|c| node["type"] == "Text" && c.len() > 1 && c[0]["type"] == "Text")?;
    let title = title_text(&parts[0]);
    let mut rest = node.clone();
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

/// Thumbnails a queued message shows before collapsing the rest into "+N".
const THUMBS_SHOWN: usize = 3;

fn extra_thumbs(n: usize) -> usize {
    n.saturating_sub(THUMBS_SHOWN)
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

/// Fixed 18×18 centered slot so leading sidebar icons and labels share one vertical grid.
fn icon_slot(el: impl IntoElement) -> gpui::Div {
    div().size(z(18.)).flex_none().flex().items_center().justify_center().child(el)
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

    fn title_bar(&self, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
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
                            .item(PopupMenuItem::new(tr[2].clone()).on_click(move |_, _, cx| e2.update(cx, super::app::Moe::fork)))
                            .separator()
                            .item(PopupMenuItem::new(tr[3].clone()).on_click(move |_, _, cx| e3.update(cx, super::app::Moe::share)))
                            .separator()
                            .item(PopupMenuItem::submenu(tr[4].clone(), view_sub))
                            .separator()
                            .item(PopupMenuItem::new(tr[5].clone()).checked(awake).on_click(move |_, _, cx| e4.update(cx, super::app::Moe::toggle_keep_awake)))
                            .separator()
                            .item(PopupMenuItem::new(tr[7].clone()).on_click(move |_, _, cx| e5.update(cx, super::app::Moe::archive)))
                            .item(PopupMenuItem::new(tr[8].clone()).on_click(move |_, _, cx| e6.update(cx, super::app::Moe::delete_current)))
                    }))
                })
                .into_any_element()
        };
        let (back, fwd) = (self.can_go(true), self.can_go(false));
        let side_on = self.current.and_then(|s| self.layout_of(s)).is_some_and(crate::tiles::Layout::side_open);
        let active_plugin_view = self.current.and_then(|s| self.layout_of(s)).and_then(|l| {
            l.shows(crate::tiles::Pane::Plugin).then(|| l.plugin_view.clone()).flatten()
        });
        let plugin_buttons: Vec<(String, String, String, &'static str, Option<Hsla>, bool)> = {
            let sh = self.plugins.shared.lock().unwrap();
            let first_key = sh.views.keys().next().cloned();
            sh.views
                .iter()
                .map(|((pl, id), v)| {
                    let is_on = active_plugin_view.as_ref().is_some_and(|k| k.0 == *pl && k.1 == *id)
                        || (active_plugin_view.is_none()
                            && self.current.and_then(|s| self.layout_of(s)).is_some_and(|l| l.shows(crate::tiles::Pane::Plugin))
                            && first_key.as_ref().is_some_and(|k| k.0 == *pl && k.1 == *id));
                    let dot = v.badge.as_ref().map(|b| color_of(&p, b.color));
                    (pl.clone(), id.clone(), v.title.clone(), crate::panels::plugin_icon_path(v.icon.as_deref()), dot, is_on)
                })
                .collect()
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
                                .children(plugin_buttons.into_iter().map(|(pl, id, label, ic, dot, on)| {
                                    let btn_id = SharedString::from(format!("tb-pl-{pl}-{id}"));
                                    let mut btn = cds_icon_btn(btn_id, ic, IC_MD, on, true, label, p).relative();
                                    if let Some(dot_c) = dot {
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
                                .child(tool("tb-activity", ph!("list-checks"), iopen, true, format!("{} (⌥⌘I)", i.t("activity-panel"))).on_click(cx.listener(|this, _, _, cx| this.toggle_inspector(cx))))
                                .child(tool("tb-panes", ph!("columns"), side_on, true, i.t(if side_on { "panel-hide" } else { "panel-show" })).on_click(cx.listener(|this, _, window, cx| this.toggle_side_area(window, cx)))),
                        )),
                ),
        )
    }

    // ---- sidebar: projects → branches → sessions --------------------------

    fn session_row(&self, s: &Session, indent: f32, visible: &Arc<Vec<u64>>, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.current == Some(s.id);
        let multi_on = self.selected_sessions.contains(&s.id);
        let id = s.id;
        let title = if s.display_title().is_empty() { self.i18n.t("untitled") } else { s.display_title().to_string() };
        let running = s.running || s.connecting || s.t.awake.is_some();
        let status = if running { p.acc } else if s.failed { p.red } else if s.t.usage.turns > 0 { p.green } else { p.subtle };
        let indicator = div().size(z(5.)).flex_none().rounded_full().bg(status);
        let indicator = if running {
            indicator.with_animation(eid("pulse", id), Animation::new(Duration::from_millis(1100)).repeat().with_easing(pulsating_between(0.4, 1.)), gpui::Styled::opacity).into_any_element()
        } else {
            indicator.into_any_element()
        };
        let vis = visible.clone();
        let bulk_ids: Option<Vec<u64>> = (multi_on && self.selected_sessions.len() > 1).then(|| self.selected_sessions.iter().copied().collect());
        h_flex()
            .id(eid("srow", id))
            .relative()
            .w_full()
            .h(z(ROW_H))
            .pl(z(indent))
            .pr(z(8.))
            .gap(z(8.))
            .rounded(z(7.))
            .cursor_pointer()
            .text_size(z(13.5))
            .when(multi_on, |d| d.bg(p.sel).border_1().border_color(p.acc.opacity(0.45)).text_color(p.text).font_weight(FontWeight::MEDIUM))
            .when(!multi_on && on, |d| d.bg(p.sel).text_color(p.text).font_weight(FontWeight::MEDIUM)
                .child(div().absolute().left(z(1.)).top(z(6.)).bottom(z(6.)).w(z(2.)).rounded_full().bg(p.acc)))
            .when(!multi_on && !on, |d| d.text_color(p.muted).hover(move |st| st.bg(p.hover).text_color(p.text)))
            .child(if multi_on {
                icon_slot(div().size(z(15.)).rounded(z(4.)).bg(p.acc).flex().items_center().justify_center().child(icon(ph!("check"), 10.5, gpui::white()))).into_any_element()
            } else {
                icon_slot(img(format!("agents/{}.svg", s.agent.code())).size(z(15.))).into_any_element()
            })
            .child(div().flex_1().min_w_0().truncate().child(title.clone()))
            .when(s.has_activity(), |d| d.child(div().flex_none().text_right().text_size(z(11.)).text_color(p.subtle).child(ago(s.last_activity))))
            .child(indicator)
            .when_some(leading_card_id(s).and_then(|cid| self.card_popover_for(cid)), |d, pop| {
                d.tooltip(move |_, cx| cx.new(|_| pop.clone()).into())
            })
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                this.click_session(id, ev.modifiers(), &vis, cx);
            }))
            // Drag a row onto another to reorder; the order is remembered.
            .on_drag(DragSession { id, title: title.clone() }, |d, _, _, cx| cx.new(|_| d.clone()))
            .drag_over::<DragSession>(move |st, _, _, _| st.border_t_2().border_color(p.acc))
            .on_drop(cx.listener(move |this, d: &DragSession, _, cx| this.move_session(d.id, id, cx)))
            .context_menu({
                let entity = cx.entity();
                let tr = [self.i18n.t("m-rename"), self.i18n.t("m-fork"), self.i18n.t("m-share"), self.i18n.t(if s.archived { "m-unarchive" } else { "m-archive" }), self.i18n.t("m-delete")];
                move |menu, _, _| {
                    if let Some(ids) = &bulk_ids {
                        let n = ids.len();
                        let (e1, ids1) = (entity.clone(), ids.clone());
                        let (e2, ids2) = (entity.clone(), ids.clone());
                        return menu
                            .item(PopupMenuItem::new(format!("{} ({n})", tr[3])).on_click(move |_, _, cx| {
                                let ids = ids1.clone();
                                e1.update(cx, |m, cx| m.archive_sessions(ids, cx));
                            }))
                            .item(PopupMenuItem::new(format!("{} ({n})", tr[4])).on_click(move |_, _, cx| {
                                let ids = ids2.clone();
                                e2.update(cx, |m, cx| m.delete_sessions(ids, cx));
                            }));
                    }
                    let act = |f: fn(&mut Moe, &mut Window, &mut Context<Moe>)| {
                        let e = entity.clone();
                        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                            e.update(cx, |m, cx| {
                                m.select(id, cx);
                                f(m, window, cx);
                            });
                        }
                    };
                    menu.item(PopupMenuItem::new(tr[0].clone()).on_click(act(super::app::Moe::start_rename)))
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
            .h(z(26.))
            .pl(z(10.))
            .pr(z(8.))
            .gap(z(7.))
            .rounded(z(6.))
            .text_size(z(12.))
            .text_color(p.subtle)
            .hover(move |st| st.bg(p.hover).text_color(p.muted))
            .child(icon(ph!("git-branch"), IC_SM, p.subtle))
            .child(div().min_w_0().truncate().child(branch.to_string()))
            .when(main, |d| d.child(icon(ph!("house"), IC_SM, p.subtle)))
            .child(div().flex_1())
            .child(
                div()
                    .id(eid("branch-new", key_n))
                    .invisible()
                    .group_hover("branch", gpui::Styled::visible)
                    .cursor_pointer()
                    .child(icon(ph!("plus"), IC_SM, p.muted))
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
        // Pre-collect visible session order so Shift+Click selects the exact contiguous visual range.
        let mut vis_ids: Vec<u64> = vec![];
        for proj in &self.projects {
            if self.collapsed.contains(proj) {
                continue;
            }
            if let Some(cid) = self.coordinator(proj) {
                for w in self.sessions.iter().filter(|w| w.parent == Some(cid) && !w.archived && w.role != "side") {
                    vis_ids.push(w.id);
                }
            }
            let wts = self.worktrees.get(proj);
            let mut groups: Vec<(PathBuf, String, bool)> = vec![];
            for s in self.sessions.iter().filter(|s| s.parent.is_none() && !s.archived && s.role == "chat" && (&s.cwd == proj || wts.is_some_and(|ws| ws.iter().any(|w| w.path == s.cwd)))) {
                let b = s.branch_name.clone().unwrap_or_else(|| "—".into());
                if !groups.iter().any(|(d, gb, _)| d == &s.cwd && gb == &b) {
                    groups.push((s.cwd.clone(), b, &s.cwd == proj));
                }
            }
            groups.sort_by_key(|g| !g.2);
            for (dir, b, _) in groups {
                for s in self.sessions.iter().filter(|s| s.parent.is_none() && !s.archived && s.role == "chat" && s.cwd == dir && s.branch_name.clone().unwrap_or_else(|| "—".into()) == b) {
                    vis_ids.push(s.id);
                    for child in self.sessions.iter().filter(|c| c.parent == Some(s.id) && c.role != "side") {
                        vis_ids.push(child.id);
                    }
                }
            }
        }
        if self.show_archived {
            for s in self.sessions.iter().filter(|s| s.archived) {
                vis_ids.push(s.id);
            }
        }
        let visible = Arc::new(vis_ids);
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
                            .group_hover("proj", gpui::Styled::visible)
                            .child(icon(ph!("columns"), IC_MD, p.muted))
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
                            .group_hover("proj", gpui::Styled::visible)
                            .child(icon(ph!("plus"), IC_MD, p.muted))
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
                        .px(z(8.))
                        .gap(z(8.))
                        .rounded(z(8.))
                        .cursor_pointer()
                        .text_size(z(14.))
                        .when(on, |d| d.bg(p.sel))
                        .when(!on, |d| d.hover(move |st| st.bg(p.hover)))
                        .child(icon_slot(if busy { glyph_n("orch-row-glyph", n as u64, p.acc).into_any_element() } else { icon(ph!("tree-structure"), IC_MD, if coord.is_some() { p.muted } else { p.subtle }).into_any_element() }))
                        .child(div().flex_1().min_w_0().truncate().text_color(if coord.is_some() { p.text } else { p.muted }).child(i.t("orchestrator")))
                        .when_some(coord.filter(|c| c.has_activity()).map(|c| c.last_activity), |d, t| d.child(div().text_size(z(12.)).text_color(p.subtle).child(ago(t))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.start_orchestrator(pc.clone(), cx);
                        }))
                        .context_menu({
                            let (entity, proj) = (cx.entity(), proj.clone());
                            let limit = crate::orchestra::wip_limit(&proj);
                            let tr = (i.t("orch-wip"), i.t("orch-open"), i.t(if coord.is_some() { "orch-stop" } else { "orch-start" }), i.t("m-board"), i.t("orch-base"));
                            let tr2 = (i.t("orch-agent"), i.t("orch-workers"), i.t("model-default"), i.t("orch-agent-next"));
                            let orch_agent = crate::orchestra::effective_pick(&proj, "orch_agent").and_then(|c| AgentKind::from_code(&c)).unwrap_or(self.agent);
                            let orch_model = if crate::orchestra::project_pick(&proj, "orch_agent").is_some() {
                                crate::orchestra::project_pick(&proj, "orch_model")
                            } else {
                                crate::orchestra::effective_pick(&proj, "orch_model")
                            };
                            let worker_agent = crate::orchestra::effective_pick(&proj, "worker_agent").and_then(|c| AgentKind::from_code(&c));
                            let worker_model = if crate::orchestra::project_pick(&proj, "worker_agent").is_some() {
                                crate::orchestra::project_pick(&proj, "worker_model")
                            } else {
                                crate::orchestra::effective_pick(&proj, "worker_model")
                            };
                            // Models: what a live session of that agent reported, else the built-in list.
                            let models_of = |a: AgentKind| self.sessions.iter().find(|s| s.agent == a && !s.models.is_empty()).map_or_else(|| crate::session::default_models(a), |s| s.models.clone());
                            let orch_models = models_of(orch_agent);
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
                                            e.update(cx, super::app::Moe::board_changed);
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
                                            e.update(cx, super::app::Moe::board_changed);
                                        }));
                                    }
                                    m.max_h(z(420.)).scrollable(true)
                                });
                                // The project's main agent & model (applies when the orchestrator next starts).
                                let (e7, p7, tr7, omodels7, om7) = (entity.clone(), proj.clone(), tr2.3.clone(), orch_models.clone(), orch_model.clone());
                                let asub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                    for a in AgentKind::ALL {
                                        let (e, p) = (e7.clone(), p7.clone());
                                        m = m.item(PopupMenuItem::new(a.name()).checked(a == orch_agent).on_click(move |_, _, cx| {
                                            crate::orchestra::set_project_pick(&p, "orch_agent", Some(a.code()));
                                            crate::orchestra::set_project_pick(&p, "orch_model", None);
                                            e.update(cx, super::app::Moe::board_changed);
                                        }));
                                    }
                                    if !omodels7.is_empty() {
                                        m = m.separator();
                                        for md in &omodels7 {
                                            let (e, p, id) = (e7.clone(), p7.clone(), md.id.clone());
                                            let on = om7.as_deref() == Some(md.id.as_str());
                                            m = m.item(PopupMenuItem::new(md.name.clone()).checked(on).on_click(move |_, _, cx| {
                                                crate::orchestra::set_project_pick(&p, "orch_model", if on { None } else { Some(&id) });
                                                e.update(cx, super::app::Moe::board_changed);
                                            }));
                                        }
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
                                        e.update(cx, super::app::Moe::board_changed);
                                    }));
                                    for a in AgentKind::ALL {
                                        let (e, p) = (e8.clone(), p8.clone());
                                        m = m.item(PopupMenuItem::new(a.name()).checked(worker_agent == Some(a)).on_click(move |_, _, cx| {
                                            crate::orchestra::set_project_pick(&p, "worker_agent", Some(a.code()));
                                            crate::orchestra::set_project_pick(&p, "worker_model", None);
                                            e.update(cx, super::app::Moe::board_changed);
                                        }));
                                    }
                                    if !models8.is_empty() {
                                        m = m.separator();
                                        for md in &models8 {
                                            let (e, p, id) = (e8.clone(), p8.clone(), md.id.clone());
                                            let on = wm8.as_deref() == Some(md.id.as_str());
                                            m = m.item(PopupMenuItem::new(md.name.clone()).checked(on).on_click(move |_, _, cx| {
                                                crate::orchestra::set_project_pick(&p, "worker_model", if on { None } else { Some(&id) });
                                                e.update(cx, super::app::Moe::board_changed);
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
                        list = list.child(self.session_row(w, 26., &visible, p, cx));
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
                        .child(icon(if shown { ph!("caret-down") } else { ph!("caret-right") }, IC_SM, p.subtle))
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
                let last = in_group.iter().filter(|s| s.has_activity()).map(|s| s.last_activity).max();
                if b != "—" || !main {
                    list = list.child(self.branch_row(hash(&format!("{}{b}", dir.display())), &b, main, last, dir.clone(), p, cx));
                }
                for s in in_group {
                    list = list.child(self.session_row(s, if b == "—" && main { 12. } else { 24. }, &visible, p, cx));
                    for child in self.sessions.iter().filter(|c| c.parent == Some(s.id) && c.role != "side") {
                        list = list.child(self.session_row(child, 44., &visible, p, cx));
                    }
                }
            }
        }
        let sel_count = self.selected_sessions.len();
        let sel_ids: Vec<u64> = self.selected_sessions.iter().copied().collect();
        let content = v_flex()
            .w(z(w))
            .h_full()
            .flex_none()
            .px(z(8.))
            .pt(z(BAR_H + 10.))
            .gap(z(5.))
            .bg(p.rail())
            .border_r_1()
            .border_color(p.line)
            .child(
                h_flex()
                    .id("rail-new")
                    .w_full()
                    .h(z(32.))
                    .px(z(7.))
                    .gap(z(8.))
                    .rounded(z(8.))
                    .bg(p.fill)
                    .border_1()
                    .border_color(p.line)
                    .cursor_pointer()
                    .text_size(z(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text)
                    .hover(move |st| st.bg(p.hover).border_color(p.border))
                    .tooltip({
                        let tip = format!("{} (⌘N)", i.t("new-session"));
                        move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .child(icon_slot(icon(ph!("plus"), IC_MD, p.text)))
                    .child(i.t("new-session"))
                    .on_click(cx.listener(|this, _, window, cx| this.new_session(window, cx))),
            )
            .child(
                h_flex()
                    .pl(z(8.))
                    .pr(z(6.))
                    .pt(z(6.))
                    .pb(z(2.))
                    .items_center()
                    .text_size(z(13.))
                    .text_color(p.subtle)
                    .child(div().flex_1().child(i.t("projects")))
                    .child(
                        cds_icon_btn("add-project", ph!("plus"), IC_SM, false, true, format!("{} (⌘O)", i.t("add-project")), p)
                            .size(z(22.))
                            .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx))),
                    ),
            )
            .child(div().id("projects").flex_1().min_h_0().overflow_y_scroll().pb(z(12.)).child(list).when(self.show_archived, |d| {
                let mut arch = v_flex().pt(z(12.)).child(div().px(z(8.)).pb(z(4.)).text_size(z(13.)).text_color(p.subtle).child(i.t("archived")));
                for s in self.sessions.iter().filter(|s| s.archived) {
                    arch = arch.child(self.session_row(s, 10., &visible, p, cx));
                }
                d.child(arch)
            }))
            .when(sel_count > 0, |d| {
                let (ids_arch, ids_del) = (sel_ids.clone(), sel_ids.clone());
                d.child(
                    h_flex()
                        .w_full()
                        .px(z(10.))
                        .py(z(6.))
                        .gap(z(6.))
                        .items_center()
                        .rounded(z(9.))
                        .border_1()
                        .border_color(p.acc.opacity(0.35))
                        .bg(p.card)
                        .child(div().flex_1().min_w_0().truncate().text_size(z(12.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(i.ta("sel-count", &[("n", sel_count.into())])))
                        .child(
                            cds_icon_btn("bulk-archive", ph!("bookmark-simple"), IC_SM, false, true, i.t("m-archive"), p)
                                .size(z(24.))
                                .on_click(cx.listener(move |this, _, _, cx| this.archive_sessions(ids_arch.clone(), cx))),
                        )
                        .child(
                            div()
                                .id("bulk-delete")
                                .size(z(24.))
                                .rounded(z(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |st| st.bg(p.red.opacity(0.14)))
                                .tooltip({
                                    let tip = i.t("m-delete");
                                    move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .child(icon(ph!("x"), IC_SM, p.red))
                                .on_click(cx.listener(move |this, _, _, cx| this.delete_sessions(ids_del.clone(), cx))),
                        )
                        .child(
                            cds_icon_btn("bulk-clear", ph!("arrow-clockwise"), IC_XS, false, true, i.t("sel-clear"), p)
                                .size(z(24.))
                                .on_click(cx.listener(|this, _, _, cx| this.clear_session_selection(cx))),
                        ),
                )
            })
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
                                .gap(z(8.))
                                .rounded(z(8.))
                                .cursor_pointer()
                                .text_size(z(14.))
                                .text_color(p.muted)
                                .hover(move |st| st.bg(p.hover))
                                .child(icon_slot(icon(ph!("bookmark-simple"), IC_MD, p.muted)))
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
                            .gap(z(8.))
                            .rounded(z(8.))
                            .cursor_pointer()
                            .text_size(z(14.))
                            .text_color(p.muted)
                            .hover(move |st| st.bg(p.hover))
                            .child(icon_slot(icon(ph!("gear-six"), IC_MD, p.muted)))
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

    fn inspector_width(viewport: gpui::Pixels) -> gpui::Pixels {
        z(INSPECTOR_W).min((viewport * 0.28).max(z(180.)))
    }

    fn inspector(&self, p: &Pal, viewport: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let Some(s) = self.cur() else { return div().into_any_element() };
        let i = &self.i18n;
        let p = *p;
        let open = self.inspector_open;
        let w = Self::inspector_width(viewport);
        let u = &s.t.usage;
        let section = |title: String| div().px(z(4.)).pt(z(14.)).pb(z(6.)).text_size(z(13.)).text_color(p.subtle).child(title);
        let row = |ic: &'static str, text: String| h_flex().h(z(ROW_H)).gap(z(9.)).text_size(z(13.5)).child(icon(ic, 15., p.muted)).child(div().min_w_0().truncate().child(text));
        let (_, ctx_size, ctx_pct) = session_context_usage(s);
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
        let label_row = |t: String| h_flex().h(z(ROW_H)).text_size(z(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t);
        let content = v_flex()
            .w(w)
            .min_h_full()
            .flex_none()
            .px(z(16.))
            .pt(z(8.))
            .bg(p.card)
            .border_l_1()
            .border_color(p.line)
            .child(label_row(i.t("env")))
            .child(row(ph!("laptop"), i.t("this-computer")))
            .child(row(ph!("folder-simple"), format!("{} · {parent}", s.folder())))
            .when_some(s.branch_name.clone(), |d, b| d.child(row(ph!("git-branch"), b)))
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
                    .child(icon(if ctx_open { ph!("caret-down") } else { ph!("caret-right") }, 14., p.subtle))
                    .child(div().flex_1())
                    .child(div().text_color(p.muted).child(if ctx_size > 0 { format!("{:.0}%", ctx_pct * 100.) } else { "—".into() }))
                    .child(context_ring(ctx_pct, &p)),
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
            .when_some(self.idle_compact_row(s), |d, (lbl, val, accent)| {
                d.child(
                    h_flex()
                        .px(z(4.))
                        .pt(z(4.))
                        .gap(z(8.))
                        .text_size(z(12.))
                        .child(div().flex_1().min_w_0().truncate().text_color(p.subtle).child(lbl))
                        .child(div().text_color(if accent { p.acc } else { p.muted }).child(val)),
                )
            })
            .when_some(self.limit_rows().filter(|rows| !rows.is_empty()), |d, rows| {
                d.child(div().h(z(1.)).my(z(10.)).bg(p.line))
                    .child(label_row(i.t("limits-title")))
                    .child(render_limit_rows(&rows, &p))
            })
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
                    .child(icon(if mcp_open { ph!("caret-down") } else { ph!("caret-right") }, 14., p.subtle))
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
                        .child(icon(ph!("file-text"), 18., p.muted))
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
                            this.show_artifact(sid, id.clone(), None, cx);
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
                        .child(icon(ph!("file-text"), 16., p.muted))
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
        let own: Vec<&moe_core::Tool> = s.t.tools().filter(|t| t.title.starts_with("Agent: ")).collect();
        if !children.is_empty() || !own.is_empty() {
            use crate::panels::{SubEntry, SubKey, fold_subs};
            let child_ids = Arc::new(children.iter().map(|c| c.id).collect::<Vec<_>>());
            let mut entries: Vec<SubEntry> = own
                .iter()
                .rev()
                .map(|t| SubEntry { key: SubKey::Own(t.id.clone()), running: s.running && matches!(t.status, moe_core::ToolStatus::Running | moe_core::ToolStatus::Pending), at: s.last_activity })
                .collect();
            entries.extend(children.iter().map(|c| SubEntry { key: SubKey::Session(c.id), running: c.running || c.connecting || c.t.awake.is_some(), at: c.last_activity }));
            let total = entries.len();
            let open = self.panels.subs_open.contains(&s.id);
            let (rows, hidden) = fold_subs(entries, open);
            content = content.child(div().h(z(1.)).my(z(8.)).bg(p.line)).child(section(i.ta("subagents", &[("n", total.into())])));
            for r in rows {
                content = match r.key {
                    SubKey::Session(id) => match children.iter().find(|c| c.id == id) {
                        Some(c) => content.child(self.session_row(c, 4., &child_ids, p, cx)),
                        None => content,
                    },
                    SubKey::Own(tid) => {
                        let Some(t) = own.iter().find(|t| t.id == tid) else { continue };
                        let dot = div().size(z(5.)).flex_none().rounded_full().bg(if r.running { p.acc } else if t.status == moe_core::ToolStatus::Failed { p.red } else { p.green });
                        let dot = if r.running {
                            dot.with_animation(eid("subpulse", { use std::hash::{Hash, Hasher}; let mut h = std::collections::hash_map::DefaultHasher::new(); (s.id, &tid).hash(&mut h); h.finish() }), Animation::new(Duration::from_millis(1100)).repeat().with_easing(pulsating_between(0.4, 1.)), gpui::Styled::opacity).into_any_element()
                        } else {
                            dot.into_any_element()
                        };
                        content.child(
                            h_flex()
                                .w_full()
                                .h(z(ROW_H))
                                .pl(z(4.))
                                .pr(z(8.))
                                .gap(z(8.))
                                .text_size(z(13.5))
                                .text_color(p.muted)
                                .child(icon_slot(img(format!("agents/{}.svg", s.agent.code())).size(z(15.))))
                                .child(div().flex_1().min_w_0().truncate().child(t.title.trim_start_matches("Agent: ").to_string()))
                                .when_some(t.activity.as_ref().filter(|_| r.running), |d, (l, n)| d.child(div().flex_none().text_size(z(11.)).text_color(p.subtle).child(format!("{l} · {n}"))))
                                .child(dot),
                        )
                    }
                };
            }
            if total > crate::panels::SUBS_SHOWN {
                let sid = s.id;
                let label = if open { i.t("subagents-less") } else { i.ta("subagents-more", &[("n", hidden.into())]) };
                content = content.child(
                    h_flex()
                        .id(eid("subs-more", sid))
                        .w_full()
                        .h(z(ROW_H))
                        .pl(z(27.))
                        .text_size(z(13.5))
                        .text_color(p.subtle)
                        .cursor_pointer()
                        .hover(move |st| st.text_color(p.text))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.panels.subs_open.remove(&sid) {
                                this.panels.subs_open.insert(sid);
                            }
                            cx.notify();
                        })),
                );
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
                el.w(w * t).opacity(t)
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
                div().flex().justify_center().child(div().size(z(64.)).rounded(z(18.)).bg(p.acc.opacity(0.14)).flex().items_center().justify_center().child(icon(ph!("tree-structure"), 30., p.acc))),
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
                    .with_animation(eid("sug-in", n as u64), Animation::new(Duration::from_millis(300 + n as u64 * 70)).with_easing(ease_out_quint()), gpui::Styled::opacity)
            })))
            .into_any_element()
    }

    fn chat(&mut self, p: &Pal, gutter: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let Some(sid) = self.current else { return self.hero(p, cx) };
        let Some(si) = self.sessions.iter().position(|s| s.id == sid) else { return self.hero(p, cx) };
        if self.sessions[si].t.items.is_empty() && !self.sessions[si].connecting {
            return self.hero(p, cx);
        }
        // An orchestrator nobody has talked to yet (or just /clear-ed): its own welcome.
        if self.sessions[si].role == "coordinator"
            && !self.sessions[si].running
            && !self.sessions[si].connecting
            && self.sessions[si].t.items.iter().all(|it| matches!(it, Item::User { system: Some(_), .. }))
        {
            let cwd = self.sessions[si].cwd.clone();
            return self.orchestrator_empty(cwd, p, cx);
        }
        let gutter_px = gutter;
        let p = *p;
        let s = &self.sessions[si];
        let rows = transcript_rows(&s.t.items);
        let count = rows.len() + 1; // + the footer (working indicator, queued messages)
        let key = (sid, self.thinking_expanded, self.view_mode);
        if self.list_key != Some(key) {
            self.list_key = Some(key);
            self.list.reset(count);
            self.list.set_follow_mode(gpui::FollowMode::Tail);
        } else if let Some((at, old, new)) = list_splice(self.list.item_count(), count) {
            self.list.splice(at..old, new);
        }
        // Scrolling up drops the tail-follow (list does it); reaching the bottom again brings it back.
        self.follow = self.list.is_following_tail();
        let p_copy = p;
        let tip_latest = self.i18n.t("chat-latest");
        // Only the rows in (or near) the viewport are built, so a long transcript costs what's visible.
        let body = gpui::list(
            self.list.clone(),
            cx.processor(move |this, ix: usize, _window, cx| {
                let Some(si) = this.sessions.iter().position(|s| s.id == sid) else { return div().into_any_element() };
                let rows = transcript_rows(&this.sessions[si].t.items);
                tracing::trace!(row = ix, of = rows.len(), "transcript row built");
                let inner = match rows.get(ix) {
                    Some(&(start, end)) => this.chat_row(si, start, end, ix == 0, &p, cx),
                    None => this.chat_footer(si, &p, cx),
                };
                div().w_full().flex().justify_center().child(
                    v_flex().w_full().max_w(z(COLUMN) + gutter_px * 2.).px(gutter_px).child(inner),
                ).into_any_element()
            }),
        )
        .w_full()
        .h_full();
        v_flex().relative().flex_1().min_h_0()
            .child(div().id("chat").flex_1().min_h_0().child(body))
            .when(!self.follow, |d| d.child(

                h_flex().absolute().bottom(z(10.)).left_0().right_0().justify_center().child(
                    div()
                        .id("chat-latest")
                        .size(z(30.))
                        .rounded_full()
                        .bg(p_copy.card)
                        .border_1()
                        .border_color(p_copy.border)
                        .shadow(p_copy.card_shadow())
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |st| st.bg(p_copy.hover).border_color(p_copy.subtle))
                        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip_latest.clone()).build(window, cx))
                        .child(icon(ph!("arrow-down"), IC_MD, p_copy.text))
                        .on_click(cx.listener(|this, _, _, cx| this.jump_to_latest(cx))),
                ),
            ))
            .into_any_element()
    }

    /// Builds one transcript row (an item, or a run of tool calls) after warming its images and markdown.
    fn chat_row(&mut self, si: usize, start: usize, end: usize, first: bool, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let sid = self.sessions[si].id;
        // Lazily warm only this row's uncached images and Agent markdown segments.
        let mut imgs: Vec<Img> = vec![];
        let mut segs: Vec<(usize, String)> = vec![];
        for (idx, it) in self.sessions[si].t.items.iter().enumerate().take(end).skip(start) {
            match it {
                Item::User { images, .. } => imgs.extend(images.iter().cloned()),
                Item::Agent { text, images } => {
                    imgs.extend(images.iter().cloned());
                    if legacy_error_text(text).is_none() && !self.has_cached_segments(sid, idx, text.len()) {
                        segs.push((idx, text.clone()));
                    }
                }
                Item::Tool(t) => imgs.extend(t.images.iter().cloned()),
                _ => {}
            }
        }
        imgs.retain(|im| self.texture_cached(im).is_none());
        for im in &imgs {
            self.texture(im);
        }
        for (idx, text) in segs {
            self.cached_segments(sid, idx, &text);
        }
        let s = &self.sessions[si];
        let total = s.t.items.len();
        let animate_from = if s.running { total.saturating_sub(2) } else { total };
        let it = &s.t.items[start];
        let row = if matches!(it, Item::Tool(_)) {
            match &s.t.items[start..end] {
                [Item::Tool(tool)] => self.tool(s, start, tool, p, cx),
                _ => self.steps(s, start, end, p, cx),
            }
        } else {
            self.item(s, start, it, p, cx)
        };
        let row = if start >= animate_from { enter(row, eid("row", key(sid, start))).into_any_element() } else { row };
        let top = if first { 24. } else if matches!(it, Item::User { .. }) { 18. } else { 9. };
        div().pt(z(top)).child(row).into_any_element()
    }

    /// Last list row: the "thinking" indicator and queued messages.
    fn chat_footer(&self, si: usize, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.sessions[si];
        let sid = s.id;
        let mut col = v_flex().w_full().gap(z(9.)).pt(z(9.)).pb(z(14.));

        // Claude shows its own indicator only when nothing else on screen is moving:
        // not while a tool runs, thinking streams or the answer is being written.
        let busy_elsewhere = match s.t.items.last() {
            Some(Item::Tool(t)) => matches!(t.status, ToolStatus::Running | ToolStatus::Pending),
            Some(Item::Thought { text }) => (s.running || s.t.awake.is_some()) && !text.trim().is_empty(),
            Some(Item::Agent { .. }) => s.running || s.t.awake.is_some(),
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
        for message in s.queued.iter().filter(|m| m.system.is_none()) {
            let status = self.i18n.t(if message.steering { "queue-steering" } else { "queue-deferred" });
            col = col.child(
                v_flex().id(eid("pending-bubble", message.id)).w_full().items_end().gap(z(3.)).opacity(0.60)
                    .child(self.user_bubble(eid("pending-text", message.id), &message.text, &message.images, p, cx))
                    .child(div().text_size(z(12.)).text_color(p.muted).child(status)),
            );
        }
        col.into_any_element()
    }

    fn card_popover_for(&self, id: i64) -> Option<CardPopover> {
        let card = self.cards_by_id.get(&id)?;
        let i = &self.i18n;
        let lane_label = i.t(&format!("lane-{}", card.lane));
        let project = std::path::Path::new(&card.project)
            .file_name()
            .map_or_else(|| card.project.clone(), |n| n.to_string_lossy().into_owned());
        let worker = card
            .session_key
            .as_ref()
            .and_then(|k| self.sessions.iter().find(|s| &s.key == k))
            .or_else(|| self.sessions.iter().find(|s| s.card_id == Some(id) && !s.archived))
            .map(|w| {
                let st = if w.connecting {
                    i.t("worker-starting")
                } else if w.running {
                    i.t("worker-working")
                } else {
                    i.t("worker-idle")
                };
                (w.agent.code().to_string(), st, w.running || w.connecting)
            });
        Some(CardPopover {
            id: card.id,
            title: card.title.clone(),
            lane: card.lane.clone(),
            lane_label,
            urgent: card.urgent,
            urgent_label: i.t("card-urgent"),
            project,
            note: card.note.clone().filter(|n| !n.trim().is_empty()),
            spec: (!card.spec.trim().is_empty()).then(|| card.spec.trim().to_string()),
            branch: card.branch.clone().filter(|b| !b.is_empty()),
            external_id: card.external_id.clone().filter(|e| !e.is_empty()),
            worker,
            click_hint: i.t("card-click-open"),
        })
    }

    fn md_view(&self, id: ElementId, text: &str, cx: &mut Context<Self>) -> TextView {
        let linked = linkify_card_refs(text, &self.cards_by_id);
        let entity = cx.entity();
        let entity_tip = entity.clone();
        TextView::markdown(id, linked)
            .selectable(true)
            .link_tooltip(move |url, window, cx| {
                if let Some(cid) = url.strip_prefix("moe-card://").and_then(|s| s.parse::<i64>().ok())
                    && let Some(pop) = entity_tip.read(cx).card_popover_for(cid)
                {
                    return cx.new(|_| pop).into();
                }
                gpui_component::tooltip::Tooltip::new(url.clone()).build(window, cx)
            })
            .on_link_click(move |url, _, _, cx| {
                if let Some(cid) = url.strip_prefix("moe-card://").and_then(|s| s.parse::<i64>().ok()) {
                    entity.update(cx, |m, cx| m.open_card_ref(cid, cx));
                } else {
                    cx.open_url(url);
                }
            })
    }

    fn user_bubble(&self, id: ElementId, text: &str, images: &[Img], p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .max_w(relative(0.85))
            .min_w_0()
            .gap(z(8.))
            .items_end()
            .when(!images.is_empty(), |d| d.child(h_flex().gap(z(6.)).flex_wrap().justify_end().children(images.iter().map(|im| self.thumb(im, 200., p)))))
            .when(!text.is_empty(), |d| {
                d.child(div().max_w_full().min_w_0().px(z(14.)).py(z(10.)).rounded(z(11.))
                    .border_1().border_color(p.acc.opacity(0.20)).bg(p.sel).text_size(z(14.5)).line_height(z(21.))
                    .child(self.md_view(id, text, cx)))
            })
    }

    /// The one image thumbnail: hover shows a larger preview, click opens the file in Preview.
    /// An image the decoder has no texture for falls back to the "[Image]" text.
    fn thumb(&self, image: &Img, max: f32, p: &Pal) -> AnyElement {
        let Some(t) = self.texture_cached(image) else {
            return div().text_color(p.muted).child(self.i18n.ta("queue-images", &[("n", 1u64.into())])).into_any_element();
        };
        let (preview, pal, file) = (t.clone(), *p, image.clone());
        div().id(eid("thumb", (Arc::as_ptr(&image.bytes).cast::<u8>() as u64).wrapping_mul(31).wrapping_add(max as u64)))
            .flex_none().rounded(z(8.)).overflow_hidden().border_1().border_color(p.border).cursor_pointer()
            .child(img(t).max_w(z(max)).max_h(z(max)).object_fit(ObjectFit::Contain))
            .tooltip(move |_, cx| cx.new(|_| ImgPreview(preview.clone(), pal)).into())
            .on_click(move |_, _, _| open_image(&file))
            .into_any_element()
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
                // "[moe] card #N … moved A → B: note" reads as a card; queued notes (joined with
                // "\n[moe] ") get one card each. Any other line keeps the compact row.
                let moves: Vec<Option<crate::moe_cards::Moved>> = if kind == "note" {
                    text.split("\n[moe] ").enumerate().map(|(n, seg)| crate::moe_cards::moved(&if n == 0 { seg.to_string() } else { format!("[moe] {seg}") })).collect()
                } else {
                    vec![]
                };
                let mcards: Vec<crate::moe_cards::MoeCard> = if !moves.is_empty() && moves.iter().all(Option::is_some) {
                    moves
                        .into_iter()
                        .flatten()
                        .map(|m| crate::moe_cards::MoeCard {
                            icon: ph!("columns"),
                            key: "mc-moved".into(),
                            args: vec![("n", format!("#{}", m.id))],
                            title: Some(m.title),
                            lane: Some((m.from, m.to)),
                            detail: m.note,
                            failed: false,
                            live: false,
                            target: Some(crate::moe_cards::Target::Card(m.id)),
                        })
                        .collect()
                } else {
                    vec![]
                };
                if !mcards.is_empty() {
                    let cards: Vec<AnyElement> = mcards.iter().enumerate().map(|(n, c)| self.moe_card_header(c, k.wrapping_add(n as u64 * 1_000_003), open, sid, idx, &p, cx)).collect();
                    return v_flex().w_full().gap(z(6.)).children(cards).into_any_element();
                }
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
                            .child(icon(if kind == "note" { ph!("lightning") } else { ph!("tree-structure") }, 14., p.subtle))
                            .child(div().min_w_0().truncate().child(label))
                            .when(more, |d| d.child(icon(if open { ph!("caret-down") } else { ph!("caret-right") }, 13., p.subtle))),
                    )
                    .child(reveal(
                        eid("sysc", k),
                        open && more,
                        div().ml(z(22.)).pl(z(12.)).border_l_2().border_color(p.line).text_size(z(13.)).line_height(z(19.)).text_color(p.muted).child(self.md_view(eid("sysmd", k), text, cx)),
                    ))
                    .into_any_element()
            }
            Item::User { text, images, at, .. } => {
                let ago_text = (*at > 0).then(|| ago(std::time::UNIX_EPOCH + Duration::from_secs(*at)));
                let copy_text = text.clone();
                let act = |id: &'static str, ic: &'static str, tip: String| {
                    div()
                        .id(eid(id, k))
                        .size(z(22.))
                        .rounded(z(5.))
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
                    .child(self.user_bubble(eid("umd", k), text, images, &p, cx))
                    // Claude's footer under your message, on hover: time, fork, retry, edit, copy.
                    .child(
                        h_flex()
                            .invisible()
                            .group_hover("umsg", gpui::Styled::visible)
                            .gap(z(2.))
                            .text_size(z(13.))
                            .text_color(p.subtle)
                            .when_some(ago_text, |d, a| d.child(div().pr(z(6.)).child(i.ta("ago", &[("t", a.into())]))))
                            .child(act("u-fork", ph!("git-fork"), i.t("u-fork")).on_click(cx.listener(move |this, _, _, cx| this.fork_at(sid, idx, cx))))
                            .child(act("u-retry", ph!("arrow-clockwise"), i.t("u-retry")).on_click(cx.listener(move |this, _, _, cx| this.retry(sid, idx, cx))))
                            .child(act("u-edit", ph!("pencil-simple"), i.t("u-edit")).on_click(cx.listener(move |this, _, window, cx| this.edit_message(sid, idx, window, cx))))
                            .child(act("u-copy", ph!("copy-simple"), i.t("u-copy")).on_click(cx.listener(move |_, _, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()))))),
                    )
                    .into_any_element()
            }
            Item::Agent { text, images } => {
                // Legacy sessions saved duplicate rate-limit / API error text inside Item::Agent: render them with the nice error card too.
                if images.is_empty()
                    && let Some(err_msg) = legacy_error_text(text)
                {
                    return self.error_card(s, idx, err_msg, &p, cx);
                }
                let copy_code = i.t("act-copy-content");
                let streaming_last = s.running && idx + 1 == s.t.items.len();
                let segs = self.get_cached_segments(sid, idx).unwrap_or_else(|| Arc::new(moe_core::segments(text)));
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(z(8.))
                    .text_size(z(15.))
                    .line_height(z(22.))
                    // Keep rich items in the transcript while Markdown arrives in engine chunks.
                    .children(segs.iter().enumerate().map(|(n, seg)| match seg {
                        Segment::Text(t) => self.md_view(eid("md", k * 64 + n as u64), t, cx)
                            .stream_fade(streaming_last)
                            .code_block_actions({
                                let copy_code = copy_code.clone();
                                move |block, _, _| {
                                    let code = block.code().to_string();
                                    Button::new("copy-code").ghost().xsmall().icon(Icon::empty().path(ph!("copy-simple")))
                                        .tooltip(copy_code.clone())
                                        .on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone())))
                                }
                            })
                            .into_any_element(),
                        Segment::Chart(c) => chart_view(c, k * 64 + n as u64, &p),
                        Segment::Svg(svg) => svg_view(svg, 420.),
                        Segment::Mermaid(src) => mermaid_view(src, &p, cx.theme().mono_font_family.clone()),
                    }))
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
                    .child(icon(ph!("tree-structure"), 14., color))
                    .child(div().flex_1().min_w_0().child(decision_text(i, decision)))
                    .when(matches!(decision, Decision::Continue(_)) && !*sent, |d| {
                        d.child(Button::new(eid("orch-send", k)).primary().xsmall().label(i.t("orch-send")).on_click(cx.listener(move |this, _, _, cx| this.send_suggestion(sid, idx, cx))))
                    })
                    .into_any_element()
            }
            Item::Artifact { id, version } => self.artifact_card(s, id, *version, &p, cx),
            Item::Compact { done: false, idle, .. } => h_flex()
                .gap(z(8.))
                .text_size(z(15.))
                .text_color(p.subtle)
                .child(thinking_glyph(eid("cglyph", k), p.acc))
                .child(ShimmerText::new(self.i18n.t(if *idle { "compacting-idle" } else { "compacting" })).id(eid("compact-sh", k)).highlight_color(p.text).duration(Duration::from_millis(3000)))
                .into_any_element(),
            Item::Compact { from, to, idle, .. } => {
                let saved = to.and_then(|t| (*from > t).then_some(*from - t));
                let label = match (*idle, saved, *from) {
                    (true, Some(s), _) => self.i18n.ta("compacted-idle-saved", &[("tokens", tokens_text(s).into())]),
                    (true, None, f) if f > 0 => self.i18n.ta("compacted-idle-from", &[("tokens", tokens_text(f).into())]),
                    (true, None, _) => self.i18n.t("compacted-idle"),
                    (false, Some(s), _) => self.i18n.ta("compacted-saved", &[("tokens", tokens_text(s).into())]),
                    (false, None, f) if f > 0 => self.i18n.ta("compacted-from", &[("tokens", tokens_text(f).into())]),
                    (false, None, _) => self.i18n.t("compacted"),
                };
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
            Item::Error { text } => self.error_card(s, idx, text, &p, cx),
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

    /// Styled, deduplicated error callout (rate limits, connection failures, turn errors).
    fn error_card(&self, s: &Session, idx: usize, text: &str, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, idx), *p);
        let lower = text.to_lowercase();
        let is_limit = lower.contains("limit") || lower.contains("credits") || lower.contains("quota") || lower.contains("rate");
        let is_conn = lower.contains("exited") || lower.contains("connect") || lower.contains("timed out") || lower.contains("network");
        let (headline, tone, ic) = if is_limit {
            (i.t("err-rate-limit"), p.amber, ph!("clock"))
        } else if is_conn {
            (i.t("err-connection"), p.red, ph!("warning-circle"))
        } else {
            (i.t("err-generic"), p.red, ph!("warning-circle"))
        };
        let parts: Vec<&str> = text.split(" · ").map(str::trim).filter(|s| !s.is_empty()).collect();
        let (main_msg, meta) = match parts.split_first() {
            Some((first, rest)) if !rest.is_empty() => ((*first).to_string(), rest.iter().map(|x| (*x).to_string()).collect::<Vec<_>>()),
            _ => (text.trim().to_string(), vec![]),
        };
        let retry_idx = (!s.running).then(|| {
            s.t.items[..idx].iter().rposition(|it| matches!(it, Item::User { system: None, .. }))
        }).flatten();
        let copy_str = text.trim().to_string();
        h_flex()
            .w_full()
            .items_start()
            .gap(z(12.))
            .px(z(14.))
            .py(z(12.))
            .rounded(z(12.))
            .border_1()
            .border_color(tone.opacity(0.32))
            .bg(tone.opacity(if p.dark { 0.09 } else { 0.06 }))
            .child(
                div()
                    .size(z(28.))
                    .flex_none()
                    .rounded(z(8.))
                    .bg(tone.opacity(0.16))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(ic, IC_SM, tone)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(z(5.))
                    .child(div().text_size(z(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(tone).child(headline))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(z(14.))
                            .line_height(z(20.))
                            .text_color(p.text)
                            .child(TextView::markdown(eid("errmsg", k), main_msg).selectable(true)),
                    )
                    .when(!meta.is_empty(), |d| {
                        d.child(
                            h_flex()
                                .pt(z(2.))
                                .gap(z(6.))
                                .flex_wrap()
                                .children(meta.into_iter().map(|tag| {
                                    div()
                                        .px(z(8.))
                                        .py(z(2.))
                                        .rounded(z(6.))
                                        .bg(tone.opacity(0.13))
                                        .text_size(z(12.))
                                        .text_color(p.muted)
                                        .child(tag)
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap(z(2.))
                    .when_some(retry_idx, |d, uidx| {
                        d.child(
                            cds_icon_btn(eid("err-retry", k), ph!("arrow-clockwise"), IC_SM, false, true, i.t("u-retry"), p)
                                .size(z(24.))
                                .on_click(cx.listener(move |this, _, _, cx| this.retry(sid, uidx, cx))),
                        )
                    })
                    .child(
                        cds_icon_btn(eid("err-copy", k), ph!("copy-simple"), IC_SM, false, true, i.t("u-copy"), p)
                            .size(z(24.))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_str.clone()));
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Thought disclosure: hidden when empty & settled (cleans up legacy empty thoughts),
    /// shimmering live while streaming, and always expandable with selectable Markdown body.
    fn thought(&self, s: &Session, idx: usize, text: &str, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, idx), *p);
        let trimmed = text.trim();
        let streaming = s.running && idx + 1 == s.t.items.len();
        if trimmed.is_empty() && !streaming {
            return div().into_any_element();
        }
        let expanded = self.thinking_expanded || self.view_mode != TranscriptView::Normal;
        let open = !trimmed.is_empty() && ((streaming || expanded) ^ self.open.contains(&(sid, idx)));
        let preview = |t: &str, last: bool| {
            let mut parts = t.split('\n').map(str::trim).filter(|x| !x.is_empty());
            let x = if last { parts.next_back() } else { parts.next() };
            x.map_or_else(|| i.t(if last { "thinking" } else { "thought" }), str::to_string)
        };
        let label: AnyElement = if streaming {
            div()
                .min_w_0()
                .truncate()
                .child(ShimmerText::new(preview(trimmed, true)).id(eid("think-sh", k)).highlight_color(p.text).duration(Duration::from_millis(3000)))
                .into_any_element()
        } else if open {
            div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(i.t("thought")).into_any_element()
        } else {
            h_flex()
                .min_w_0()
                .gap(z(6.))
                .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(p.muted).child(i.t("thought")))
                .child(div().min_w_0().truncate().text_color(p.subtle).child(preview(trimmed, false)))
                .into_any_element()
        };
        v_flex()
            .w_full()
            .child(
                h_flex()
                    .id(eid("th", k))
                    .gap(z(6.))
                    .py(z(2.))
                    .min_w_0()
                    .text_size(z(14.))
                    .line_height(z(20.))
                    .text_color(p.subtle)
                    .child(label)
                    .when(!trimmed.is_empty(), |d| {
                        d.cursor_pointer()
                            .hover(move |st| st.text_color(p.text))
                            .child(icon(if open { ph!("caret-down") } else { ph!("caret-right") }, IC_SM, p.subtle))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, idx, cx)))
                    }),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .id(eid("thb", k))
                        .mt(z(4.))
                        .ml(z(4.))
                        .pl(z(12.))
                        .max_h(z(260.))
                        .overflow_y_scroll()
                        .border_l_2()
                        .border_color(p.line)
                        .text_size(z(13.5))
                        .line_height(z(20.))
                        .text_color(p.muted)
                        .child(self.md_view(eid("thmd", k), trimmed, cx)),
                )
            })
            .into_any_element()
    }

    /// A disclosure for consecutive tool calls. The live group shows its current step.
    fn steps(&self, s: &Session, from: usize, to: usize, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, from), *p);
        let items = &s.t.items[from..to];
        let tools: Vec<&Tool> = items.iter().filter_map(|x| if let Item::Tool(t) = x { Some(t) } else { None }).collect();
        // The turn this group belongs to ended if a TurnEnd follows before the next user message.
        let ended = s.t.items[to..].iter().take_while(|x| !matches!(x, Item::User { .. })).find_map(|x| if let Item::TurnEnd { secs, .. } = x { Some(*secs) } else { None });
        // Only the newest group is live; earlier ones in a running turn are settled.
        let live = ended.is_none() && s.running && to == s.t.items.len();
        // Groups share the first row's transcript index, but disclosure states are independent.
        let group = usize::MAX - 4 - from;
        let open = self.open.contains(&(sid, group)) ^ (self.view_mode == TranscriptView::Verbose);
        let base = format!("{}/", s.cwd.display());
        // Claude: live → the current step, shimmering; settled → a summary of what was done
        // ("Ran 4 commands, read 2 files, used backboard"). Time only past a minute.
        let label: AnyElement = if live {
            let current = tools.last().map(|t| tool_label(i, t, &base, &p, &eid("steps-sh", k)));
            let secs = s.turn_started.map_or(0, |t| t.elapsed().as_secs());
            h_flex()
                .gap(z(6.))
                .min_w_0()
                .children(current)
                .when(secs >= 60, |d| d.child(div().text_color(p.subtle).child(secs_text(secs))))
                .into_any_element()
        } else {
            let mut text = steps_summary(i, &tools);
            if let Some(secs) = ended.filter(|s| *s >= 60) {
                text = format!("{text} · {}", secs_text(secs));
            }
            div().min_w_0().truncate().child(text).into_any_element()
        };
        let header = h_flex()
            .id(eid("steps", k))
            .gap(z(6.))
            .rounded(z(5.))
            .py(z(2.))
            .cursor_pointer()
            .text_size(z(14.))
            .line_height(z(20.))
            .text_color(if open { p.text } else { p.muted })
            .hover(move |st| st.bg(p.hover).text_color(p.text))
            .child(label)
            .child(icon(if open { ph!("caret-down") } else { ph!("caret-right") }, 14., p.subtle))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, group, cx)));
        let mut list = v_flex().pt(z(4.)).pl(z(10.)).gap(z(2.)).border_l_1().border_color(p.line);
        if open {
            for (n, it) in items.iter().enumerate() {
                if let Item::Tool(t) = it {
                    list = list.child(self.tool(s, from + n, t, &p, cx));
                }
            }
        }
        v_flex().w_full().child(header).child(reveal(eid("stepsc", key(sid, from)), open, list)).into_any_element()
    }

    /// The card for a call to one of Moe's own tools (None: draw the generic row).
    fn moe_card_for(&self, t: &Tool) -> Option<crate::moe_cards::MoeCard> {
        use crate::moe_cards::{Lookup, State};
        if t.server.as_deref() != Some("moe") {
            return None;
        }
        let state = match t.status {
            ToolStatus::Pending | ToolStatus::Running => State::Live,
            ToolStatus::Done => State::Done,
            ToolStatus::Failed => State::Failed,
        };
        let card_title = |n: i64| self.cards_by_id.get(&n).map(|c| c.title.clone());
        let session_card = |sid: u64| self.sessions.iter().find(|s| s.id == sid).and_then(|s| s.card_id);
        crate::moe_cards::card(t.name.as_deref()?, t.input.as_ref().unwrap_or(&serde_json::Value::Null), &t.output, state, &Lookup { card_title: &card_title, session_card: &session_card })
    }

    /// A Moe card row: icon, headline, card title, lane chip(s); a note under it (2 lines, all of
    /// it when open). A click focuses the card or session; the caret opens the details.
    fn moe_card_header(&self, c: &crate::moe_cards::MoeCard, k: u64, open: bool, sid: u64, idx: usize, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        use crate::moe_cards::Target;
        let (i, p) = (&self.i18n, *p);
        let args: Vec<(&str, moe_i18n::Value)> = c.args.iter().map(|(n, v)| (*n, if *n == "what" && v.starts_with("mc-") { i.t(v).into() } else { v.clone().into() })).collect();
        let headline = i.ta(&c.key, &args).trim_end().to_string();
        let tint = if c.failed { p.red } else { p.muted };
        let chip = |lane: &str| {
            let a = crate::board_view::lane_accent(lane, &p);
            div().flex_none().px(z(7.)).rounded_full().text_size(z(12.)).text_color(a).bg(a.opacity(0.14)).child(i.t(&format!("lane-{lane}")))
        };
        let target = c.target.clone();
        let headline_el: AnyElement = if c.live {
            ShimmerText::new(headline).id(eid("mc-sh", k)).highlight_color(p.text).duration(Duration::from_millis(3000)).into_any_element()
        } else {
            headline.into_any_element()
        };
        let main = h_flex()
            .id(eid("mc", k))
            .flex_1()
            .min_w_0()
            .gap(z(8.))
            .when(target.is_some(), gpui::Styled::cursor_pointer)
            .child(icon(c.icon, 15., tint))
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(if c.failed { p.red } else { p.text }).child(headline_el))
            .when_some(c.title.clone(), |d, t| d.child(div().min_w_0().truncate().text_color(p.muted).child(t)))
            .when_some(c.lane.clone(), |d, (from, to)| {
                d.when(!from.is_empty(), |d| d.child(chip(&from)).child(icon(ph!("caret-right"), 12., p.subtle))).child(chip(&to))
            })
            .on_click(cx.listener(move |this, _, _, cx| match &target {
                Some(Target::Card(n)) => this.open_card_ref(*n, cx),
                Some(Target::Session(s)) => {
                    this.board = None;
                    this.select(*s, cx);
                }
                None => {}
            }));
        let has_more = c.detail.is_some();
        v_flex()
            .w_full()
            .gap(z(3.))
            .px(z(10.))
            .py(z(6.))
            .rounded(z(8.))
            .border_1()
            .border_color(if c.failed { p.red.opacity(0.5) } else { p.line })
            .text_size(z(14.))
            .line_height(z(20.))
            .child(
                h_flex().gap(z(8.)).child(main).child(
                    div()
                        .id(eid("mc-caret", k))
                        .flex_none()
                        .cursor_pointer()
                        .child(icon(if open { ph!("caret-down") } else { ph!("caret-right") }, 14., p.subtle))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, idx, cx))),
                ),
            )
            .when_some(c.detail.clone(), |d, t| {
                d.child(div().ml(z(23.)).text_size(z(13.)).line_height(z(18.)).text_color(if c.failed { p.red } else { p.subtle }).when(!open, |d| d.line_clamp(2)).child(t)).when(!has_more, |d| d)
            })
            .into_any_element()
    }

    /// One step like Claude Code's: no icon, the label shimmering while it runs, "Failed" in red
    /// when it failed; open, it shows Input and Output.
    fn tool(&self, s: &Session, idx: usize, t: &Tool, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let (sid, k, p) = (s.id, key(s.id, idx), *p);
        let base = format!("{}/", s.cwd.display());
        let rel = |x: &str| x.replace(&base, "");
        let open = self.open.contains(&(sid, idx));
        let mono = cx.theme().mono_font_family.clone();
        let live = matches!(t.status, ToolStatus::Pending | ToolStatus::Running);
        let (rem, add) = t.diffs.iter().map(Diff::stats).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        let label = tool_label(i, t, &base, &p, &eid("tool-sh", k));
        // A running subagent: "<latest tool> · <count>", the name cut at 24 characters like Claude's.
        let activity = t.activity.as_ref().filter(|_| live).map(|(name, n)| {
            let name = if name.chars().count() > 24 { name.chars().take(23).collect::<String>() + "…" } else { name.clone() };
            format!("{name} · {n}")
        });
        let mcard = self.moe_card_for(t);
        let generic = h_flex()
            .id(eid("tool", k))
            .gap(z(8.))
            .min_h(z(24.))
            .cursor_pointer()
            .text_size(z(14.))
            .line_height(z(20.))
            .text_color(p.muted)
            .hover(move |st| st.text_color(p.text))
            .child(label)
            .when(t.status == ToolStatus::Failed, |d| d.child(div().flex_none().text_color(p.red).child(i.t("tool-failed"))))
            .when_some(activity, |d, a| d.child(div().flex_none().text_color(p.subtle).child(a)))
            .when(add + rem > 0, |d| {
                d.child(h_flex().gap(z(4.)).text_size(z(12.)).font_family(mono.clone()).child(div().text_color(p.green).child(format!("+{add}"))).child(div().text_color(p.red).child(format!("−{rem}"))))
            })
            .child(icon(if open { ph!("caret-down") } else { ph!("caret-right") }, 14., p.subtle))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, idx, cx)));
        let header: AnyElement = match &mcard {
            Some(c) => self.moe_card_header(c, k, open, sid, idx, &p, cx),
            None => generic.into_any_element(),
        };
        if !open {
            return v_flex().w_full().child(header).into_any_element();
        }
        let folder = format!("~/…/{} $", s.folder());
        let out_tail: String = {
            let lines: Vec<&str> = t.output.lines().collect();
            let from = lines.len().saturating_sub(400);
            lines[from..].join("\n")
        };
        let heading = |key: &str| div().text_size(z(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(i.t(key));
        let card = || v_flex().w_full().min_w_0().rounded(z(8.)).border_1().border_color(p.border).overflow_hidden().font_family(mono.clone()).text_size(z(13.)).line_height(z(19.));
        let has_output = !out_tail.is_empty() || !t.diffs.is_empty() || !t.images.is_empty();
        // Claude's result: "Input" (max-h-40) only when there is one, then "Output" (max-h 400 px).
        let body = v_flex()
            .w_full()
            .min_w_0()
            .mt(z(6.))
            .gap(z(6.))
            .when_some(t.command.clone(), |d, c| {
                d.child(heading("tool-input"))
                    .child(card().child(h_flex().id(eid("in", k)).max_h(z(160.)).overflow_y_scroll().items_start().gap(z(8.)).px(z(12.)).py(z(8.)).child(div().flex_none().text_color(p.subtle).child(folder)).child(div().min_w_0().child(c))))
            })
            .child(heading("tool-output"))
            .when(!has_output, |d| d.child(div().text_size(z(13.)).text_color(p.subtle).child(i.t(if live { "tool-waiting" } else { "tool-no-output" }))))
            .when(!out_tail.is_empty() && t.diffs.is_empty(), |d| {
                let output = out_tail.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                let mut block = gpui::StyleRefinement::default().rounded(z(8.)).max_h(z(400.));
                block.overflow.y = Some(gpui::Overflow::Scroll);
                d.child(TextView::html(eid("out", k), format!("<pre>{output}</pre>"))
                    .style(TextViewStyle::default().code_block(block)).selectable(true))
            })
            .when(!t.diffs.is_empty() || !t.images.is_empty(), |d| {
                d.child(card().children(t.diffs.iter().map(|df| diff_view(df, rel(&df.path), &p)))
                    .when(!t.images.is_empty(), |d| d.child(h_flex().p(z(10.)).gap(z(8.)).flex_wrap().children(t.images.iter().map(|im| self.thumb(im, 320., &p))))))
            });
        v_flex().w_full().child(header).child(body).into_any_element()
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
                    .child(icon(ph!("list-checks"), 15., p.muted))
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
                    StepStatus::Done => icon(ph!("check-circle"), 15., p.green).into_any_element(),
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
                .child(icon(ph!("shield"), 13., p.subtle))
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
                    .child(icon(ph!("shield"), 16., p.amber))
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

    fn artifact_card(&self, s: &Session, id: &str, version: u32, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let Some(a) = s.t.artifact(id, Some(version)) else { return div().into_any_element() };
        let i = &self.i18n;
        let p = *p;
        let (sid, id2) = (s.id, id.to_string());
        let open = self.layout_of(sid).is_some_and(|layout| {
            layout.shows(crate::tiles::Pane::Artifact)
                && self.selected_artifact(s).is_some_and(|a| a.id == id && a.version == version)
        });
        h_flex()
            .id(SharedString::from(format!("art-{sid}-{id}-{version}")))
            .w(z(332.))
            .max_w_full()
            .p(z(10.))
            .gap(z(10.))
            .rounded(z(8.))
            .border_1()
            .border_color(if open { p.acc } else { p.border })
            .bg(p.card)
            .cursor_pointer()
            .hover(move |st| st.border_color(p.subtle))
            .child(div().size(z(31.)).flex_none().rounded(z(6.)).bg(p.sel).flex().items_center().justify_center().child(icon(artifact_icon(&a.kind), 16., p.acc)))
            .child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .child(div().truncate().text_size(z(15.)).font_weight(FontWeight::MEDIUM).child(a.title.clone()))
                    .child(div().text_size(z(13.)).text_color(p.subtle).child(format!("{} · v{}", i.t(&format!("art-{}", a.kind)), a.version))),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.show_artifact(sid, id2.clone(), Some(version), cx);
            }))
            .into_any_element()
    }

    fn selected_artifact<'a>(&self, session: &'a Session) -> Option<&'a Artifact> {
        self.layout_of(session.id).and_then(|l| l.artifact.as_ref())
            .and_then(|(id, v)| session.t.artifact(id, *v))
            .or_else(|| session.t.artifacts.last())
    }

    /// The session artifact inside the same resizable dock as the other panes.
    pub(crate) fn artifact_panel(&self, sid: u64, p: &Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.sessions.iter().find(|s| s.id == sid)?;
        let a = self.selected_artifact(s)?;
        let versions: Vec<u32> = s.t.artifacts.iter().filter(|x| x.id == a.id).map(|x| x.version).collect();
        let mut seen = std::collections::HashSet::new();
        let artifacts: Vec<_> = s.t.artifacts.iter().rev().filter(|x| seen.insert(&x.id))
            .map(|x| (x.id.clone(), x.title.clone(), x.id == a.id)).collect();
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
        let active_version = a.version;
        let artifact_entity = cx.entity();
        let version_entity = artifact_entity.clone();
        Some(
            v_flex()
                .size_full()
                .min_w_0()
                .min_h_0()
                .child(
                    h_flex()
                        .h(z(35.))
                        .flex_none()
                        .px(z(10.))
                        .gap(z(6.))
                        .border_b_1()
                        .border_color(p.line)
                        .child(div().flex_1().min_w_0().truncate().text_size(z(14.)).font_weight(FontWeight::MEDIUM).child(a.title.clone()))
                        .when(artifacts.len() > 1, |d| d.child(
                            Button::new("art-switch").ghost().xsmall().icon(Icon::empty().path(ph!("caret-down")))
                                .tooltip(i.t("art-switch"))
                                .dropdown_menu(move |mut menu, _, _| {
                                    for (id, title, checked) in &artifacts {
                                        let (e, id) = (artifact_entity.clone(), id.clone());
                                        menu = menu.item(PopupMenuItem::new(title.clone()).checked(*checked).on_click(move |_, _, cx| {
                                            e.update(cx, |m, cx| m.show_artifact(sid, id.clone(), None, cx));
                                        }));
                                    }
                                    menu
                                }),
                        ))
                        .when(versions.len() > 1, |d| d.child(
                            Button::new("art-versions").ghost().xsmall().label(format!("v{active_version}"))
                                .tooltip(i.t("art-versions"))
                                .dropdown_menu(move |mut menu, _, _| {
                                    for &v in versions.iter().rev() {
                                        let (e, id) = (version_entity.clone(), cid.clone());
                                        menu = menu.item(PopupMenuItem::new(format!("v{v}")).checked(v == active_version).on_click(move |_, _, cx| {
                                            e.update(cx, |m, cx| m.show_artifact(sid, id.clone(), Some(v), cx));
                                        }));
                                    }
                                    menu
                                }),
                        ))
                        .when_some(html, |d, (content, kind)| {
                            d.child(Button::new("art-browser").ghost().xsmall().icon(Icon::empty().path(ph!("globe-simple"))).tooltip(i.t("art-open-browser")).on_click(move |_, _, _| open_in_browser(&content, &kind)))
                        })
                        .child(Button::new("art-copy").ghost().xsmall().icon(Icon::empty().path(ph!("copy-simple"))).tooltip(i.t("act-copy-content")).on_click(move |_, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()));
                        })),
                )
                .child(div().id("art-body").flex_1().min_h_0().overflow_y_scroll().p(z(16.)).text_size(z(14.)).child(body))
                .into_any_element(),
        )
    }

    // ---- bottom: plugin bands + composer -----------------------------------

    /// Bands plugins drew (chips, buttons, metrics, notice), above the composer.
    /// The agent's plugin band, drawn from the tree Claude Code's engine renders for
    /// Claude Desktop (Box / Text / Button / Svg); presses go back by handle.
    fn agent_band(&self, p: &Pal, gutter: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let Some(tree) = self.cur().and_then(|s| s.t.above_prompt.as_ref()) else { return div().into_any_element() };
        let mut n = 0;
        let Some(body) = self.ui_node(tree, &mut n, p, cx) else { return div().into_any_element() };
        div()
            .w_full()
            .max_w(z(COLUMN) + gutter * 2.)
            .mx_auto()
            .px(gutter)
            .pb(z(6.))
            // Desktop: body 0.875rem, at most 11 lines + 40px tall, scrolling past that.
            .child(div().id("agent-band").w_full().min_w_0().rounded(z(10.)).border_1().border_color(p.line).bg(p.fill).px(z(12.)).py(z(8.)).max_h(z(11. * 20. + 40.)).overflow_y_scroll().text_size(z(14.)).line_height(z(20.)).text_color(p.text).child(body))
            .into_any_element()
    }

    /// Claude Desktop's note layout (band-layout.js m_/s_/o_): a row of texts then buttons, or a
    /// column ending in a row of buttons, becomes copy that wraps plus an actions group (gap-sm,
    /// wrapping under the copy when narrow). role=dismiss leaves the actions as the × at the
    /// right; for the you-should-know plugin (Desktop's keepsButtonsInView) dimColor buttons go
    /// into a ⋯ menu and the first word run becomes the title line above text-secondary copy.
    fn ui_note(&self, node: &serde_json::Value, n: &mut u64, p: &Pal, cx: &mut Context<Self>) -> Option<AnyElement> {
        use serde_json::Value;
        let (copy, btns) = note_split(node)?;
        let keeps = btns.iter().any(|b| b["press"]["plugin"].as_str().is_some_and(|s| s.contains("you-should-know")));
        let dismiss = btns.iter().find(|b| b["props"]["role"] == "dismiss");
        let (more, acts): (Vec<&Value>, Vec<&Value>) = btns.iter().filter(|b| b["props"]["role"] != "dismiss").partition(|b| keeps && b["props"]["dimColor"] == true);

        let gap = z(8.); // --cds-gap-sm
        let mut actions = h_flex().flex_none().flex_wrap().items_center().gap(gap).max_w_full().children(acts.iter().filter_map(|b| self.ui_node(b, n, p, cx)));
        if !more.is_empty() {
            *n += 1;
            let entity = cx.entity();
            let items: Vec<(String, String, u64)> = more.iter().filter_map(|b| Some((ui_text(b), b["press"]["plugin"].as_str()?.to_string(), b["press"]["handle"].as_u64()?))).collect();
            actions = actions.child(Button::new(eid("agent-more", *n)).ghost().xsmall().icon(Icon::empty().path(ph!("dots-three"))).tooltip(self.i18n.t("band-more")).dropdown_menu(move |mut menu, _, _| {
                for (label, plugin, h) in &items {
                    let (e, plugin, h) = (entity.clone(), plugin.clone(), *h);
                    menu = menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, cx| e.read(cx).agent_ui_press(&plugin, h)));
                }
                menu
            }));
        }

        let titled = keeps.then(|| note_title(copy[0])).flatten();
        let mut inner = v_flex().flex_1().min_w_0().gap(z(5.));
        if let Some((title, first)) = titled {
            inner = inner
                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title))
                .child(div().id(eid("note-copy", *n)).w_full().min_w_0().max_h(z(140.)).overflow_y_scroll().text_color(p.muted)
                    .child(ui_paragraph(&[&first], p))
                    .children(copy[1..].iter().map(|c| ui_paragraph(&[c], p))));
        } else {
            inner = inner.child(ui_paragraph(&copy, p));
        }
        let inner = inner.child(actions).into_any_element();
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
                d.when(props["flexGrow"].as_f64().unwrap_or(0.) > 0., gpui::Styled::flex_1)
                    .when(props["alignItems"] == "center", gpui::Styled::items_center)
                    .children(kids(self, n, cx))
                    .into_any_element()
            }
            "Text" => {
                // Shape styled runs together so even truncate-end stays one continuous line.
                let truncate = props["wrap"] == "truncate-end";
                return Some(div().min_w_0().w_full().when(truncate, gpui::Styled::truncate).child(ui_paragraph(&[node], p)).into_any_element());
            }
            "Button" if props["role"] == "dismiss" => {
                *n += 1;
                let (plugin, handle) = (node["press"]["plugin"].as_str().unwrap_or_default().to_string(), node["press"]["handle"].as_u64());
                Button::new(eid("agent-x", *n))
                    .ghost()
                    .xsmall()
                    .icon(Icon::empty().path(ph!("x")))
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

    fn bands(&self, p: &Pal, gutter: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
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
            .max_w(z(COLUMN) + gutter * 2.)
            .mx_auto()
            .px(gutter)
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
                    .with_animation(SharedString::from(format!("band-{plugin}-{id}")), Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()), gpui::Styled::opacity)
            }))
            .into_any_element()
    }

    /// The model picker: engine (before the first turn), model and effort in one menu.
    fn model_picker(&self, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let i = &self.i18n;
        let entity = cx.entity();
        let (agent, models, model, effort, locked) = match self.cur() {
            Some(s) => {
                let locked = s.client.is_some() || s.acp_id.is_some() || s.running || s.t.usage.turns > 0;
                (s.agent, s.models.clone(), s.model.clone(), s.effort.clone(), locked)
            }
            None => (self.agent, crate::session::default_models(self.agent), self.new_model.clone(), self.new_effort.clone(), false),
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
            menu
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

    fn composer(&self, p: &Pal, gutter: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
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
        let send = div()
            .id("send")
            .size(z(28.))
            .flex_none()
            .rounded(z(8.))
            .flex()
            .items_center()
            .justify_center()
            .when(!empty, |d| {
                d.bg(p.text)
                    .cursor_pointer()
                    .hover(move |st| st.opacity(0.88))
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
            })
            .when(empty, |d| d.bg(p.hover.opacity(0.5)))
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(send_tip.clone()).build(window, cx))
            .child(icon(ph!("arrow-up"), IC_SM, if empty { p.subtle.opacity(0.55) } else { p.content }));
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
        let slash_list = Some(self.slash_items(cx)).filter(|c| !c.is_empty()).map(|cmds| {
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
                        .child(div().flex_none().text_size(z(14.)).text_color(p.text).child(format!("/{}", c.name)))
                        .child(div().min_w_0().truncate().text_size(z(13.)).text_color(p.subtle).child(desc))
                        .on_click(cx.listener(move |this, _, window, cx| this.slash_pick(n, window, cx))),
                );
            }
            list
        });
        let cur_folder = self.cur().map_or_else(
            || self.cwd.file_name().map_or_else(|| self.cwd.display().to_string(), |n| n.to_string_lossy().into_owned()),
            Session::folder,
        );
        let cur_branch = self.cur().and_then(|s| s.branch_name.clone());
        let can_pick_folder = self.cur().is_none();
        let attach_btn = cds_icon_btn("attach", ph!("plus"), IC_MD, false, true, i.t("attach"), p)
            .size(z(28.))
            .rounded(z(8.))
            .on_click(cx.listener(|this, _, _, cx| this.pick_images(cx)));
        // New Claude Code composer: clean floating rounded input pill + external chin bar beneath.
        div()
            .w_full()
            .max_w(z(COLUMN) + gutter * 2.)
            .mx_auto()
            .px(gutter)
            .pt(z(6.))
            .pb(z(10.))
            .when_some(slash_list, gpui::ParentElement::child)
            .children(self.queue_band(&p, cx))
            .child(
                v_flex()
                    .id("composer")
                    .key_context("Composer")
                    .rounded(z(14.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.card)
                    .shadow(p.card_shadow())
                    .overflow_hidden()
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.attach_paths(paths.paths(), cx)))
                    .capture_action(cx.listener(|this, _: &input::MoveUp, _, cx| this.slash_key(cx, |t, cx| t.slash_move(-1, cx))))
                    .capture_action(cx.listener(|this, _: &input::MoveDown, _, cx| this.slash_key(cx, |t, cx| t.slash_move(1, cx))))
                    .capture_action(cx.listener(|this, _: &input::Escape, _, cx| {
                        this.slash_key(cx, |t, cx| {
                            t.slash_open = false;
                            cx.notify();
                        });
                    }))
                    .capture_action(cx.listener(|this, _: &input::Enter, window, cx| {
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
                                    .child(Textarea::new(&self.composer).appearance(false)),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(z(4.))
                                    .when(running, |d| d.child(stop))
                                    .when(!running || !empty, |d| d.child(send)),
                            ),
                    ),
            )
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

    fn idle_compact_row(&self, s: &Session) -> Option<(String, String, bool)> {
        use crate::session::IdleCompactState;
        let i = &self.i18n;
        let now = std::time::SystemTime::now();
        let label = i.t("idle-compact-label");
        match s.idle_compact_state(self.idle_compaction_enabled, self.claude_limits.as_ref(), now) {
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

    fn limit_rows(&self) -> Option<Vec<LimitRow>> {
        let lim = self.claude_limits.as_ref()?;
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
        div()
            .id("composer-ctx-ring")
            .size(z(26.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .hover(move |st| st.bg(p.hover))
            .tooltip(move |_, cx| cx.new(|_| popover.clone()).into())
            .child(img(context_ring_img(pct, &p)).size(z(16.)))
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

/// Authoritative context window usage: prefers `get_context_usage` (`s.t.context`) over raw
/// `usage_update` so the ring percentage and token breakdown never disagree.
fn session_context_usage(s: &Session) -> (u64, u64, f32) {
    if let Some(c) = &s.t.context
        && c.max > 0
    {
        return (c.total, c.max, (c.total as f32 / c.max as f32).clamp(0., 1.));
    }
    let u = &s.t.usage;
    let pct = if u.ctx_size > 0 { (u.ctx_used as f32 / u.ctx_size as f32).clamp(0., 1.) } else { 0. };
    (u.ctx_used, u.ctx_size, pct)
}

#[derive(Clone)]
struct LimitRow {
    label: String,
    pct: f32,
    reset: Option<String>,
}

fn render_limit_rows(rows: &[LimitRow], p: &Pal) -> impl IntoElement {
    v_flex().gap(z(7.)).children(rows.iter().map(|r| {
        let pct = r.pct.clamp(0., 1.);
        let bar_color = if pct >= 0.90 { p.red } else if pct >= 0.70 { p.amber } else { p.acc };
        v_flex()
            .gap(z(3.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(z(6.))
                    .text_size(z(11.5))
                    .child(div().text_color(p.muted).child(r.label.clone()))
                    .child(
                        h_flex()
                            .gap(z(6.))
                            .items_center()
                            .when_some(r.reset.clone(), |d, rs| d.child(div().text_size(z(11.)).text_color(p.subtle).child(rs)))
                            .child(div().font_weight(FontWeight::MEDIUM).text_color(bar_color).child(format!("{:.0}%", pct * 100.))),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(z(4.))
                    .rounded_full()
                    .bg(p.fill)
                    .overflow_hidden()
                    .child(div().h_full().w(relative(pct)).rounded_full().bg(bar_color)),
            )
    }))
}

/// Rich hover popover for the composer's context ring (mirrors Claude Desktop's Context window + Usage limits popover).
#[derive(Clone)]
struct ContextPopover {
    pct: f32,
    ctx_used: u64,
    ctx_size: u64,
    categories: Vec<(String, u64, String, String)>,
    idle_compact: Option<(String, String, bool)>,
    limits: Vec<LimitRow>,
    limits_title: String,
    cost: Option<String>,
    tokens: u64,
    turns: u32,
    elapsed_secs: u64,
    title: String,
    send_hint: String,
    used_label: String,
    tokens_label: String,
    turns_label: String,
}

impl Render for ContextPopover {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let pct = self.pct.clamp(0., 1.);
        let bar_color = if pct > 0.8 { p.red } else if pct > 0.6 { p.amber } else { p.acc };
        let cat_color = |name: &str| match name {
            "Messages" => p.acc,
            "MCP tools" => gpui::hsla(0.06, 0.75, 0.55, 1.),
            "System tools" => p.green,
            "Skills" => p.amber,
            _ => p.subtle,
        };
        let has_data = self.ctx_size > 0 || !self.categories.is_empty();
        let max = self.ctx_size.max(1) as f64;
        let summary = if self.ctx_size > 0 {
            format!("{} / {}", tokens_text(self.ctx_used), tokens_text(self.ctx_size))
        } else {
            String::new()
        };
        let stats = [
            self.cost.clone(),
            (self.tokens > 0).then(|| format!("{} {}", tokens_text(self.tokens), self.tokens_label)),
            (self.turns > 0).then(|| self.turns_label.clone()),
            (self.elapsed_secs > 0).then(|| secs_text(self.elapsed_secs)),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");

        let mut bar = h_flex().w_full().h(z(5.)).rounded_full().bg(p.fill).overflow_hidden();
        if !self.categories.is_empty() {
            for (name, tok, kind, _) in &self.categories {
                if kind == "used" && *tok > 0 {
                    bar = bar.child(div().h_full().w(relative((*tok as f64 / max) as f32)).bg(cat_color(name)));
                }
            }
        } else if pct > 0. {
            bar = bar.child(div().h_full().w(relative(pct)).bg(bar_color));
        }

        v_flex()
            .w(z(268.))
            .p(z(12.))
            .gap(z(8.))
            .rounded(z(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.card)
            .shadow(p.card_shadow())
            .text_color(p.text)
            .child(
                h_flex()
                    .w_full()
                    .items_baseline()
                    .justify_between()
                    .gap(z(8.))
                    .child(div().text_size(z(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(self.title.clone()))
                    .when(has_data, |d| {
                        d.child(
                            h_flex()
                                .gap(z(6.))
                                .text_size(z(12.))
                                .child(div().font_weight(FontWeight::MEDIUM).text_color(bar_color).child(self.used_label.clone()))
                                .when(!summary.is_empty(), |d| d.child(div().text_color(p.subtle).child(summary))),
                        )
                    }),
            )
            .when(has_data, |d| d.child(bar))
            .when(!has_data, |d| {
                d.child(div().text_size(z(12.5)).text_color(p.muted).child(self.send_hint.clone()))
            })
            .when(!self.categories.is_empty(), |d| {
                d.child(v_flex().gap(z(4.)).pt(z(2.)).children(self.categories.iter().map(|(name, tok, kind, label)| {
                    let pct_s = if kind == "deferred" { "—".to_string() } else { format!("{:.1}%", *tok as f64 / max * 100.) };
                    h_flex()
                        .gap(z(7.))
                        .text_size(z(12.))
                        .child(div().size(z(8.)).rounded(z(2.)).flex_none().bg(if kind == "free" { p.fill } else { cat_color(name) }))
                        .child(div().flex_1().min_w_0().truncate().text_color(p.muted).child(label.clone()))
                        .child(div().text_color(p.subtle).child(tokens_text(*tok)))
                        .child(div().w(z(38.)).text_right().text_color(p.subtle).child(pct_s))
                })))
            })
            .when_some(self.idle_compact.clone(), |d, (lbl, val, accent)| {
                d.child(
                    h_flex()
                        .pt(z(2.))
                        .gap(z(8.))
                        .text_size(z(12.))
                        .child(div().flex_1().min_w_0().truncate().text_color(p.subtle).child(lbl))
                        .child(div().text_color(if accent { p.acc } else { p.muted }).child(val)),
                )
            })
            .when(!self.limits.is_empty(), |d| {
                d.child(div().h(z(1.)).bg(p.line))
                    .child(div().text_size(z(12.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(self.limits_title.clone()))
                    .child(render_limit_rows(&self.limits, &p))
            })
            .when(!stats.is_empty(), |d| {
                d.child(div().h(z(1.)).bg(p.line))
                    .child(div().text_size(z(11.5)).text_color(p.subtle).child(stats))
            })
    }
}

/// Rich hover popover for `#<id>` task/card references in chat, sidebar, and title bar.
#[derive(Clone)]
struct CardPopover {
    id: i64,
    title: String,
    lane: String,
    lane_label: String,
    urgent: bool,
    urgent_label: String,
    project: String,
    note: Option<String>,
    spec: Option<String>,
    branch: Option<String>,
    external_id: Option<String>,
    worker: Option<(String, String, bool)>,
    click_hint: String,
}

impl Render for CardPopover {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let mono = cx.theme().mono_font_family.clone();
        let lane_color = match self.lane.as_str() {
            "building" => p.acc,
            "validating" => p.acc.opacity(0.85),
            "needs_you" => p.amber,
            "ready" => p.green,
            "done" => p.green.opacity(0.8),
            _ => p.subtle,
        };
        let body_spec = if self.note.is_none() { self.spec.clone() } else { None };
        v_flex()
            .w(z(316.))
            .p(z(12.))
            .gap(z(8.))
            .rounded(z(11.))
            .bg(p.card)
            .border_1()
            .border_color(if self.urgent { p.red.opacity(0.45) } else { p.border })
            .shadow(p.card_shadow())
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(z(6.))
                    .child(
                        div()
                            .flex_none()
                            .font_family(mono.clone())
                            .text_size(z(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.acc)
                            .child(format!("#{}", self.id)),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .px(z(7.))
                            .py(z(1.5))
                            .gap(z(5.))
                            .items_center()
                            .rounded_full()
                            .bg(lane_color.opacity(if p.dark { 0.16 } else { 0.12 }))
                            .child(div().size(z(6.)).rounded_full().bg(lane_color))
                            .child(
                                div()
                                    .text_size(z(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(lane_color)
                                    .child(self.lane_label.clone()),
                            ),
                    )
                    .when(self.urgent, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px(z(6.))
                                .py(z(1.5))
                                .rounded_full()
                                .bg(p.red.opacity(if p.dark { 0.16 } else { 0.12 }))
                                .text_size(z(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.red)
                                .child(self.urgent_label.clone()),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .max_w(z(100.))
                            .truncate()
                            .text_size(z(11.))
                            .text_color(p.subtle)
                            .child(self.project.clone()),
                    ),
            )
            .child(
                div()
                    .text_size(z(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(z(18.5))
                    .text_color(p.text)
                    .line_clamp(2)
                    .child(self.title.clone()),
            )
            .when_some(self.note.clone(), |d, note| {
                d.child(
                    div()
                        .pl(z(8.))
                        .border_l_2()
                        .border_color(lane_color.opacity(0.55))
                        .text_size(z(12.))
                        .line_height(z(16.5))
                        .text_color(p.muted)
                        .line_clamp(3)
                        .child(note),
                )
            })
            .when_some(body_spec, |d, spec| {
                d.child(
                    div()
                        .text_size(z(12.))
                        .line_height(z(16.5))
                        .text_color(p.subtle)
                        .line_clamp(3)
                        .child(spec),
                )
            })
            .child(
                h_flex()
                    .w_full()
                    .pt(z(6.))
                    .border_t_1()
                    .border_color(p.line)
                    .items_center()
                    .gap(z(8.))
                    .when_some(self.branch.clone(), |d, br| {
                        d.child(
                            h_flex()
                                .min_w_0()
                                .px(z(6.))
                                .py(z(1.5))
                                .gap(z(4.))
                                .items_center()
                                .rounded(z(5.))
                                .bg(p.fill)
                                .child(icon(ph!("git-branch"), 11., p.subtle))
                                .child(
                                    div()
                                        .max_w(z(110.))
                                        .truncate()
                                        .font_family(mono.clone())
                                        .text_size(z(10.5))
                                        .text_color(p.muted)
                                        .child(br),
                                ),
                        )
                    })
                    .when_some(self.worker.clone(), |d, (code, st, active)| {
                        d.child(
                            h_flex()
                                .flex_none()
                                .gap(z(4.))
                                .items_center()
                                .child(img(format!("agents/{code}.svg")).size(z(12.)).flex_none())
                                .when(active, |d| d.child(div().size(z(5.)).rounded_full().bg(p.acc)))
                                .child(div().text_size(z(11.)).text_color(if active { p.text } else { p.subtle }).child(st)),
                        )
                    })
                    .when_some(self.external_id.clone(), |d, ext| {
                        d.child(
                            h_flex()
                                .flex_none()
                                .gap(z(3.))
                                .items_center()
                                .child(icon(ph!("bookmark-simple"), 11., p.subtle))
                                .child(div().font_family(mono.clone()).text_size(z(10.5)).text_color(p.subtle).child(ext)),
                        )
                    })
                    .child(div().flex_1())
                    .child(div().flex_none().text_size(z(10.5)).text_color(p.subtle).child(self.click_hint.clone())),
            )
    }
}

/// Cached SVG progress ring for context use (zero per-frame string formatting or resvg re-rasterization).
fn context_ring_img(pct: f32, p: &Pal) -> Arc<gpui::Image> {
    let pct_u8 = (pct.clamp(0., 1.) * 100.).round() as u8;
    let key = (pct_u8, p.dark);
    thread_local! {
        static RING_CACHE: RefCell<HashMap<(u8, bool), Arc<gpui::Image>>> = RefCell::new(HashMap::new());
    }
    RING_CACHE.with(|cache| {
        if let Some(img) = cache.borrow().get(&key) {
            return img.clone();
        }
        let f = f32::from(pct_u8) / 100.;
        let color = if f > 0.8 { p.red } else if f > 0.6 { p.amber } else { p.acc };
        let len = 2. * std::f32::consts::PI * 7.;
        let hex = |h: Hsla| {
            let c = gpui::Rgba::from(h);
            format!("#{:02x}{:02x}{:02x}", (c.r * 255.) as u8, (c.g * 255.) as u8, (c.b * 255.) as u8)
        };
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40" viewBox="0 0 20 20"><circle cx="10" cy="10" r="7" fill="none" stroke="{}" stroke-opacity="0.22" stroke-width="2.4"/><circle cx="10" cy="10" r="7" fill="none" stroke="{}" stroke-width="2.4" stroke-linecap="round" stroke-dasharray="{:.2} {:.2}" transform="rotate(-90 10 10)"/></svg>"#,
            hex(p.text),
            hex(color),
            len * f,
            len
        );
        let image = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, svg.into_bytes()));
        cache.borrow_mut().insert(key, image.clone());
        image
    })
}

/// A small progress ring for context use (inspector & composer).
fn context_ring(pct: f32, p: &Pal) -> AnyElement {
    div().size(z(26.)).flex().items_center().justify_center().child(img(context_ring_img(pct, p)).size(z(16.))).into_any_element()
}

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

/// A step's label like Claude Code's: a quiet verb ("Ran", "Read", "Failed to read"; shimmering
/// while it runs) and the subject in full ink: a command's description or the command, a file, a
/// subagent's description. Other tools (MCP calls say "Used …" themselves) are one text.
fn tool_label(i: &moe_i18n::I18n, t: &Tool, base: &str, p: &Pal, id: &ElementId) -> AnyElement {
    let text = tool_text(i, t, base);
    let agent = t.title.strip_prefix("Agent: ");
    let (verb, meta) = match t.kind.as_str() {
        _ if t.server.is_some() => (None, text),
        _ if let Some(d) = agent => (Some("verb-agent"), one_line(d)),
        "execute" => (Some("verb-ran"), text),
        "read" | "edit" => {
            let meta = text.split_once(' ').map_or(text.as_str(), |(_, r)| r).to_string();
            (Some(if t.kind == "read" { "verb-read" } else { "verb-edited" }), meta)
        }
        _ => (None, text),
    };
    let live = matches!(t.status, ToolStatus::Pending | ToolStatus::Running);
    let shimmer = |s: String| ShimmerText::new(s).id(id.clone()).highlight_color(p.text).duration(Duration::from_millis(3000));
    let Some(verb) = verb else {
        return div().min_w_0().truncate().when(live, |d| d.child(shimmer(meta.clone()))).when(!live, |d| d.child(meta.clone())).into_any_element();
    };
    let verb = i.t(&match t.status {
        ToolStatus::Failed => format!("{verb}-failed"),
        ToolStatus::Pending | ToolStatus::Running => format!("{verb}-live"),
        ToolStatus::Done => verb.to_string(),
    });
    h_flex()
        .gap(z(5.))
        .min_w_0()
        .child(div().flex_none().text_color(p.subtle).when(live, |d| d.child(shimmer(verb.clone()))).when(!live, |d| d.child(verb.clone())))
        .child(div().min_w_0().truncate().text_color(p.text).child(meta))
        .into_any_element()
}

/// Claude Code's caption for a settled group of steps: "Ran 3 commands, read 2 files, used a tool",
/// a failure as "(1 failed)" on its part, past 3 parts "and 4 more actions".
fn steps_summary(i: &moe_i18n::I18n, tools: &[&Tool]) -> String {
    use moe_core::StepWork as W;
    let failed = |meta: String, n: usize| if n == 0 { meta } else { i.ta("sum-failed", &[("meta", meta.into()), ("n", n.into())]) };
    let (parts, more) = moe_core::step_counts(tools);
    let mut words: Vec<String> = parts
        .iter()
        .map(|c| {
            let n = ("n", c.n.into());
            let meta = match &c.work {
                W::Commands => i.ta("sum-ran", &[n]),
                W::Reads => i.ta("sum-read", &[n]),
                W::Edits => i.ta("sum-edited", &[n]),
                W::Searches => i.t("sum-searched"),
                W::Fetches => i.ta("sum-fetched", &[n]),
                W::Subagents => i.ta("sum-agents", &[n]),
                W::Server(s) => i.ta("sum-used", &[n, ("name", s.clone().into())]),
                W::Tools => i.ta("sum-other", &[n]),
            };
            failed(meta, c.failed)
        })
        .collect();
    words.extend(more.map(|m| failed(i.ta("sum-more", &[("n", m.n.into())]), m.failed)));
    let s = words.join(", ");
    let mut c = s.chars();
    c.next().map_or(s.clone(), |f| f.to_uppercase().chain(c).collect())
}

fn artifact_icon(kind: &str) -> &'static str {
    match kind {
        "chart" => ph!("database"),
        "svg" | "mermaid" => ph!("tree-structure"),
        "diff" => ph!("git-merge"),
        "code" | "html" => ph!("terminal-window"),
        _ => ph!("file-text"),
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
    fn queue_thumbs_cap_at_three() {
        assert_eq!([0, 1, 3, 4, 7].map(super::extra_thumbs), [0, 0, 0, 1, 4]);
    }

    #[test]
    fn legacy_error_text_deduplicates_and_preserves_normal_text() {
        let dup = "You've hit your 5-hour limit · resets 9pm\n\n**Error:** You've hit your 5-hour limit · resets 9pm";
        assert_eq!(super::legacy_error_text(dup), Some("You've hit your 5-hour limit · resets 9pm"));
        assert_eq!(super::legacy_error_text("**Error:** Connection lost"), Some("Connection lost"));
        assert_eq!(super::legacy_error_text("Normal answer\n\n**Error:** Different"), None);
        assert_eq!(super::legacy_error_text("Just normal markdown"), None);
    }

    #[test]
    fn svg_dark_rules_only_in_dark() {
        let s = "<style>.v{fill:#000}@media (prefers-color-scheme:dark){.v{fill:#fff}.d{stroke:#fff}}</style>";
        assert_eq!(super::svg_for_theme(s, false), "<style>.v{fill:#000}</style>");
        assert_eq!(super::svg_for_theme(s, true), "<style>.v{fill:#000}.v{fill:#fff}.d{stroke:#fff}</style>");
    }

    #[test]
    fn steps_summary_reads_like_claude() {
        use moe_core::{Tool, ToolStatus};
        use moe_i18n::{I18n, Lang};
        let t = |kind: &str, status| Tool { id: String::new(), title: "x".into(), kind: kind.into(), status, command: None, output: String::new(), diffs: vec![], images: vec![], server: None, name: None, input: None, activity: None };
        let ok = ToolStatus::Done;
        let ts = [t("execute", ok), t("read", ok), t("execute", ToolStatus::Failed), t("read", ok), t("execute", ok), t("other", ok)];
        let refs: Vec<&Tool> = ts.iter().collect();
        assert_eq!(super::steps_summary(&I18n::new(Lang::En), &refs), "Ran 3 commands (1 failed), read 2 files, used a tool");
        assert_eq!(super::steps_summary(&I18n::new(Lang::PtBr), &refs), "Executou 3 comandos (1 com falha), leu 2 arquivos, usou 1 ferramenta");
        let many = [t("execute", ok), t("read", ok), t("edit", ok), t("search", ok), t("fetch", ok)];
        let refs: Vec<&Tool> = many.iter().collect();
        assert_eq!(super::steps_summary(&I18n::new(Lang::PtBr), &refs), "Executou 1 comando, leu 1 arquivo, editou 1 arquivo, e mais 2 ações");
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

/// Hover card for a thumbnail: the picture up to 320 px, aspect ratio kept.
struct ImgPreview(Arc<gpui::Image>, Pal);

impl Render for ImgPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().p(z(4.)).rounded(z(10.)).bg(self.1.card).border_1().border_color(self.1.border).shadow(self.1.card_shadow())
            .child(img(self.0.clone()).max_w(z(320.)).max_h(z(320.)).object_fit(ObjectFit::Contain))
    }
}

/// Full size: Moe has no overlay to reuse, so the system viewer opens the picture.
fn open_image(image: &Img) {
    let ext = match image.mime.as_str() { "image/jpeg" => "jpg", "image/gif" => "gif", "image/webp" => "webp", _ => "png" };
    let dir = std::env::temp_dir().join("moe-images");
    let path = dir.join(format!("{:x}.{ext}", image.bytes.iter().fold(image.bytes.len(), |h, b| h.wrapping_mul(31).wrapping_add(*b as usize))));
    match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, &*image.bytes)) {
        Ok(()) => drop(std::process::Command::new("open").arg(&path).spawn()),
        Err(e) => tracing::warn!(error = %e, "image not written"),
    }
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
            // The workspace bar stays above the scrollable columns.
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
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

        let (copy, btns) = note_split(&note).unwrap();
        assert_eq!(copy.len(), 1);
        assert_eq!(btns.iter().map(|b| ui_text(b)).collect::<Vec<_>>(), ["Learn more", "Dismiss"]);

        let (title, rest) = note_title(copy[0]).unwrap();
        assert_eq!(title, "Heads up");
        assert_eq!(ui_text(&rest), "O restart completo pegou o card #23 no meio.");
        assert!(rest["props"]["wrap"].is_null(), "the copy wraps instead of truncating");
    }

    #[test]
    fn heads_up_leading_box_keeps_copy_below_the_title() {
        let note = json!({
            "type": "Box", "props": {"flexDirection": "column"},
            "children": [{
                "type": "Box", "props": {"alignItems": "flex-start"},
                "children": [
                    {"type": "Box", "props": {"flexShrink": 0}, "children": [
                        {"type": "Svg"}, {"type": "Text", "children": ["Heads up · "]}
                    ]},
                    {"type": "Text", "props": {"wrap": "truncate-end"}, "children": ["Long copy that wraps below the heading."]}
                ]
            }, {"type": "Box", "children": [{"type": "Box", "children": [
                btn("Learn more", &json!({})),
                btn("Dismiss", &json!({"role": "dismiss"})),
                {"type": "Text", "children": ["Hint"]}
            ]}]}]
        });

        let (copy, buttons) = note_split(&note).unwrap();
        let (title, body) = note_title(copy[0]).unwrap();
        assert_eq!(title, "Heads up");
        assert_eq!(ui_text(&body), "Long copy that wraps below the heading.");
        assert_eq!(ui_text(copy[1]), "Hint");
        assert_eq!(buttons[1]["props"]["role"], "dismiss");
    }

    #[test]
    fn row_of_texts_then_buttons_splits_and_others_do_not() {
        let row = json!({"type": "Box", "children": [{"type": "Text", "children": ["hi"]}, btn("Go", &json!({}))]});
        let (copy, btns) = note_split(&row).unwrap();
        assert!(copy.len() == 1 && btns.len() == 1);

        let buttons_first = json!({"type": "Box", "children": [btn("Go", &json!({})), {"type": "Text", "children": ["hi"]}]});
        assert!(note_split(&buttons_first).is_none());
        let no_buttons = json!({"type": "Box", "props": {"flexDirection": "column"}, "children": [{"type": "Text", "children": ["a"]}, {"type": "Text", "children": ["b"]}]});
        assert!(note_split(&no_buttons).is_none());
    }

    #[test]
    fn linkify_card_refs_rewrites_known_cards_and_skips_code_and_links() {
        let mut cards = std::collections::HashMap::new();
        for id in [12, 16, 28] {
            cards.insert(
                id,
                moe_db::Card {
                    id,
                    project: "/tmp/moe".into(),
                    title: format!("Card {id}"),
                    spec: String::new(),
                    lane: "done".into(),
                    urgent: false,
                    session_key: None,
                    branch: None,
                    worktree: None,
                    lease_epoch: 0,
                    lease_until: None,
                    heartbeat_at: None,
                    attempts: 0,
                    budget_tokens: None,
                    spent_tokens: 0,
                    external_id: None,
                    note: None,
                    created_at: 0,
                    updated_at: 0,
                },
            );
        }
        assert_eq!(
            super::linkify_card_refs("A regra do #28 continua (#16) e **#12**.", &cards),
            "A regra do [#28](moe-card://28) continua ([#16](moe-card://16)) e **[#12](moe-card://12)**."
        );
        assert_eq!(
            super::linkify_card_refs("Ignore `#28`, #999, foo#16, https://a.b/#12 and [#16](https://x).", &cards),
            "Ignore `#28`, #999, foo#16, https://a.b/#12 and [#16](https://x)."
        );
        assert_eq!(
            super::linkify_card_refs("```\n#28\n```\nFora #28", &cards),
            "```\n#28\n```\nFora [#28](moe-card://28)"
        );
    }
}

/// Transcript rows as item ranges: a run of tool calls is one row ("Worked for …"), turn ends have none.
pub(crate) fn transcript_rows(items: &[Item]) -> Vec<(usize, usize)> {
    let mut rows = vec![];
    let mut i = 0;
    while i < items.len() {
        let start = i;
        // A Moe card is its own row; it also ends the group of other tools before it.
        let plain = |it: &Item| matches!(it, Item::Tool(t) if !crate::moe_cards::is_card(t.server.as_deref(), t.name.as_deref()));
        if matches!(items[i], Item::Tool(_)) {
            if plain(&items[i]) {
                while i < items.len() && plain(&items[i]) {
                    i += 1;
                }
            } else {
                i += 1;
            }
            rows.push((start, i));
            continue;
        }
        if !matches!(items[i], Item::TurnEnd { .. }) {
            rows.push((start, i + 1));
        }
        i += 1;
    }
    rows
}

/// How to bring a list of `old` rows to `new`: `(at, old_end, new_count)` for `ListState::splice`
/// (the footer row is always replaced), or `None` when nothing changed.
pub(crate) fn list_splice(old: usize, new: usize) -> Option<(usize, usize, usize)> {
    if old == new {
        return None;
    }
    let keep = old.min(new).saturating_sub(1);
    Some((keep, old, new - keep))
}

#[cfg(test)]
mod list_tests {
    use super::*;

    fn tool() -> Item {
        Item::Tool(Tool { id: String::new(), title: String::new(), kind: String::new(), status: ToolStatus::Pending, command: None, output: String::new(), diffs: vec![], images: vec![], server: None, name: None, input: None, activity: None })
    }

    #[test]
    fn tool_runs_group_and_turn_end_has_no_row() {
        let items = vec![Item::Chapter { title: "a".into() }, tool(), tool(), Item::Chapter { title: "b".into() }, tool(), Item::TurnEnd { secs: 1, stop: String::new() }];
        assert_eq!(transcript_rows(&items), vec![(0, 1), (1, 3), (3, 4), (4, 5)]);
    }

    fn named(server: &str, name: &str) -> Item {
        let Item::Tool(mut t) = tool() else { unreachable!() };
        t.server = Some(server.into());
        t.name = Some(name.into());
        Item::Tool(t)
    }

    #[test]
    fn moe_cards_are_their_own_rows_and_split_groups() {
        let bash = || named("shell", "bash");
        let items = vec![bash(), bash(), named("moe", "board_add"), bash(), bash()];
        assert_eq!(transcript_rows(&items), vec![(0, 2), (2, 3), (3, 5)]);
        let items = vec![named("moe", "board_add"), named("moe", "board_move")];
        assert_eq!(transcript_rows(&items), vec![(0, 1), (1, 2)]);
        // Unmapped moe tools and other servers' tools keep grouping.
        let items = vec![named("moe", "nope"), named("other", "board_add"), named("moe", "board_add")];
        assert_eq!(transcript_rows(&items), vec![(0, 2), (2, 3)]);
    }

    #[test]
    fn splice_replaces_footer_and_new_rows() {
        assert_eq!(list_splice(5, 5), None);
        assert_eq!(list_splice(5, 7), Some((4, 5, 3)));
        assert_eq!(list_splice(5, 3), Some((2, 5, 1)));
        assert_eq!(list_splice(0, 1), Some((0, 0, 1)));
    }
}

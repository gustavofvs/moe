//! The Input/Output blocks of an expanded tool row: language choice, compaction, the scroll box
//! that keeps the wheel to itself, and the reusable full-screen dialog (title + body + close).

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{AnyElement, App, ClipboardItem, ElementId, IntoElement, ScrollHandle, Window, div, prelude::*};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::text::{TextView, TextViewStyle};
use gpui_component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use moe_core::Tool;

use crate::ph;
use crate::theme::{Pal, z};

/// Lines of Input shown in the row before it is cut with "…".
pub(super) const INPUT_LINES: usize = 3;

/// The extension of the file a Read/Edit/Write title names (its last word), if any.
fn path_ext(title: &str) -> Option<&str> {
    let (_, ext) = title.split_whitespace().last()?.rsplit_once('.')?;
    (!ext.is_empty() && ext.len() <= 6 && ext.chars().all(|c| c.is_ascii_alphanumeric())).then_some(ext)
}

fn looks_like_diff(text: &str) -> bool {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    text.lines().any(|l| l.starts_with("@@ ")) || (lines.clone().count() >= 2 && lines.any(|l| l.starts_with("+++ ") || l.starts_with("--- ")))
}

/// The fence language a tool's text is highlighted with ("" = plain). `input`: the Input box, not the Output.
pub(super) fn lang_for(t: &Tool, text: &str, input: bool) -> String {
    let by_ext = || {
        path_ext(&t.title).map(|e| match e.to_ascii_lowercase().as_str() {
            "rs" => "rust".into(),
            "ts" => "typescript".into(),
            "py" => "python".into(),
            "zsh" => "bash".into(),
            "yml" => "yaml".into(),
            e => e.to_string(),
        })
    };
    if !input && looks_like_diff(text) {
        return "diff".into();
    }
    if t.command.is_some() || t.kind == "execute" {
        return if input { "bash".into() } else { String::new() };
    }
    if t.server.is_some() || t.input.is_some() {
        let s = text.trim_start();
        return if s.starts_with('{') || s.starts_with('[') { "json".into() } else { String::new() };
    }
    by_ext().unwrap_or_default()
}

/// The Input text of a tool: its shell command, or an MCP call's arguments as pretty JSON.
pub(super) fn input_text(t: &Tool) -> Option<String> {
    t.command.as_deref().map(moe_adapters::display_command).or_else(|| t.server.as_ref().and(t.input.as_ref()).and_then(|v| serde_json::to_string_pretty(v).ok()))
}

/// At most `max` lines; when cut, the shown lines plus a "…" line.
pub(super) fn compact(text: &str, max: usize) -> (String, bool) {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max {
        return (text.to_string(), false);
    }
    (format!("{}\n…", lines[..max].join("\n")), true)
}

/// A fenced block whose fence outgrows any backtick run inside the text.
fn fence(text: &str, lang: &str) -> String {
    let run = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let f = "`".repeat((run + 1).max(3));
    format!("{f}{lang}\n{text}\n{f}")
}

/// Strips ANSI CSI/OSC escape sequences (e.g. `\x1b[31m`) so terminal tool output reads cleanly.
pub(super) fn strip_ansi(s: &str) -> String {
    if !s.contains('\x1b') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            match it.peek().copied() {
                Some('[') => {
                    it.next();
                    for ch in it.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    it.next();
                    while let Some(ch) = it.next() {
                        if ch == '\x07' || (ch == '\x1b' && it.peek() == Some(&'\\')) {
                            if ch == '\x1b' {
                                it.next();
                            }
                            break;
                        }
                    }
                }
                Some(_) => {
                    it.next();
                }
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Highlighted, selectable mono text (the markdown renderer's fenced-code highlighting).
pub(super) fn code(id: ElementId, text: &str, lang: &str) -> TextView {
    let clean = strip_ansi(text);
    let block = gpui::StyleRefinement::default().rounded(z(8.));
    TextView::markdown(id, fence(&clean, lang)).style(TextViewStyle::default().code_block(block)).selectable(true)
}

/// Highlighted, selectable mono text with no inner card/border/language badge — for inline
/// command inputs that already live inside a card alongside a `$ ` prompt prefix.
pub(super) fn code_inline(id: ElementId, text: &str, lang: &str) -> TextView {
    let block = gpui::StyleRefinement::default()
        .bg(gpui::transparent_black())
        .border_0()
        .p_0()
        .m_0()
        .rounded_none();
    TextView::markdown(id, fence(text, lang))
        .style(TextViewStyle::default().code_block(block))
        .code_block_actions(|_, _, _| gpui::Empty)
        .selectable(true)
}

thread_local! { static HANDLES: RefCell<HashMap<String, ScrollHandle>> = RefCell::default(); }

/// A box scrolling on its own: the wheel is consumed here while the box can still move that way,
/// so the virtualized transcript under it stays put (gpui's list runs its handler after children's).
pub(super) fn scroll_box(key: String, max_h: f32, child: impl IntoElement) -> AnyElement {
    let handle = HANDLES.with(|h| h.borrow_mut().entry(key.clone()).or_default().clone());
    let probe = handle.clone();
    div()
        .id(ElementId::Name(key.into()))
        .max_h(z(max_h))
        .overflow_y_scroll()
        .track_scroll(&handle)
        .on_scroll(move |ev, window, cx| {
            let (off, max) = (probe.offset().y, probe.max_offset().y);
            let up = ev.delta.pixel_delta(window.line_height()).y > gpui::px(0.);
            // The box's own handler has already moved it: the tick that reaches an edge is still its.
            if max > gpui::px(0.) && if up { off < gpui::px(0.) } else { off > -max } {
                cx.stop_propagation();
            }
        })
        .child(child)
        .into_any_element()
}

/// A modal with a title, a body and the standard close (×, Esc, click outside). Card #71's image
/// viewer reuses it.
pub(crate) fn open_dialog(window: &mut Window, cx: &mut App, title: String, w: f32, body: impl Fn(&mut Window, &mut App) -> AnyElement + 'static) {
    let bg = Pal::of(cx).content;
    // Solid: the theme background is transparent so the window blur shows behind the sidebar.
    window.open_dialog(cx, move |d, window, cx| d.bg(bg).title(title.clone()).w(z(w)).child(body(window, cx)));
}

/// Suggested filename for downloading an image (`moe-YYYYMMDD-HHMMSS.<ext>`).
pub(super) fn suggested_image_name(mime: &str, unix_secs: u64) -> String {
    let ext = match mime {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    };
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Howard Hinnant's civil_from_days (UTC).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("moe-{y:04}{mo:02}{d:02}-{h:02}{m:02}{s:02}.{ext}")
}

/// Opens an image in-app with the picture fitted to the dialog plus Open (system app) and
/// Download (native save dialog) buttons (card #71).
pub(super) fn open_image_dialog(
    window: &mut Window,
    cx: &mut App,
    texture: std::sync::Arc<gpui::Image>,
    image: moe_core::Img,
    title: String,
    open_label: String,
    download_label: String,
) {
    open_dialog(window, cx, title, 860., move |_, cx| {
        let p = Pal::of(cx);
        let (im_open, im_dl) = (image.clone(), image.clone());
        let (open_l, dl_l) = (open_label.clone(), download_label.clone());
        v_flex()
            .gap(z(12.))
            .items_center()
            .child(
                div()
                    .w_full()
                    .max_h(z(560.))
                    .rounded(z(8.))
                    .overflow_hidden()
                    .bg(p.fill)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(gpui::img(texture.clone()).max_w_full().max_h(z(560.)).object_fit(gpui::ObjectFit::Contain)),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap(z(8.))
                    .child(
                        Button::new("img-dlg-open")
                            .outline()
                            .small()
                            .icon(Icon::empty().path(ph!("arrow-square-out")))
                            .label(open_l)
                            .on_click(move |_, _, _| super::artifacts::open_image(&im_open)),
                    )
                    .child(
                        Button::new("img-dlg-dl")
                            .small()
                            .icon(Icon::empty().path(ph!("download-simple")))
                            .label(dl_l)
                            .on_click(move |_, _, cx| {
                                let bytes = im_dl.bytes.clone();
                                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                                let name = suggested_image_name(&im_dl.mime, now);
                                let dir = Some(moe_db::home_dir())
                                    .filter(|h| !h.as_os_str().is_empty())
                                    .map(|h| h.join("Downloads"))
                                    .filter(|p| p.is_dir())
                                    .unwrap_or_else(std::env::temp_dir);
                                let rx = cx.prompt_for_new_path(&dir, Some(&name));
                                cx.spawn(async move |_| {
                                    if let Ok(Ok(Some(dest))) = rx.await
                                        && let Err(e) = std::fs::write(&dest, &*bytes)
                                    {
                                        tracing::warn!(path = %dest.display(), error = %e, "could not save image");
                                    }
                                })
                                .detach();
                            }),
                    ),
            )
            .into_any_element()
    });
}

/// The tool's full Input and Output, each scrollable, selectable and copyable.
pub(super) fn open_tool_dialog(window: &mut Window, cx: &mut App, title: String, sections: Vec<(String, String, String)>, k: u64) {
    open_dialog(window, cx, title, 900., move |_, cx| {
        let p = Pal::of(cx);
        v_flex().gap(z(12.)).children(sections.iter().enumerate().map(|(n, (label, text, lang))| {
            let copy = text.clone();
            v_flex().gap(z(6.))
                .child(h_flex().justify_between().items_center()
                    .child(div().text_size(z(14.)).text_color(p.text).child(label.clone()))
                    .child(Button::new(("io-copy", k * 4 + n as u64)).ghost().xsmall().icon(Icon::empty().path(ph!("copy-simple")))
                        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone())))))
                .child(scroll_box(format!("io-dlg-{k}-{n}"), 360., code(ElementId::Name(format!("io-dlg-t-{k}-{n}").into()), text, lang)))
        })).into_any_element()
    });
}

/// Modal dialog showing text/code/diff with Copy and optional action button (e.g. Symbol Map or Diff).
pub(crate) fn open_preview_dialog(
    window: &mut Window,
    cx: &mut App,
    title: String,
    text: String,
    lang: &'static str,
    copy_label: String,
    action: Option<(String, std::sync::Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>)>,
) {
    open_dialog(window, cx, title, 860., move |_, cx| {
        let p = Pal::of(cx);
        let t_copy = text.clone();
        let copy_lbl = copy_label.clone();
        let act = action.clone();
        v_flex()
            .gap(z(10.))
            .child(scroll_box("preview-dlg-scroll".into(), 480., code(ElementId::Name("preview-dlg-code".into()), &text, lang)))
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap(z(8.))
                    .child(
                        Button::new("preview-dlg-copy")
                            .outline()
                            .small()
                            .icon(Icon::empty().path(ph!("copy-simple")))
                            .label(copy_lbl)
                            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(t_copy.clone()))),
                    )
                    .when_some(act, |d, (label, f)| {
                        d.child(
                            Button::new("preview-dlg-act")
                                .small()
                                .label(label)
                                .on_click(move |_, window, cx| {
                                    f(window, cx);
                                    window.close_dialog(cx);
                                }),
                        )
                    })
                    .child(div().text_color(p.subtle)),
            )
            .into_any_element()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(kind: &str, title: &str) -> Tool {
        Tool { id: String::new(), title: title.into(), kind: kind.into(), status: moe_core::ToolStatus::Done, command: None, output: String::new(), diffs: vec![], images: vec![], server: None, name: None, input: None, activity: None, subagent_steps: vec![] }
    }

    #[test]
    fn language_follows_the_tool() {
        assert_eq!(lang_for(&tool("execute", "ls"), "ls -la", true), "bash");
        assert_eq!(lang_for(&tool("execute", "ls"), "total 0", false), "");
        assert_eq!(lang_for(&tool("execute", "git diff"), "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b", false), "diff");
        assert_eq!(lang_for(&tool("read", "Read /w/src/main.rs"), "fn main() {}", false), "rust");
        assert_eq!(lang_for(&tool("read", "Read /w/Makefile"), "all:", false), "");
        let mut mcp = tool("other", "list tasks");
        mcp.server = Some("board".into());
        assert_eq!(lang_for(&mcp, "{\"a\": 1}", true), "json");
        assert_eq!(lang_for(&mcp, "plain words", false), "");
    }

    #[test]
    fn compaction_cuts_to_three_lines() {
        assert_eq!(compact("cargo test", 3), ("cargo test".into(), false));
        assert_eq!(compact("a\nb\nc", 3), ("a\nb\nc".into(), false));
        assert_eq!(compact("a\nb\nc\nd", 3), ("a\nb\nc\n…".into(), true));
    }

    #[test]
    fn fence_outgrows_backticks_in_the_text() {
        assert_eq!(fence("x", "sh"), "```sh\nx\n```");
        assert_eq!(fence("a ```` b", ""), "`````\na ```` b\n`````");
    }

    #[test]
    fn mcp_input_is_pretty_json() {
        let mut t = tool("other", "x");
        t.server = Some("s".into());
        t.input = Some(serde_json::json!({"a": 1}));
        assert_eq!(input_text(&t).as_deref(), Some("{\n  \"a\": 1\n}"));
        assert_eq!(input_text(&tool("other", "x")), None);
    }

    #[test]
    fn ansi_escape_sequences_are_stripped() {
        assert_eq!(strip_ansi("\x1b[31m✘ \x1b[41;97mERROR\x1b[0m failed"), "✘ ERROR failed");
        assert_eq!(strip_ansi("plain text"), "plain text");
    }

    #[test]
    fn suggested_image_name_formats_date_and_ext() {
        assert_eq!(suggested_image_name("image/png", 0), "moe-19700101-000000.png");
        assert_eq!(suggested_image_name("image/jpeg", 1_764_460_800), "moe-20251130-000000.jpg");
        assert_eq!(suggested_image_name("image/webp", 1_764_464_461), "moe-20251130-010101.webp");
    }
}

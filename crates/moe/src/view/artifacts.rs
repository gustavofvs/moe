use std::sync::Arc;

use gpui::{AnyElement, Context, FontWeight, IntoElement, ObjectFit, Render, SharedString, Window, div, img};
use gpui_component::button::Button;
use gpui_component::menu::PopupMenuItem;
use gpui_component::text::TextView;
use gpui_component::{Icon, h_flex, v_flex};
use moe_core::{Artifact, ChartKind, ChartSpec, Diff, Img};

use crate::app::Moe;
use crate::ph;
use crate::session::Session;
use crate::theme::{Pal, z};
use super::*;

pub(super) fn artifact_icon(kind: &str) -> &'static str {
    match kind {
        "chart" => ph!("database"),
        "svg" | "mermaid" => ph!("tree-structure"),
        "diff" => ph!("git-merge"),
        "code" | "html" => ph!("terminal-window"),
        _ => ph!("file-text"),
    }
}

/// Native chart (gpui-component plots): bar, line, area or pie.
pub(super) fn chart_view(c: &ChartSpec, key: u64, p: &Pal) -> AnyElement {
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
pub(super) fn svg_for_theme(src: &str, dark: bool) -> String {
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

pub(super) fn svg_view(src: &str, max: f32) -> AnyElement {
    let image = std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, src.as_bytes().to_vec()));
    img(image).max_w(z(max)).max_h(z(max)).object_fit(ObjectFit::Contain).into_any_element()
}

/// Mermaid source, shown as code (native rendering is not there yet; the browser button draws it).
pub(super) fn mermaid_view(src: &str, p: &Pal, mono: SharedString) -> AnyElement {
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
pub(super) struct ImgPreview(pub(super) Arc<gpui::Image>, pub(super) Pal);

impl Render for ImgPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().p(z(4.)).rounded(z(10.)).bg(self.1.card).border_1().border_color(self.1.border).shadow(self.1.card_shadow())
            .child(img(self.0.clone()).max_w(z(320.)).max_h(z(320.)).object_fit(ObjectFit::Contain))
    }
}

/// Full size: Moe has no overlay to reuse, so the system viewer opens the picture.
pub(super) fn open_image(image: &Img) {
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

pub(super) fn diff_view(df: &Diff, path: String, p: &Pal) -> impl IntoElement {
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

impl Moe {
    pub(super) fn artifact_card(&self, s: &Session, id: &str, version: u32, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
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

use std::time::Duration;

use gpui::{
    Animation, AnyElement, Context, FontWeight, IntoElement, ObjectFit, SharedString, div,
    ease_out_quint, img};
use gpui_component::button::Button;
use gpui_component::menu::PopupMenuItem;
use gpui_component::{Icon, h_flex, v_flex};

use crate::app::Moe;
use crate::ph;
use crate::theme::{Pal, z};
use super::*;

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

/// The text of a plugin UI node: its label/text/source, or its children's strings in order.
fn ui_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        _ => v["props"]["label"]
            .as_str()
            .or(v["props"]["text"].as_str())
            .or(v["props"]["source"].as_str())
            .map_or_else(|| v["children"].as_array().into_iter().flatten().map(ui_text).collect(), str::to_string),
    }
}

/// True if `v` or any descendant is a rich node (`Markdown`, `Code`, `Svg`) that must be rendered
/// through `ui_node` rather than flattened into a plain `ui_paragraph`.
fn has_rich_node(v: &serde_json::Value) -> bool {
    matches!(v["type"].as_str(), Some("Markdown" | "Code" | "Svg"))
        || v["children"].as_array().is_some_and(|kids| kids.iter().any(has_rich_node))
}

impl Moe {
    // ---- bottom: plugin bands + composer -----------------------------------

    /// Bands plugins drew (chips, buttons, metrics, notice), above the composer.
    /// The agent's plugin band, drawn from the tree Claude Code's engine renders for
    /// Claude Desktop (Box / Text / Button / Svg); presses go back by handle.
    pub(super) fn agent_band(&self, p: &Pal, gutter: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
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
            let mut body = v_flex()
                .id(eid("note-copy", *n))
                .w_full()
                .min_w_0()
                .gap(z(6.))
                .max_h(z(180.))
                .overflow_y_scroll()
                .text_color(p.muted)
                .child(if has_rich_node(&first) {
                    self.ui_node(&first, n, p, cx).unwrap_or_else(|| ui_paragraph(&[&first], p))
                } else {
                    ui_paragraph(&[&first], p)
                });
            for c in &copy[1..] {
                if has_rich_node(c) {
                    if let Some(el) = self.ui_node(c, n, p, cx) {
                        body = body.child(el);
                    }
                } else {
                    body = body.child(ui_paragraph(&[c], p));
                }
            }
            inner = inner
                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title))
                .child(body);
        } else if copy.iter().any(|c| has_rich_node(c)) {
            let mut body = v_flex().id(eid("note-copy", *n)).w_full().min_w_0().gap(z(6.)).max_h(z(180.)).overflow_y_scroll();
            for c in &copy {
                if has_rich_node(c) {
                    if let Some(el) = self.ui_node(c, n, p, cx) {
                        body = body.child(el);
                    }
                } else {
                    body = body.child(ui_paragraph(&[c], p));
                }
            }
            inner = inner.child(body);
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
            "Markdown" => {
                *n += 1;
                let text = props["text"].as_str().or(props["source"].as_str()).map_or_else(|| ui_text(node), str::to_string);
                if text.trim().is_empty() {
                    return None;
                }
                div()
                    .w_full()
                    .min_w_0()
                    .text_color(p.text)
                    .child(gpui_component::text::TextView::markdown(eid("band-md", *n), text.trim().to_string()).selectable(true))
                    .into_any_element()
            }
            "Code" => {
                *n += 1;
                let src = props["source"].as_str().or(props["text"].as_str()).map_or_else(|| ui_text(node), str::to_string);
                if src.is_empty() {
                    return None;
                }
                let lang = props["language"].as_str().unwrap_or_default();
                let lang = if lang == "text" { "" } else { lang };
                let mono = cx.theme().mono_font_family.clone();
                div()
                    .w_full()
                    .min_w_0()
                    .rounded(z(6.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.code_bg)
                    .px(z(8.))
                    .py(z(6.))
                    .font_family(mono)
                    .text_size(z(12.5))
                    .line_height(z(18.))
                    .child(super::iobox::code_inline(eid("band-code", *n), &src, lang))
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

    pub(super) fn bands(&self, p: &Pal, gutter: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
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
}

#[cfg(test)]
mod note_tests {
    use super::{note_split, note_title, ui_text};
    use serde_json::json;

    pub(super) fn btn(label: &str, props: &serde_json::Value) -> serde_json::Value {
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
    fn explaining_and_explained_trees_preserve_markdown_and_code() {
        // Reconstructed "explaining" shape (no buttons, renders directly as inline text).
        let explaining = json!({
            "type": "Box", "props": {"marginTop": 1},
            "children": [
                {"type": "Text", "children": ["✦"]},
                {"type": "Text", "props": {"wrap": "truncate-end", "dimColor": true}, "children": [" ", "Working on a deeper explanation…"]}
            ]
        });
        assert!(note_split(&explaining).is_none());
        assert!(ui_text(&explaining).contains("Working on a deeper explanation…"));

        // Reconstructed "explained" shape: header box, explanation box (Markdown + Code + Markdown), buttons box.
        let explained = json!({
            "type": "Box", "props": {"flexDirection": "column", "marginTop": 1},
            "children": [
                {"type": "Box", "props": {"flexDirection": "column", "marginBottom": 1}, "children": [
                    {"type": "Text", "children": [
                        {"type": "Text", "props": {"bold": true}, "children": ["Note · "]},
                        "Short summary line."
                    ]}
                ]},
                {"type": "Box", "props": {"flexDirection": "column", "marginBottom": 1, "marginLeft": 2}, "children": [
                    {"type": "Markdown", "props": {"text": "**Why it matters** Details about the behavior.\n\n"}},
                    {"type": "Code", "props": {"source": "step 1 -> step 2", "language": "text", "wrap": "truncate-end"}},
                    {"type": "Markdown", "props": {"text": "Closing caption.\n\n"}}
                ]},
                {"type": "Box", "children": [
                    btn("Got it", &json!({})),
                    btn("Ask in chat", &json!({})),
                    btn("Dismiss", &json!({"role": "dismiss"}))
                ]}
            ]
        });
        let (copy, btns) = note_split(&explained).unwrap();
        assert_eq!(copy.len(), 2);
        assert_eq!(btns.len(), 3);
        assert!(super::has_rich_node(copy[1]), "explanation box must be routed to ui_node");
        let text = ui_text(copy[1]);
        assert!(text.contains("Details about the behavior."));
        assert!(text.contains("step 1 -> step 2"));
        assert!(text.contains("Closing caption."));
    }
}

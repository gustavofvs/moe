use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{AnyElement, Context, FontWeight, Hsla, IntoElement, Render, Window, div, img, relative};
use gpui_component::{h_flex, v_flex};

use crate::app::Moe;
use crate::ph;
use crate::session::Session;
use crate::theme::{Pal, z};
use super::*;

/// Authoritative context window usage: prefers `get_context_usage` (`s.t.context`) over raw
/// `usage_update` so the ring percentage and token breakdown never disagree.
pub(super) fn session_context_usage(s: &Session) -> (u64, u64, f32) {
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
pub(super) struct LimitRow {
    pub(super) label: String,
    pub(super) pct: f32,
    pub(super) reset: Option<String>,
}

pub(super) fn render_limit_rows(rows: &[LimitRow], p: &Pal) -> impl IntoElement {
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
pub(super) struct ContextPopover {
    pub(super) pct: f32,
    pub(super) ctx_used: u64,
    pub(super) ctx_size: u64,
    pub(super) categories: Vec<(String, u64, String, String)>,
    pub(super) idle_compact: Option<(String, String, bool)>,
    pub(super) limits: Vec<LimitRow>,
    pub(super) limits_title: String,
    pub(super) cost: Option<String>,
    pub(super) tokens: u64,
    pub(super) turns: u32,
    pub(super) elapsed_secs: u64,
    pub(super) title: String,
    pub(super) send_hint: String,
    pub(super) used_label: String,
    pub(super) tokens_label: String,
    pub(super) turns_label: String,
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
pub(super) struct CardPopover {
    pub(super) id: i64,
    pub(super) title: String,
    pub(super) lane: String,
    pub(super) lane_label: String,
    pub(super) urgent: bool,
    pub(super) urgent_label: String,
    pub(super) project: String,
    pub(super) note: Option<String>,
    pub(super) spec: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) external_id: Option<String>,
    pub(super) worker: Option<(String, String, bool)>,
    pub(super) click_hint: String,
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
            .when_some(self.note.as_deref().map(|n| truncate_popover_text(n, 160)), |d, note| {
                d.child(
                    div()
                        .pl(z(8.))
                        .border_l_2()
                        .border_color(lane_color.opacity(0.55))
                        .text_size(z(12.))
                        .line_height(z(16.5))
                        .text_color(p.muted)
                        .max_h(z(52.))
                        .overflow_hidden()
                        .child(note),
                )
            })
            .when_some(body_spec.as_deref().map(|s| truncate_popover_text(s, 160)), |d, spec| {
                d.child(
                    div()
                        .text_size(z(12.))
                        .line_height(z(16.5))
                        .text_color(p.subtle)
                        .max_h(z(52.))
                        .overflow_hidden()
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
pub(super) fn context_ring_img(pct: f32, p: &Pal) -> Arc<gpui::Image> {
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
pub(super) fn context_ring(pct: f32, p: &Pal) -> AnyElement {
    div().size(z(26.)).flex().items_center().justify_center().child(img(context_ring_img(pct, p)).size(z(16.))).into_any_element()
}

impl Moe {
    pub(super) fn card_popover_for(&self, id: i64) -> Option<CardPopover> {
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
}

/// Truncates a popover note/spec cleanly to at most `max_chars` (and collapses newlines to spaces)
/// so GPUI never clips a line in half.
fn truncate_popover_text(text: &str, max_chars: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = flat.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_none() {
        head
    } else {
        format!("{}…", head.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popover_text_truncates_cleanly() {
        assert_eq!(truncate_popover_text("short note", 20), "short note");
        assert_eq!(truncate_popover_text("line1\n\nline2   line3", 40), "line1 line2 line3");
        let long = "a".repeat(200);
        let out = truncate_popover_text(&long, 160);
        assert!(out.ends_with('…'));
        assert_eq!(out.chars().count(), 161);
    }
}

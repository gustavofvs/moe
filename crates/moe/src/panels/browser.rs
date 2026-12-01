use std::rc::Rc;
use std::time::Duration;

use base64::Engine as _;
use gpui::{AnyElement, Bounds, Context, FontWeight, IntoElement, Window, div, px};
use gpui_component::button::Button;
use gpui_component::input::Input;
use gpui_component::{Icon, h_flex, v_flex};

use crate::app::Moe;
use crate::ph;
use crate::theme::{Pal, z};
use super::*;

impl Moe {
    pub fn hide_browser(&mut self) {
        if let Some(w) = &self.panels.web {
            w.set_visible(false);
            self.panels.web_bounds.set(Bounds::default());
        }
    }

    fn start_browser_poller(&mut self, cx: &mut Context<Self>) {
        if self.panels.web_polling {
            return;
        }
        self.panels.web_polling = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let Some(web) = this.panels.web.clone() else {
                            this.panels.web_polling = false;
                            return false;
                        };
                        if !this.feat_browser_autofix {
                            let _ = web.take_errors();
                            return true;
                        }
                        let fresh = web.take_errors();
                        if !fresh.is_empty() {
                            for err in fresh {
                                if !this.panels.web_errors.iter().any(|e| e.kind == err.kind && e.message == err.message) {
                                    if this.panels.web_errors.len() >= 20 {
                                        this.panels.web_errors.remove(0);
                                    }
                                    this.panels.web_errors.push(err);
                                }
                            }
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Prompts for a local design mockup image (PNG/JPEG/WebP) and renders it as a Ghost Overlay.
    pub fn pick_ghost_overlay(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.i18n.t("web-overlay-tip").into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
                && let Some(mime) = moe_core::Img::mime_for(&path)
                && let Ok(bytes) = std::fs::read(&path)
            {
                let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                let data_url = format!("data:{mime};base64,{b64}");
                let _ = this.update(cx, |this, cx| {
                    let opacity = this.panels.web_overlay_opacity;
                    let split = this.panels.web_overlay_split;
                    if let Some(w) = &this.panels.web {
                        w.set_ghost_overlay(&data_url, opacity, split);
                    }
                    this.panels.web_overlay_data = Some(data_url);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn cycle_ghost_opacity(&mut self, cx: &mut Context<Self>) {
        let next = if self.panels.web_overlay_opacity < 0.35 {
            0.50
        } else if self.panels.web_overlay_opacity < 0.65 {
            0.75
        } else {
            0.25
        };
        self.panels.web_overlay_opacity = next;
        if let (Some(w), Some(url)) = (&self.panels.web, &self.panels.web_overlay_data) {
            w.set_ghost_overlay(url, next, self.panels.web_overlay_split);
        }
        cx.notify();
    }

    pub fn toggle_ghost_split(&mut self, cx: &mut Context<Self>) {
        let next = if self.panels.web_overlay_split > 75.0 { 50.0 } else { 100.0 };
        self.panels.web_overlay_split = next;
        if let (Some(w), Some(url)) = (&self.panels.web, &self.panels.web_overlay_data) {
            w.set_ghost_overlay(url, self.panels.web_overlay_opacity, next);
        }
        cx.notify();
    }

    pub fn clear_ghost_overlay(&mut self, cx: &mut Context<Self>) {
        self.panels.web_overlay_data = None;
        if let Some(w) = &self.panels.web {
            w.clear_ghost_overlay();
        }
        cx.notify();
    }

    pub fn fix_browser_errors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.web_errors.is_empty() {
            return;
        }
        let errors = std::mem::take(&mut self.panels.web_errors);
        let joined = errors.iter().map(moe_web::BrowserError::format_for_composer).collect::<Vec<_>>().join("\n\n");
        self.composer.update(cx, |st, cx| {
            let cur = st.value().to_string();
            let next = if cur.trim().is_empty() {
                joined
            } else {
                format!("{cur}\n\n{joined}")
            };
            st.set_value(next, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    // ---- Navegador ----------------------------------------------------------------------

    pub(super) fn browser_panel(&mut self, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        if self.panels.web.is_none() {
            let url = self.panels.web_url.read(cx).value().to_string();
            // A placeholder rect: the canvas below moves the view onto the tile once painted.
            match moe_web::Web::new(&*window, moe_web::Rect { x: 0., y: 0., w: 1., h: 1. }, &url) {
                Ok(w) => {
                    tracing::info!(%url, "browser pane opened");
                    w.set_error_capture(self.feat_browser_autofix);
                    self.panels.web = Some(Rc::new(w));
                }
                Err(e) => return div().p(z(16.)).text_color(p.red).child(format!("{e}")).into_any_element(),
            }
        }
        if let Some(w) = &self.panels.web {
            w.set_error_capture(self.feat_browser_autofix);
        }
        if self.feat_browser_autofix {
            self.start_browser_poller(cx);
        }
        let i = &self.i18n;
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
        let overlay_active = self.panels.web_overlay_data.is_some();
        let overlay_tip = i.t("web-overlay-tip");
        let overlay_clear_tip = i.t("web-overlay-clear");
        let overlay_op_lbl = format!("{:.0}%", self.panels.web_overlay_opacity * 100.0);
        let overlay_split_lbl = if self.panels.web_overlay_split > 75.0 { "100%" } else { "50%" };

        let err_bar = (self.feat_browser_autofix && !self.panels.web_errors.is_empty()).then(|| {
            let count = self.panels.web_errors.len();
            let latest = self.panels.web_errors.last().map_or("", |e| e.message.as_str()).to_string();
            let count_lbl = i.ta("web-err-count", &[("n", (count as u64).into())]);
            let fix_lbl = i.t("web-err-fix");
            let clear_tip = i.t("web-err-clear");
            h_flex()
                .flex_none()
                .w_full()
                .px(z(8.))
                .py(z(5.))
                .gap(z(8.))
                .items_center()
                .bg(p.red.opacity(if p.dark { 0.14 } else { 0.08 }))
                .border_b_1()
                .border_color(p.red.opacity(0.30))
                .child(crate::view::icon(ph!("warning-circle"), 14., p.red))
                .child(div().flex_none().text_size(z(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(p.red).child(count_lbl))
                .child(div().flex_1().min_w_0().truncate().text_size(z(11.5)).text_color(p.text).child(latest))
                .child(
                    Button::new("web-err-fix")
                        .xsmall()
                        .primary()
                        .icon(Icon::empty().path(ph!("lightning")))
                        .label(fix_lbl)
                        .on_click(cx.listener(|this, _, window, cx| this.fix_browser_errors(window, cx))),
                )
                .child(
                    Button::new("web-err-clear")
                        .xsmall()
                        .ghost()
                        .icon(Icon::empty().path(ph!("x")))
                        .tooltip(clear_tip)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.panels.web_errors.clear();
                            cx.notify();
                        })),
                )
        });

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
                    .child(nav("web-back", ph!("caret-left"), cx, moe_web::Web::back))
                    .child(nav("web-fwd", ph!("caret-right"), cx, moe_web::Web::forward))
                    .child(nav("web-reload", ph!("arrow-clockwise"), cx, moe_web::Web::reload))
                    .child(div().flex_1().child(Input::new(&self.panels.web_url).small()))
                    .when(self.feat_browser_overlay, |d| {
                        d.child(
                            Button::new("web-overlay-pick")
                                .xsmall()
                                .ghost()
                                .icon(Icon::empty().path(ph!("columns")))
                                .tooltip(overlay_tip)
                                .on_click(cx.listener(|this, _, _, cx| this.pick_ghost_overlay(cx))),
                        )
                        .when(overlay_active, |d| {
                            d.child(
                                Button::new("web-overlay-op")
                                    .xsmall()
                                    .outline()
                                    .label(overlay_op_lbl)
                                    .on_click(cx.listener(|this, _, _, cx| this.cycle_ghost_opacity(cx))),
                            )
                            .child(
                                Button::new("web-overlay-split")
                                    .xsmall()
                                    .outline()
                                    .label(overlay_split_lbl)
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_ghost_split(cx))),
                            )
                            .child(
                                Button::new("web-overlay-clear")
                                    .xsmall()
                                    .ghost()
                                    .icon(Icon::empty().path(ph!("x")))
                                    .tooltip(overlay_clear_tip)
                                    .on_click(cx.listener(|this, _, _, cx| this.clear_ghost_overlay(cx))),
                            )
                        })
                    }),
            )
            .children(err_bar)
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
}

use std::rc::Rc;

use gpui::{AnyElement, Bounds, Context, FontWeight, IntoElement, SharedString, Window, div, px};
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

    // ---- Navegador ----------------------------------------------------------------------

    pub(super) fn browser_panel(&mut self, p: &Pal, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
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
        let current_url = self.panels.web_url.read(cx).value().to_string();
        let preview_tabs: Vec<(String, String, u16, String)> = if self.feat_shadow_previews {
            let mut list: Vec<_> = self
                .shadow_previews
                .values()
                .map(|e| (e.key.clone(), e.label.clone(), e.port, e.url.clone()))
                .collect();
            list.sort_by_key(|x| x.2);
            list
        } else {
            vec![]
        };
        let preview_strip = (!preview_tabs.is_empty()).then(|| {
            h_flex()
                .flex_none()
                .w_full()
                .px(z(8.))
                .py(z(4.))
                .gap(z(6.))
                .items_center()
                .bg(p.chrome)
                .border_b_1()
                .border_color(p.line)
                .children(preview_tabs.into_iter().map(|(k, lbl, port, url)| {
                    let active = current_url == url;
                    let url_click = url.clone();
                    let k_stop = k.clone();
                    h_flex()
                        .id(SharedString::from(format!("sp-tab-{k}")))
                        .px(z(7.))
                        .py(z(2.))
                        .gap(z(4.))
                        .items_center()
                        .rounded(z(6.))
                        .border_1()
                        .border_color(if active { p.acc.opacity(0.6) } else { p.line })
                        .bg(if active { p.sel } else { p.card })
                        .text_size(z(11.5))
                        .text_color(if active { p.text } else { p.muted })
                        .cursor_pointer()
                        .child(div().font_weight(FontWeight::MEDIUM).child(format!("{lbl} :{port}")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_preview_url(&url_click, None, window, cx);
                        }))
                        .child(
                            Button::new(SharedString::from(format!("sp-stop-{k}")))
                                .ghost()
                                .xsmall()
                                .icon(Icon::empty().path(ph!("x")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.stop_shadow_preview(&k_stop, cx);
                                })),
                        )
                }))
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
                    .child(div().flex_1().child(Input::new(&self.panels.web_url).small())),
            )
            .children(preview_strip)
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

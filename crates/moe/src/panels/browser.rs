use std::rc::Rc;

use gpui::{AnyElement, Bounds, Context, IntoElement, Window, div, px};
use gpui_component::input::Input;
use gpui_component::{h_flex, v_flex};

use crate::app::Moe;
use crate::ph;
use crate::theme::{Pal, z};
use super::*;

impl Moe {
    pub fn hide_browser(&mut self) {
        if let Some(w) = &self.panels.web {
            if self.panels.web_picking {
                w.stop_pick();
                self.panels.web_picking = false;
            }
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
        let web = self.panels.web.clone();
        let last = self.panels.web_bounds.clone();
        let picking = self.panels.web_picking;
        let pick_tip = if picking { self.i18n.t("web-pick-stop") } else { self.i18n.t("web-pick") };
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
                    .child(
                        div()
                            .id("web-pick")
                            .size(z(26.))
                            .rounded(z(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .when(picking, |d| d.bg(p.acc.opacity(0.18)))
                            .hover(move |st| st.bg(p.hover))
                            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(pick_tip.clone()).build(window, cx))
                            .child(crate::view::icon(ph!("arrows-out"), 16., if picking { p.acc } else { p.muted }))
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_web_pick(window, cx))),
                    ),
            )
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
            if self.panels.web_picking {
                w.stop_pick();
                self.panels.web_picking = false;
            }
            w.load(&url);
        }
        cx.notify();
    }

    /// Toggles interactive Pick Element mode in the embedded browser and inserts picked
    /// element metadata directly into the chat composer.
    pub fn toggle_web_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.panels.web.clone() else { return };
        if self.panels.web_picking {
            self.panels.web_picking = false;
            w.stop_pick();
            cx.notify();
            return;
        }
        let _ = w.take_picked();
        let _ = w.take_pick_cancelled();
        self.panels.web_picking = true;
        w.start_pick();
        cx.notify();

        let wh = window.window_handle();
        let picked_title = self.i18n.t("web-picked");
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(120)).await;
                let mut done = false;
                let res = this.update(cx, |this, cx| {
                    if !this.panels.web_picking {
                        done = true;
                        return;
                    }
                    let Some(web) = this.panels.web.clone() else {
                        this.panels.web_picking = false;
                        done = true;
                        return;
                    };
                    if web.take_pick_cancelled() {
                        this.panels.web_picking = false;
                        cx.notify();
                        done = true;
                        return;
                    }
                    let items = web.take_picked();
                    if items.is_empty() {
                        return;
                    }
                    this.panels.web_picking = false;
                    let snippet = items.iter().map(moe_web::PickedElement::format_for_composer).collect::<Vec<_>>().join("\n\n");
                    let preview = items.first().map(|el| format!("<{}> {}", el.tag, el.selector));
                    let _ = wh.update(cx, |_, window, cx| {
                        this.composer.update(cx, |st, cx| {
                            let cur = st.value().to_string();
                            let next = if cur.trim().is_empty() { snippet.clone() } else { format!("{cur}\n\n{snippet}") };
                            st.set_value(next, window, cx);
                            st.focus(window, cx);
                        });
                    });
                    this.notify(
                        "web-picked",
                        moe_plugins::wit_ui::Notification {
                            title: picked_title.clone(),
                            body: preview,
                            color: moe_plugins::wit_ui::Color::Green,
                            progress: moe_plugins::wit_ui::Progress::None,
                            sticky: false,
                            buttons: vec![],
                        },
                    );
                    cx.notify();
                    done = true;
                });
                if res.is_err() || done {
                    break;
                }
            }
        })
        .detach();
    }
}

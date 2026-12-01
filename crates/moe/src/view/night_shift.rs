//! Night Shift configuration & Morning Briefing modal dialog.

use std::path::PathBuf;

use gpui::{Context, FontWeight, Window, div, prelude::*};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};

use crate::app::Moe;
use crate::orchestra::{NightShiftConfig, build_morning_briefing, project_key};
use crate::ph;
use crate::theme::{Pal, z};

impl Moe {
    /// Opens the Night Shift autonomous launcher / active guardrails / Morning Briefing modal.
    pub fn open_night_shift_dialog(&mut self, project: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let budget_in = cx.new(|cx| InputState::new(window, cx));
        budget_in.update(cx, |s, cx| s.set_value("10.0", window, cx));
        let mins_in = cx.new(|cx| InputState::new(window, cx));
        mins_in.update(cx, |s, cx| s.set_value("360", window, cx));
        let fail_in = cx.new(|cx| InputState::new(window, cx));
        fail_in.update(cx, |s, cx| s.set_value("2", window, cx));
        let prot_in = cx.new(|cx| InputState::new(window, cx));
        prot_in.update(cx, |s, cx| s.set_value(".env, migrations/, *.lock", window, cx));

        let key = project_key(&project);
        let latest = crate::store::with("latest night shift", |db| db.latest_night_shift(&key)).flatten();
        let cards = crate::store::with("ns cards", |db| db.cards(Some(&key))).unwrap_or_default();
        let briefing = latest.as_ref().map(|r| build_morning_briefing(r, &cards));

        let active = self.night_shift.is_some();
        let (title, hint, b_lbl, m_lbl, f_lbl, p_lbl, start_lbl, stop_lbl, brief_lbl, cancel_lbl) = (
            self.i18n.t("ns-title"),
            self.i18n.t("ns-hint"),
            self.i18n.t("ns-budget"),
            self.i18n.t("ns-minutes"),
            self.i18n.t("ns-failures"),
            self.i18n.t("ns-protected"),
            self.i18n.t("ns-start"),
            self.i18n.t("ns-stop"),
            self.i18n.t("ns-briefing-title"),
            self.i18n.t("proj-cancel"),
        );
        let entity = cx.entity();
        crate::view::open_dialog(window, cx, title, 640., move |_, cx| {
            let p = Pal::of(cx);
            let mono = cx.theme().mono_font_family.clone();
            let e_start = entity.clone();
            let e_stop = entity.clone();
            let proj = project.clone();
            let (bi, mi, fi, pi) = (budget_in.clone(), mins_in.clone(), fail_in.clone(), prot_in.clone());
            let field_row = |label: String, inp: &gpui::Entity<InputState>| {
                v_flex()
                    .flex_1()
                    .gap(z(4.))
                    .child(div().text_size(z(12.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(label))
                    .child(Input::new(inp).small())
            };
            v_flex()
                .gap(z(12.))
                .child(div().text_size(z(13.)).text_color(p.muted).child(hint.clone()))
                .child(
                    h_flex()
                        .gap(z(10.))
                        .child(field_row(b_lbl.clone(), &bi))
                        .child(field_row(m_lbl.clone(), &mi))
                        .child(field_row(f_lbl.clone(), &fi)),
                )
                .child(
                    v_flex()
                        .gap(z(4.))
                        .child(div().text_size(z(12.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(p_lbl.clone()))
                        .child(Input::new(&pi).small()),
                )
                .when_some(briefing.clone(), |d, text| {
                    d.child(
                        v_flex()
                            .gap(z(6.))
                            .p(z(10.))
                            .rounded(z(8.))
                            .border_1()
                            .border_color(p.line)
                            .bg(p.chrome)
                            .child(div().text_size(z(12.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(brief_lbl.clone()))
                            .child(div().font_family(mono.clone()).text_size(z(11.5)).text_color(p.muted).child(text)),
                    )
                })
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap(z(8.))
                        .child(
                            Button::new("ns-cancel")
                                .outline()
                                .small()
                                .label(cancel_lbl.clone())
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .when(active, |d| {
                            d.child(
                                Button::new("ns-stop")
                                    .outline()
                                    .small()
                                    .icon(Icon::empty().path(ph!("stop")))
                                    .label(stop_lbl.clone())
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        e_stop.update(cx, |m, cx| m.stop_night_shift("completed", Some("Stopped manually".into()), cx));
                                    }),
                            )
                        })
                        .when(!active, |d| {
                            d.child(
                                Button::new("ns-start")
                                    .primary()
                                    .small()
                                    .icon(Icon::empty().path(ph!("clock")))
                                    .label(start_lbl.clone())
                                    .on_click(move |_, window, cx| {
                                        let max_budget_usd = bi.read(cx).value().trim().parse::<f64>().unwrap_or(10.0).max(0.5);
                                        let max_minutes = mi.read(cx).value().trim().parse::<u64>().unwrap_or(360).max(5);
                                        let max_failures = fi.read(cx).value().trim().parse::<u32>().unwrap_or(2).max(1);
                                        let protected_paths: Vec<String> = pi
                                            .read(cx)
                                            .value()
                                            .split(',')
                                            .map(|s| s.trim().to_string())
                                            .filter(|s| !s.is_empty())
                                            .collect();
                                        let cfg = NightShiftConfig {
                                            max_budget_usd,
                                            max_minutes,
                                            max_failures,
                                            protected_paths,
                                            ..Default::default()
                                        };
                                        let proj2 = proj.clone();
                                        window.close_dialog(cx);
                                        e_start.update(cx, |m, cx| {
                                            if let Err(err) = m.start_night_shift(proj2, cfg, cx) {
                                                m.notify(
                                                    "ns-err",
                                                    moe_plugins::wit_ui::Notification {
                                                        title: err,
                                                        body: None,
                                                        color: moe_plugins::wit_ui::Color::Red,
                                                        progress: moe_plugins::wit_ui::Progress::None,
                                                        sticky: false,
                                                        buttons: vec![],
                                                    },
                                                );
                                                cx.notify();
                                            }
                                        });
                                    }),
                            )
                        }),
                )
                .into_any_element()
        });
    }
}

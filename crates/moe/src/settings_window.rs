//! The Settings window (⌘,): general (language, orchestrator, thinking), plugins, agents.
//! Every change goes through the main window's `Moe`.

use gpui::{AnyWindowHandle, Context, Entity, FontWeight, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, prelude::*, px};
use gpui_component::button::Button;
use gpui_component::setting::{SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings};
use gpui_component::switch::Switch;
use gpui_component::{Icon, Sizable as _, h_flex, v_flex};
use moe_acp::AgentKind;
use moe_core::Level;
use moe_i18n::Lang;

use crate::app::Moe;
use crate::bx;
use crate::theme::Pal;

pub struct SettingsWindow {
    main: Entity<Moe>,
    main_window: AnyWindowHandle,
    _sub: Subscription,
}

impl SettingsWindow {
    pub fn new(main: Entity<Moe>, main_window: AnyWindowHandle, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&main, |_, _, cx| cx.notify());
        Self { main, main_window, _sub }
    }
}

fn chip(text: impl Into<SharedString>, p: &Pal) -> impl IntoElement {
    div().px(px(6.)).py(px(1.)).rounded(px(5.)).bg(p.fill).text_size(px(11.5)).text_color(p.muted).child(text.into())
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let m = self.main.read(cx);
        let i = &m.i18n;
        let main_window = self.main_window;

        let (lang_get, lang_set) = (self.main.clone(), self.main.clone());
        let (lvl_get, lvl_set) = (self.main.clone(), self.main.clone());
        let (th_get, th_set) = (self.main.clone(), self.main.clone());
        let (td_get, td_set) = (self.main.clone(), self.main.clone());
        let general = SettingPage::new(i.t("set-general")).icon(Icon::empty().path(bx!("cog"))).group(
            SettingGroup::new()
                .item(SettingItem::new(
                    i.t("set-language"),
                    SettingField::dropdown(
                        vec![("en".into(), "English".into()), ("pt-BR".into(), "Português (Brasil)".into())],
                        move |cx| SharedString::from(lang_get.read(cx).i18n.lang.code()),
                        move |v, cx| {
                            let Some(lang) = Lang::from_code(&v) else { return };
                            let main = lang_set.clone();
                            // Deferred: the dialog lives in that window, which is busy dispatching this click.
                            cx.defer(move |cx| {
                                let _ = main_window.update(cx, |_, window, cx| main.update(cx, |m, cx| m.set_lang(lang, window, cx)));
                            });
                        },
                    ),
                ))
                .item(
                    SettingItem::new(
                        i.t("set-orchestrator"),
                        SettingField::dropdown(
                            Level::ALL.iter().map(|l| (SharedString::from(l.code()), SharedString::from(i.t(&format!("lvl-name-{}", l.code()))))).collect(),
                            move |cx| SharedString::from(lvl_get.read(cx).level.code()),
                            move |v, cx| {
                                if let Some(l) = Level::ALL.into_iter().find(|l| l.code() == v.as_ref()) {
                                    lvl_set.update(cx, |m, cx| m.set_level(l, cx));
                                }
                            },
                        ),
                    )
                    .description(Level::ALL.iter().map(|l| format!("{} — {}", l.code(), i.t(&format!("lvl-{}", l.code())))).collect::<Vec<_>>().join("\n")),
                )
                .item(
                    SettingItem::new(
                        i.t("set-thinking-display"),
                        SettingField::dropdown(
                            ["summarized", "highlights", "omitted"].iter().map(|k| (SharedString::from(*k), SharedString::from(i.t(&format!("thinking-{k}"))))).collect(),
                            move |cx| SharedString::from(td_get.read(cx).thinking_display.clone()),
                            move |v, cx| {
                                td_set.update(cx, |m, cx| {
                                    m.thinking_display = v.to_string();
                                    m.save_settings();
                                    cx.notify();
                                });
                            },
                        ),
                    )
                    .description(i.t("set-thinking-display-hint")),
                )
                .item(
                    SettingItem::new(
                        i.t("set-thinking"),
                        SettingField::switch(
                            move |cx| th_get.read(cx).thinking_expanded,
                            move |v, cx| {
                                th_set.update(cx, |m, cx| {
                                    m.thinking_expanded = v;
                                    m.save_settings();
                                    cx.notify();
                                });
                            },
                        ),
                    )
                    .description(i.t("set-thinking-hint")),
                ),
        );

        // Plugins, like Claude Code's /plugin manager: name, source, permissions, toggle.
        let plugins = m.plugins.plugins();
        let mut group = SettingGroup::new().description(i.t("set-plugins-hint"));
        for pl in plugins {
            let main = self.main.clone();
            let name = pl.name.clone();
            let (builtin_t, err_t, perms_t) = (i.t("set-builtin"), i.t("set-plugin-error"), i.t("set-permissions"));
            group = group.item(SettingItem::render(move |_, _, _| {
                let main = main.clone();
                let name = name.clone();
                let p = p;
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(12.))
                    .py(px(4.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(pl.name.clone()))
                                    .child(div().text_size(px(12.)).text_color(p.subtle).child(pl.version.clone()))
                                    .when(pl.builtin, |d| d.child(chip(builtin_t.clone(), &p))),
                            )
                            .child(div().text_size(px(13.)).text_color(p.muted).child(pl.description.clone()))
                            .when(!pl.permissions.is_empty(), |d| {
                                d.child(h_flex().gap(px(4.)).flex_wrap().child(div().text_size(px(11.5)).text_color(p.subtle).child(perms_t.clone())).children(pl.permissions.iter().map(|x| chip(x.clone(), &p))))
                            })
                            .when_some(pl.error.clone(), |d, e| d.child(div().text_size(px(12.)).text_color(p.red).child(format!("{err_t}: {e}")))),
                    )
                    .child(Switch::new(SharedString::from(format!("plugin-{name}"))).checked(pl.enabled).on_click(move |on: &bool, _, cx| {
                        let on = *on;
                        main.update(cx, |m, cx| m.set_plugin_enabled(&name, on, cx));
                    }))
            }));
        }
        let dir = moe_plugins::plugins_dir();
        let open_t = i.t("set-open-plugins");
        let new_t = i.t("set-new-plugin");
        group = group.item(SettingItem::render(move |_, _, _| {
            let dir = dir.clone();
            h_flex()
                .gap(px(8.))
                .child(Button::new("open-plugins").small().icon(Icon::empty().path(bx!("folder"))).label(open_t.clone()).on_click(move |_, _, _| {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new("open").arg(&dir).spawn();
                }))
                .child(div().text_size(px(12.5)).text_color(p.subtle).child(new_t.clone()))
        }));
        let plugins_page = SettingPage::new(i.t("set-plugins")).icon(Icon::empty().path(bx!("wrench"))).group(group);

        let agents = AgentKind::ALL.iter().fold(SettingGroup::new().description(i.t("set-agents-hint")), |g, a| {
            let bin = match a {
                AgentKind::Claude => "claude",
                AgentKind::Codex => "codex",
                AgentKind::Agy => "agy",
            };
            let found = moe_acp::which(bin).map_or_else(|| "—".to_string(), |p| p.display().to_string());
            g.item(SettingItem::new(a.name(), SettingField::render(move |_, _, _| div().text_size(px(13.)).child(found.clone()))))
        });
        let agents_page = SettingPage::new(i.t("set-agents")).icon(Icon::empty().path(bx!("terminal"))).group(agents);

        div().size_full().bg(p.content).text_color(p.text).child(
            Settings::new("settings").sidebar_width(px(200.)).default_selected_index(SelectIndex { page_ix: 0, group_ix: None }).pages([general, plugins_page, agents_page]),
        )
    }
}

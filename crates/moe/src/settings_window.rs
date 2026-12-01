//! The Settings window (⌘,): general (language, orchestrator, thinking), plugins, agents.
//! Every change goes through the main window's `Moe`.

use std::collections::BTreeMap;

use gpui::{AnyWindowHandle, ClipboardItem, Context, Entity, FontWeight, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, prelude::*, px, svg};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::setting::{SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings};
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use moe_acp::AgentKind;
use moe_core::Level;
use moe_i18n::{I18n, Lang};

use crate::app::Moe;
use crate::ph;
use crate::theme::Pal;

pub struct SettingsWindow {
    main: Entity<Moe>,
    main_window: AnyWindowHandle,
    rules: crate::settings_rules::Rules,
    perms: crate::settings_permissions::Perms,
    enhance_probe: Option<(Vec<AgentKind>, Vec<AgentKind>)>,
    enhance_editor: Option<Entity<TextareaState>>,
    enhance_sub: Option<Subscription>,
    enhance_saved_flash: bool,
    _sub: Subscription,
}

impl SettingsWindow {
    pub fn new(main: Entity<Moe>, main_window: AnyWindowHandle, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&main, |_, _, cx| cx.notify());
        cx.spawn(async move |weak, cx| {
            let probe = cx
                .background_executor()
                .spawn(async move { crate::enhance::detect_installed_and_signed_in() })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.enhance_probe = Some(probe);
                cx.notify();
            });
        })
        .detach();
        Self {
            main,
            main_window,
            rules: crate::settings_rules::Rules::default(),
            perms: crate::settings_permissions::Perms::default(),
            enhance_probe: None,
            enhance_editor: None,
            enhance_sub: None,
            enhance_saved_flash: false,
            _sub,
        }
    }
}

impl SettingsWindow {
    pub fn rules_mut(&mut self) -> &mut crate::settings_rules::Rules {
        &mut self.rules
    }
    pub fn perms_mut(&mut self) -> &mut crate::settings_permissions::Perms {
        &mut self.perms
    }
    pub fn main_rules(&self, cx: &gpui::App) -> Vec<moe_core::permrules::PermRule> {
        self.main.read(cx).perm_rules.clone()
    }
    pub fn main_handle(&self) -> Entity<Moe> {
        self.main.clone()
    }
    pub fn rules_selected(&self) -> String {
        self.rules.selected()
    }
    pub fn select_rule(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        self.rules.select(path);
        cx.notify();
    }
}

fn plugin_icon(name: &str) -> &'static str {
    match name {
        "backboard" => ph!("columns"),
        "scm" => ph!("git-merge"),
        "stats-band" => ph!("list-checks"),
        _ => ph!("wrench"),
    }
}

/// Groups & deduplicates raw plugin permissions (e.g. `read:/a`, `read:/b`, `open:/App`, `open:/App`)
/// into concise capability buckets `(kind, icon, label, targets)` so cards stay clean and scannable.
fn group_permissions(perms: &[String], i: &I18n) -> Vec<(String, &'static str, String, Vec<String>)> {
    let mut order: Vec<String> = vec![];
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for raw in perms {
        let (kind, target) = raw.split_once(':').map_or((raw.as_str(), None), |(k, v)| (k, Some(v)));
        if !map.contains_key(kind) {
            order.push(kind.to_string());
        }
        let entry = map.entry(kind.to_string()).or_default();
        if let Some(t) = target {
            if !entry.iter().any(|x| x == t) {
                entry.push(t.to_string());
            }
        }
    }
    order
        .into_iter()
        .map(|kind| {
            let targets = map.remove(&kind).unwrap_or_default();
            let (ic, key) = match kind.as_str() {
                "ui" => (ph!("columns"), "set-perm-ui"),
                "board" => (ph!("list-checks"), "set-perm-board"),
                "copy" => (ph!("copy-simple"), "set-perm-copy"),
                "read" => (ph!("folder-simple"), "set-perm-read"),
                "mcp" => (ph!("tree-structure"), "set-perm-mcp"),
                "open" => (ph!("globe-simple"), "set-perm-open"),
                "exec" => (ph!("terminal-window"), "set-perm-exec"),
                _ => (ph!("shield"), ""),
            };
            let label = if key.is_empty() { kind.clone() } else { i.t(key) };
            (kind, ic, label, targets)
        })
        .collect()
}

fn badge(text: impl Into<SharedString>, bg: gpui::Hsla, fg: gpui::Hsla) -> impl IntoElement {
    div()
        .px(px(7.))
        .py(px(2.))
        .rounded(px(6.))
        .bg(bg)
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(text.into())
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let (projects, i18n, saved_instructions) = {
            let m = self.main.read(cx);
            (m.projects.clone(), I18n::new(m.i18n.lang), m.enhance_instructions.clone())
        };
        let ph_custom = i18n.t("set-enhance-custom-placeholder");
        if self.enhance_editor.is_none() {
            let ed = cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 12).placeholder(ph_custom));
            let init = saved_instructions.clone();
            ed.update(cx, |st, cx| st.set_value(init, window, cx));
            let sub = cx.subscribe_in(&ed, window, |this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.enhance_saved_flash = false;
                    cx.notify();
                }
            });
            self.enhance_editor = Some(ed);
            self.enhance_sub = Some(sub);
        }
        let enhance_editor = self.enhance_editor.clone();
        let saved_flash = self.enhance_saved_flash;
        let rules_page = crate::settings_rules::page(self, &projects, &i18n, p, window, cx);
        let perms_page = crate::settings_permissions::page(self, &i18n, p, cx);
        let m = self.main.read(cx);
        let i = &m.i18n;
        let main_window = self.main_window;

        let (lang_get, lang_set) = (self.main.clone(), self.main.clone());
        let (lvl_get, lvl_set) = (self.main.clone(), self.main.clone());
        let (th_get, th_set) = (self.main.clone(), self.main.clone());
        let (td_get, td_set) = (self.main.clone(), self.main.clone());
        let (nt_get, nt_set) = (self.main.clone(), self.main.clone());
        let general = SettingPage::new(i.t("set-general")).icon(Icon::empty().path(ph!("gear-six"))).group(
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
                )
                .item(
                    SettingItem::new(
                        i.t("set-notifications"),
                        SettingField::switch(
                            move |cx| nt_get.read(cx).notifications,
                            move |v, cx| {
                                nt_set.update(cx, |m, cx| {
                                    m.notifications = v;
                                    m.save_settings();
                                    cx.notify();
                                });
                            },
                        ),
                    )
                    .description(i.t("set-notifications-hint")),
                )
                .item(SettingItem::new(
                    i.t("set-about"),
                    SettingField::render(move |_, _, _| {
                        div().text_size(px(12.)).text_color(p.subtle).child(format!("Moe {} · {}", moe_core::version::full(), env!("MOE_GIT")))
                    }),
                )),
        );

        // Plugins: clean cards with semantic icons, deduplicated capability pills (hover for full paths), and toggle.
        let plugins = m.plugins.plugins();
        let mono = cx.theme().mono_font_family.clone();
        let mut group = SettingGroup::new().description(i.t("set-plugins-hint"));
        for pl in plugins {
            let main = self.main.clone();
            let name = pl.name.clone();
            let (builtin_t, err_t) = (i.t("set-builtin"), i.t("set-plugin-error"));
            let grouped = group_permissions(&pl.permissions, i);
            let mono = mono.clone();
            group = group.item(SettingItem::render(move |_, _, _| {
                let main = main.clone();
                let name = name.clone();
                let grouped = grouped.clone();
                let mono = mono.clone();
                let p = p;
                let on = pl.enabled;
                let ic_bg = if on { p.sel } else { p.fill };
                let ic_fg = if on { p.acc } else { p.subtle };
                v_flex()
                    .w_full()
                    .gap(px(10.))
                    .p(px(14.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(if on { p.border } else { p.line })
                    .bg(p.card)
                    .child(
                        h_flex()
                            .w_full()
                            .items_start()
                            .gap(px(12.))
                            .child(
                                div()
                                    .size(px(34.))
                                    .flex_none()
                                    .rounded(px(9.))
                                    .bg(ic_bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(svg().path(plugin_icon(&pl.name)).size(px(18.)).text_color(ic_fg)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(
                                        h_flex()
                                            .gap(px(7.))
                                            .items_center()
                                            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(pl.name.clone()))
                                            .child(div().font_family(mono.clone()).text_size(px(11.5)).text_color(p.subtle).child(format!("v{}", pl.version)))
                                            .when(pl.builtin, |d| d.child(badge(builtin_t.clone(), p.fill, p.muted))),
                                    )
                                    .child(div().text_size(px(13.)).line_height(px(19.)).text_color(p.muted).child(pl.description.clone())),
                            )
                            .child(
                                div().pt(px(2.)).flex_none().child(
                                    Switch::new(SharedString::from(format!("plugin-{name}"))).checked(on).on_click(move |checked: &bool, _, cx| {
                                        let checked = *checked;
                                        main.update(cx, |m, cx| m.set_plugin_enabled(&name, checked, cx));
                                    }),
                                ),
                            ),
                    )
                    .when(!grouped.is_empty(), |d| {
                        let pl_name = pl.name.clone();
                        d.child(
                            h_flex()
                                .w_full()
                                .pl(px(46.))
                                .gap(px(6.))
                                .flex_wrap()
                                .children(grouped.into_iter().map(move |(kind, ic, label, targets)| {
                                    let count = targets.len();
                                    let text = if count > 1 {
                                        format!("{label} · {count}")
                                    } else if count == 1 {
                                        let short = targets[0].rsplit(['/', '\\']).next().unwrap_or(&targets[0]);
                                        format!("{label}: {short}")
                                    } else {
                                        label
                                    };
                                    let tip = (!targets.is_empty()).then(|| targets.join("\n"));
                                    h_flex()
                                        .id(SharedString::from(format!("perm-{pl_name}-{kind}")))
                                        .gap(px(5.))
                                        .items_center()
                                        .px(px(8.))
                                        .py(px(3.))
                                        .rounded(px(7.))
                                        .border_1()
                                        .border_color(p.line)
                                        .bg(p.hover)
                                        .text_size(px(11.5))
                                        .text_color(p.muted)
                                        .child(svg().path(ic).size(px(13.)).flex_none().text_color(p.subtle))
                                        .child(text)
                                        .when_some(tip, |el, t| {
                                            el.tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(t.clone()).build(window, cx))
                                        })
                                })),
                        )
                    })
                    .when_some(pl.error.clone(), |d, e| {
                        d.child(
                            h_flex()
                                .ml(px(46.))
                                .gap(px(6.))
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(p.red.opacity(0.3))
                                .bg(p.red.opacity(0.08))
                                .text_size(px(12.))
                                .text_color(p.red)
                                .child(svg().path(ph!("warning-circle")).size(px(14.)).flex_none().text_color(p.red))
                                .child(format!("{err_t}: {e}")),
                        )
                    })
            }));
        }
        let dir = moe_plugins::plugins_dir();
        let (open_t, copy_tip) = (i.t("set-open-plugins"), i.t("set-copy-cmd"));
        let mono_foot = mono.clone();
        group = group.item(SettingItem::render(move |_, _, _| {
            let dir = dir.clone();
            let mono_foot = mono_foot.clone();
            let copy_tip = copy_tip.clone();
            h_flex()
                .w_full()
                .pt(px(4.))
                .items_center()
                .justify_between()
                .gap(px(10.))
                .flex_wrap()
                .child(Button::new("open-plugins").small().outline().icon(Icon::empty().path(ph!("folder-simple"))).label(open_t.clone()).on_click(move |_, _, _| {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = crate::platform::open_path(dir.as_os_str());
                }))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.card)
                        .child(div().font_family(mono_foot).text_size(px(11.5)).text_color(p.muted).child("npx moe-plugin new <name>"))
                        .child(
                            Button::new("copy-plugin-cmd")
                                .ghost()
                                .xsmall()
                                .icon(Icon::empty().path(ph!("copy-simple")))
                                .tooltip(copy_tip)
                                .on_click(|_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string("npx moe-plugin new ".into()));
                                }),
                        ),
                )
        }));
        let plugins_page = SettingPage::new(i.t("set-plugins")).icon(Icon::empty().path(ph!("wrench"))).group(group);

        let (ag_get, ag_set) = (self.main.clone(), self.main.clone());
        let (oa_set, om_set, wa_set, wm_set) = (self.main.clone(), self.main.clone(), self.main.clone(), self.main.clone());
        let eff_orch_agent = crate::orchestra::global_pick("orch_agent")
            .and_then(|c| AgentKind::from_code(&c))
            .unwrap_or(m.agent);
        let eff_worker_agent = crate::orchestra::global_pick("worker_agent").and_then(|c| AgentKind::from_code(&c));
        let worker_same_agent = crate::session::allow_orch_choice_for_worker_model(eff_orch_agent, eff_worker_agent);
        let first_by_agent: std::collections::HashMap<AgentKind, String> = AgentKind::ALL
            .into_iter()
            .filter_map(|a| m.models_for(a).into_iter().next().map(|md| (a, md.id)))
            .collect();
        let engine_opts: Vec<(SharedString, SharedString)> = AgentKind::ALL
            .iter()
            .map(|a| (SharedString::from(a.code()), SharedString::from(a.name())))
            .collect();
        let mut role_opts = vec![(SharedString::from(""), SharedString::from(i.t("model-default")))];
        role_opts.extend(engine_opts.clone());
        let mut worker_role_opts = vec![(SharedString::from(""), SharedString::from(i.t("orch-workers-auto")))];
        worker_role_opts.extend(engine_opts.clone());
        let mut orch_model_opts = vec![(SharedString::from(""), SharedString::from(i.t("model-default")))];
        orch_model_opts.extend(m.models_for(eff_orch_agent).into_iter().map(|md| (SharedString::from(md.id), SharedString::from(md.name))));
        let mut worker_model_opts = Vec::new();
        if worker_same_agent {
            worker_model_opts.push((SharedString::from(""), SharedString::from(i.t("model-default"))));
        }
        if let Some(wa) = eff_worker_agent {
            worker_model_opts.extend(m.models_for(wa).into_iter().map(|md| (SharedString::from(md.id), SharedString::from(md.name))));
        }
        let fallback_worker_model = eff_worker_agent
            .filter(|_| !worker_same_agent)
            .and_then(|wa| first_by_agent.get(&wa).cloned())
            .unwrap_or_default();

        let mut roles_group = SettingGroup::new()
            .title(i.t("set-role-engines"))
            .description(i.t("set-role-engines-hint"))
            .item(
                SettingItem::new(
                    i.t("set-default-engine"),
                    SettingField::dropdown(
                        engine_opts,
                        move |cx| SharedString::from(ag_get.read(cx).agent.code()),
                        move |v, cx| {
                            if let Some(a) = AgentKind::from_code(&v) {
                                ag_set.update(cx, |m, cx| m.set_agent(a, cx));
                            }
                        },
                    ),
                )
                .description(i.t("set-default-engine-hint")),
            )
            .item(SettingItem::new(
                i.t("orch-agent"),
                SettingField::dropdown(
                    role_opts,
                    move |_| SharedString::from(crate::orchestra::global_pick("orch_agent").unwrap_or_default()),
                    move |v, cx| {
                        crate::orchestra::set_global_pick("orch_agent", if v.is_empty() { None } else { Some(&v) });
                        crate::orchestra::set_global_pick("orch_model", None);
                        oa_set.update(cx, super::app::Moe::board_changed);
                    },
                ),
            ))
            .item(SettingItem::new(
                format!("{} · {}", i.t("orch-agent"), i.t("pick-model")),
                SettingField::dropdown(
                    orch_model_opts,
                    move |_| SharedString::from(crate::orchestra::global_pick("orch_model").unwrap_or_default()),
                    move |v, cx| {
                        crate::orchestra::set_global_pick("orch_model", if v.is_empty() { None } else { Some(&v) });
                        om_set.update(cx, super::app::Moe::board_changed);
                    },
                ),
            ))
            .item(SettingItem::new(
                i.t("orch-workers"),
                SettingField::dropdown(
                    worker_role_opts,
                    move |_| SharedString::from(crate::orchestra::global_pick("worker_agent").unwrap_or_default()),
                    move |v, cx| {
                        let picked = (!v.is_empty()).then_some(v.as_ref());
                        let def_m = picked
                            .and_then(AgentKind::from_code)
                            .filter(|a| *a != eff_orch_agent)
                            .and_then(|a| first_by_agent.get(&a).cloned());
                        crate::orchestra::set_global_pick("worker_agent", picked);
                        crate::orchestra::set_global_pick("worker_model", def_m.as_deref());
                        wa_set.update(cx, super::app::Moe::board_changed);
                    },
                ),
            ));
        if eff_worker_agent.is_some() {
            roles_group = roles_group.item(SettingItem::new(
                format!("{} · {}", i.t("orch-workers"), i.t("pick-model")),
                SettingField::dropdown(
                    worker_model_opts,
                    move |_| {
                        let cur = crate::orchestra::global_pick("worker_model").unwrap_or_default();
                        SharedString::from(if cur.is_empty() && !worker_same_agent { fallback_worker_model.clone() } else { cur })
                    },
                    move |v, cx| {
                        crate::orchestra::set_global_pick("worker_model", if v.is_empty() { None } else { Some(&v) });
                        wm_set.update(cx, super::app::Moe::board_changed);
                    },
                ),
            ));
        }

        let (found_t, missing_t, no_acc_t, add_acc_t, signin_t, remove_t) = (
            i.t("set-cli-found"),
            i.t("set-cli-missing"),
            i.t("set-account-none"),
            i.t("set-account-add"),
            i.t("set-account-signin"),
            i.t("set-account-remove"),
        );
        let extra_profiles = self.main.read(cx).agent_profiles.clone();
        let moe_for_profiles = self.main.clone();
        let mut agents = SettingGroup::new().title(i.t("set-cli-status")).description(i.t("set-agents-hint"));
        for a in AgentKind::ALL {
            let bin = match a {
                AgentKind::Claude => "claude",
                AgentKind::Codex => "codex",
                AgentKind::Agy => "agy",
            };
            let path = moe_acp::which(bin).map(|p| p.display().to_string());
            let account = crate::accounts::agent_account(a).map(|acc| acc.display());
            let mono_cli = mono.clone();
            let (ft, mt, add_t) = (found_t.clone(), missing_t.clone(), add_acc_t.clone());
            let supports_profiles = crate::accounts::AgentProfile::env_var(a).is_some();
            let moe_add = moe_for_profiles.clone();
            let desc = match (&path, &account) {
                (Some(_), Some(acc)) => acc.clone(),
                (Some(_), None) => no_acc_t.clone(),
                (None, _) => String::new(),
            };
            let item = SettingItem::new(
                a.name(),
                SettingField::render(move |_, _, _| {
                    let ok = path.is_some();
                    let moe_btn = moe_add.clone();
                    h_flex()
                        .gap(px(8.))
                        .items_center()
                        .when_some(path.clone(), |d, bp| {
                            d.child(div().font_family(mono_cli.clone()).text_size(px(12.)).text_color(p.subtle).child(bp))
                        })
                        .child(badge(
                            if ok { ft.clone() } else { mt.clone() },
                            if ok { p.green.opacity(if p.dark { 0.16 } else { 0.12 }) } else { p.fill },
                            if ok { p.green } else { p.subtle },
                        ))
                        .when(ok && supports_profiles, |d| {
                            d.child(
                                Button::new(SharedString::from(format!("add-acc-{}", a.code())))
                                    .ghost()
                                    .xsmall()
                                    .label(add_t.clone())
                                    .on_click(move |_, _, cx| {
                                        moe_btn.update(cx, |m, cx| m.add_agent_profile(a, cx));
                                    }),
                            )
                        })
                }),
            );
            agents = agents.item(if desc.is_empty() { item } else { item.description(desc) });

            for prof in extra_profiles.iter().filter(|pr| pr.agent_kind() == Some(a)) {
                let prof_acc = crate::accounts::agent_account_in(a, Some(&prof.config_dir))
                    .map_or_else(|| no_acc_t.clone(), |acc| acc.display());
                let prof_login = prof.clone();
                let prof_id = prof.id.clone();
                let (si_t, rm_t) = (signin_t.clone(), remove_t.clone());
                let moe_rm = moe_for_profiles.clone();
                agents = agents.item(
                    SettingItem::new(
                        format!("{} · {}", a.name(), prof.label),
                        SettingField::render(move |_, _, _| {
                            let pl = prof_login.clone();
                            let pid = prof_id.clone();
                            let m_rm = moe_rm.clone();
                            h_flex()
                                .gap(px(6.))
                                .items_center()
                                .child(
                                    Button::new(SharedString::from(format!("signin-{pid}")))
                                        .ghost()
                                        .xsmall()
                                        .label(si_t.clone())
                                        .on_click(move |_, _, _| {
                                            if let Err(e) = crate::accounts::launch_profile_login(&pl) {
                                                tracing::warn!(profile = %pl.id, error = %e, "profile login failed");
                                            }
                                        }),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("rm-prof-{pid}")))
                                        .ghost()
                                        .xsmall()
                                        .label(rm_t.clone())
                                        .on_click(move |_, _, cx| {
                                            let id = pid.clone();
                                            m_rm.update(cx, |m, cx| m.remove_agent_profile(&id, cx));
                                        }),
                                )
                        }),
                    )
                    .description(prof_acc),
                );
            }
        }
        let agents_page = SettingPage::new(i.t("set-agents")).icon(Icon::empty().path(ph!("terminal-window"))).groups([roles_group, agents]);

        let (probe_loaded, installed_agents, signed_in_agents) = match &self.enhance_probe {
            Some((inst, signed)) => (true, inst.as_slice(), signed.as_slice()),
            None => (false, [].as_slice(), [].as_slice()),
        };
        let resolved_targets = crate::enhance::resolve_enhancer_targets_with(
            installed_agents,
            signed_in_agents,
            m.enhance_agent,
            None,
            |a| m.models_for(a),
            m.agent,
        );
        let (eff_enhance_agent, auto_model) = resolved_targets
            .first()
            .cloned()
            .unwrap_or((m.agent, None));
        let auto_target_label = match auto_model.as_deref() {
            Some(md) => format!("{} ({md})", eff_enhance_agent.name()),
            None => eff_enhance_agent.name().to_string(),
        };

        let missing_sfx = i.t("set-enhance-engine-missing");
        let mut enh_engine_opts = vec![(SharedString::from(""), SharedString::from(i.t("set-enhance-engine-auto")))];
        for a in AgentKind::ALL {
            let label = if !probe_loaded || installed_agents.contains(&a) {
                a.name().to_string()
            } else {
                format!("{} ({missing_sfx})", a.name())
            };
            enh_engine_opts.push((SharedString::from(a.code()), SharedString::from(label)));
        }
        let auto_model_label = match auto_model.as_deref() {
            Some(md) => format!("{} ({md})", i.t("set-enhance-model-auto")),
            None => i.t("set-enhance-model-auto"),
        };
        let mut enh_model_opts = vec![(SharedString::from(""), SharedString::from(auto_model_label))];
        enh_model_opts.extend(
            crate::enhance::enhancer_models_for(eff_enhance_agent, m.models_for(eff_enhance_agent))
                .into_iter()
                .map(|md| (SharedString::from(md.id), SharedString::from(md.name))),
        );

        let (ea_get, ea_set, em_get, em_set) = (self.main.clone(), self.main.clone(), self.main.clone(), self.main.clone());
        let mut enhance_engine_item = SettingItem::new(
            i.t("set-enhance-engine"),
            SettingField::dropdown(
                enh_engine_opts,
                move |cx| SharedString::from(ea_get.read(cx).enhance_agent.map_or("", |a| a.code())),
                move |v, cx| {
                    let next = (!v.is_empty()).then(|| AgentKind::from_code(&v)).flatten();
                    ea_set.update(cx, |m, cx| m.set_enhance_agent(next, cx));
                },
            ),
        );
        if m.enhance_agent.is_none() {
            enhance_engine_item = enhance_engine_item.description(i.ta("set-enhance-active-auto", &[("target", auto_target_label.into())]));
        }

        let enhance_model_group = SettingGroup::new()
            .title(i.t("set-enhance-model-group"))
            .description(i.t("set-enhance-model-hint"))
            .item(enhance_engine_item)
            .item(SettingItem::new(
                i.t("set-enhance-model"),
                SettingField::dropdown(
                    enh_model_opts,
                    move |cx| SharedString::from(em_get.read(cx).enhance_model.clone().unwrap_or_default()),
                    move |v, cx| {
                        let next = (!v.is_empty()).then(|| v.to_string());
                        em_set.update(cx, |m, cx| m.set_enhance_model(next, cx));
                    },
                ),
            ));

        let (def_title, def_badge, def_body) = (
            SharedString::from(i.t("set-enhance-default-title")),
            SharedString::from(i.t("set-enhance-default-badge")),
            SharedString::from(i.t("set-enhance-default-body")),
        );
        let (cust_title, save_t, clear_t, saved_t) = (
            SharedString::from(i.t("set-enhance-custom-title")),
            SharedString::from(i.t("set-enhance-save")),
            SharedString::from(i.t("set-enhance-clear")),
            SharedString::from(i.t("set-enhance-saved")),
        );
        let (main_save, main_clear) = (self.main.clone(), self.main.clone());
        let (this_save, this_clear) = (cx.entity(), cx.entity());
        let enhance_instructions_group = SettingGroup::new()
            .title(i.t("set-enhance-instructions-group"))
            .description(i.t("set-enhance-instructions-hint"))
            .item(SettingItem::render(move |_, _, _| {
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.card)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(def_title.clone()))
                            .child(badge(def_badge.clone(), p.sel, p.acc)),
                    )
                    .child(div().text_size(px(12.5)).line_height(px(18.)).text_color(p.muted).child(def_body.clone()))
            }))
            .item(SettingItem::render(move |_, _, cx| {
                let Some(ed) = enhance_editor.clone() else {
                    return v_flex().into_any_element();
                };
                let current = ed.read(cx).value().to_string();
                let dirty = current != saved_instructions;
                let has_any = !current.trim().is_empty() || !saved_instructions.trim().is_empty();
                let (m_save, m_clear) = (main_save.clone(), main_clear.clone());
                let (ed_save, ed_clear) = (ed.clone(), ed.clone());
                let (win_save, win_clear) = (this_save.clone(), this_clear.clone());
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(cust_title.clone()))
                            .when(saved_flash && !dirty, |d| {
                                d.child(badge(
                                    saved_t.clone(),
                                    p.green.opacity(if p.dark { 0.16 } else { 0.12 }),
                                    p.green,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(px(8.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(p.line)
                            .bg(p.card)
                            .text_size(px(13.))
                            .child(Textarea::new(&ed).appearance(false)),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(
                                Button::new("enhance-inst-save")
                                    .small()
                                    .primary()
                                    .label(save_t.clone())
                                    .disabled(!dirty)
                                    .on_click(move |_, _, cx| {
                                        let val = ed_save.read(cx).value().to_string();
                                        m_save.update(cx, |m, cx| m.set_enhance_instructions(val, cx));
                                        win_save.update(cx, |s, cx| {
                                            s.enhance_saved_flash = true;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("enhance-inst-clear")
                                    .small()
                                    .outline()
                                    .label(clear_t.clone())
                                    .disabled(!has_any)
                                    .on_click(move |_, window, cx| {
                                        ed_clear.update(cx, |st, cx| st.set_value("", window, cx));
                                        m_clear.update(cx, |m, cx| m.set_enhance_instructions(String::new(), cx));
                                        win_clear.update(cx, |s, cx| {
                                            s.enhance_saved_flash = false;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    )
                    .into_any_element()
            }));
        let enhance_page = SettingPage::new(i.t("set-enhance"))
            .icon(Icon::empty().path(ph!("lightning")))
            .groups([enhance_model_group, enhance_instructions_group]);

        let sidebar_style = gpui::StyleRefinement::default()
            .bg(p.chrome)
            .border_r_1()
            .border_color(p.line)
            .pt(px(14.))
            .pb(px(12.));
        let header_style = gpui::StyleRefinement::default().pt(px(14.)).pr(px(36.));
        div().size_full().bg(p.content).text_color(p.text).child(
            Settings::new("settings")
                .sidebar_width(px(210.))
                .sidebar_style(&sidebar_style)
                .header_style(&header_style)
                .default_selected_index(SelectIndex { page_ix: 0, group_ix: None })
                .pages([general, plugins_page, agents_page, enhance_page, rules_page, perms_page]),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::group_permissions;
    use moe_i18n::{I18n, Lang};

    #[test]
    fn group_permissions_deduplicates_and_preserves_order() {
        let perms = vec![
            "ui".into(),
            "read:~/a".into(),
            "read:~/b".into(),
            "open:/Applications/Backboard.app".into(),
            "open:/Applications/Backboard.app".into(),
            "open:~/git/backboard".into(),
        ];
        let grouped = group_permissions(&perms, &I18n::new(Lang::En));
        assert_eq!(grouped.len(), 3);
        assert_eq!((grouped[0].0.as_str(), grouped[0].3.len()), ("ui", 0));
        assert_eq!((grouped[1].0.as_str(), grouped[1].3.len()), ("read", 2));
        assert_eq!((grouped[2].0.as_str(), grouped[2].3.len()), ("open", 2));
    }
}

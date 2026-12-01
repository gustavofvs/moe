//! The Settings window (⌘,): general (language, orchestrator, thinking), plugins, agents.
//! Every change goes through the main window's `Moe`.

use std::collections::BTreeMap;
use std::time::Duration;

use gpui::{Animation, AnimationExt as _, AnyWindowHandle, ClipboardItem, Context, Entity, FontWeight, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, ease_out_quint, prelude::*, pulsating_between, px, svg};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::setting::{SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings};
use gpui_component::switch::Switch;
use gpui_component::{Icon, Sizable as _, h_flex, v_flex};
use moe_acp::AgentKind;
use moe_core::Level;
use moe_i18n::{I18n, Lang};

use crate::app::Moe;
use crate::ph;
use crate::theme::Pal;

#[derive(Clone)]
struct SettingsToast {
    seq: u64,
    title: String,
    detail: Option<String>,
    is_warn: bool,
    undo_profile_id: Option<String>,
}

pub struct SettingsWindow {
    main: Entity<Moe>,
    main_window: AnyWindowHandle,
    rules: crate::settings_rules::Rules,
    perms: crate::settings_permissions::Perms,
    has_gcloud: bool,
    toast: Option<SettingsToast>,
    toast_seq: u64,
    last_added_profile_id: Option<String>,
    agy_edit_id: Option<String>,
    agy_label_input: Option<Entity<InputState>>,
    agy_key_input: Option<Entity<InputState>>,
    agy_edit_err: Option<String>,
    _sub: Subscription,
}

impl SettingsWindow {
    pub fn new(main: Entity<Moe>, main_window: AnyWindowHandle, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&main, |_, _, cx| cx.notify());
        Self {
            main,
            main_window,
            rules: crate::settings_rules::Rules::default(),
            perms: crate::settings_permissions::Perms::default(),
            has_gcloud: moe_acp::which("gcloud").is_some(),
            toast: None,
            toast_seq: 0,
            last_added_profile_id: None,
            agy_edit_id: None,
            agy_label_input: None,
            agy_key_input: None,
            agy_edit_err: None,
            _sub,
        }
    }

    pub fn show_toast(
        &mut self,
        title: impl Into<String>,
        detail: Option<String>,
        is_warn: bool,
        undo_profile_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        self.toast = Some(SettingsToast {
            seq,
            title: title.into(),
            detail,
            is_warn,
            undo_profile_id,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(5000)).await;
            let _ = this.update(cx, |w, cx| {
                if w.toast_seq == seq {
                    w.toast = None;
                    w.last_added_profile_id = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn open_agy_editor(&mut self, id: String, label: String, window: &mut Window, cx: &mut Context<Self>) {
        let i = &self.main.read(cx).i18n;
        let label_ph = i.t("set-agy-label-ph");
        let key_ph = i.t("set-agy-key-ph");
        let existing_key = self
            .main
            .read(cx)
            .agent_profiles
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| crate::accounts::load_agy_profile_api_key(&p.config_dir))
            .unwrap_or_default();
        let l_in = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder(label_ph);
            s.set_value(label, window, cx);
            s
        });
        let k_in = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder(key_ph);
            if !existing_key.is_empty() {
                s.set_value(existing_key, window, cx);
            }
            s
        });
        self.agy_edit_id = Some(id);
        self.agy_label_input = Some(l_in);
        self.agy_key_input = Some(k_in);
        self.agy_edit_err = None;
        cx.notify();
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
        let (projects, i18n) = {
            let m = self.main.read(cx);
            (m.projects.clone(), I18n::new(m.i18n.lang))
        };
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

        let (found_t, missing_t, no_acc_t, add_acc_t, signin_t, switch_t, config_t, remove_t, save_agy_t, cancel_agy_t, agy_hint_t) = (
            i.t("set-cli-found"),
            i.t("set-cli-missing"),
            i.t("set-account-none"),
            i.t("set-account-add"),
            i.t("set-account-signin"),
            i.t("set-account-switch"),
            i.t("set-account-configure"),
            i.t("set-account-remove"),
            i.t("set-agy-save"),
            i.t("set-agy-cancel"),
            i.t("set-agy-key-hint"),
        );
        let (
            added_hint_t,
            new_badge_t,
            login_opened_t,
            already_editing_t,
            already_editing_hint_t,
            open_studio_t,
            paste_t,
            adc_login_t,
            pasted_t,
            clipboard_empty_t,
            undo_t,
        ) = (
            i.t("set-account-added-hint"),
            i.t("set-account-new"),
            i.t("set-account-login-opened"),
            i.t("set-account-already-editing"),
            i.t("set-account-already-editing-hint"),
            i.t("set-agy-open-studio"),
            i.t("set-agy-paste"),
            i.t("set-agy-adc-login"),
            i.t("set-agy-pasted"),
            i.t("set-agy-clipboard-empty"),
            i.t("set-account-undo"),
        );
        let extra_profiles = self.main.read(cx).agent_profiles.clone();
        let moe_for_profiles = self.main.clone();
        let sw_entity = cx.entity();
        let agy_editing = self.agy_edit_id.clone();
        let agy_label_in = self.agy_label_input.clone();
        let agy_key_in = self.agy_key_input.clone();
        let agy_err = self.agy_edit_err.clone();
        let last_added_id = self.last_added_profile_id.clone();
        let has_gcloud = self.has_gcloud;
        let i18n_for_agents = std::sync::Arc::new(I18n::new(i.lang));
        let mut agents = SettingGroup::new().title(i.t("set-cli-status")).description(i.t("set-agents-hint"));
        for a in AgentKind::ALL {
            let bin = match a {
                AgentKind::Claude => "claude",
                AgentKind::Codex => "codex",
                AgentKind::Agy => "agy",
            };
            let path = moe_acp::which(bin).map(|p| p.display().to_string());
            let account = crate::accounts::agent_account(a).map(|acc| acc.display());
            let extra_count = extra_profiles.iter().filter(|pr| pr.agent_kind() == Some(a)).count();
            let mono_cli = mono.clone();
            let (ft, mt, add_t, sw_t) = (found_t.clone(), missing_t.clone(), add_acc_t.clone(), switch_t.clone());
            let (login_t_sw, added_hint_c, already_t_c, already_hint_c) = (
                login_opened_t.clone(),
                added_hint_t.clone(),
                already_editing_t.clone(),
                already_editing_hint_t.clone(),
            );
            let i_add = i18n_for_agents.clone();
            let supports_profiles = crate::accounts::AgentProfile::supports_profiles(a);
            let moe_add = moe_for_profiles.clone();
            let sw_add = sw_entity.clone();
            let sw_switch = sw_entity.clone();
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
                    let sw_btn = sw_add.clone();
                    let sw_sw_btn = sw_switch.clone();
                    let login_sw = login_t_sw.clone();
                    let added_hint = added_hint_c.clone();
                    let already_t = already_t_c.clone();
                    let already_hint = already_hint_c.clone();
                    let i_click = i_add.clone();
                    v_flex()
                        .items_end()
                        .gap(px(4.))
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .items_center()
                                .child(badge(
                                    if ok { ft.clone() } else { mt.clone() },
                                    if ok { p.green.opacity(if p.dark { 0.16 } else { 0.12 }) } else { p.fill },
                                    if ok { p.green } else { p.subtle },
                                ))
                                .when(extra_count > 0, |d| {
                                    d.child(
                                        div()
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded(px(6.))
                                            .bg(p.acc.opacity(if p.dark { 0.22 } else { 0.14 }))
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.acc)
                                            .child(format!("+{extra_count}"))
                                            .with_animation(
                                                SharedString::from(format!("acc-cnt-{}-{extra_count}", a.code())),
                                                Animation::new(Duration::from_millis(260)).with_easing(ease_out_quint()),
                                                |el, v| el.opacity(0.35 + 0.65 * v),
                                            ),
                                    )
                                })
                                .when(ok && a == AgentKind::Agy, |d| {
                                    d.child(
                                        Button::new("switch-acc-agy")
                                            .ghost()
                                            .xsmall()
                                            .label(sw_t.clone())
                                            .on_click(move |_, _, cx| {
                                                match crate::accounts::launch_agy_account_switch() {
                                                    Ok(()) => sw_sw_btn.update(cx, |w, cx| {
                                                        w.show_toast(login_sw.clone(), None, false, None, cx);
                                                    }),
                                                    Err(e) => {
                                                        tracing::warn!(error = %e, "agy account switch failed");
                                                        sw_sw_btn.update(cx, |w, cx| {
                                                            w.show_toast(e.to_string(), None, true, None, cx);
                                                        });
                                                    }
                                                }
                                            }),
                                    )
                                })
                                .when(ok && supports_profiles, |d| {
                                    d.child(
                                        Button::new(SharedString::from(format!("add-acc-{}", a.code())))
                                            .ghost()
                                            .xsmall()
                                            .label(add_t.clone())
                                            .on_click(move |_, window, cx| {
                                                if a == AgentKind::Agy && sw_btn.read(cx).agy_edit_id.is_some() {
                                                    sw_btn.update(cx, |w, cx| {
                                                        w.show_toast(already_t.clone(), Some(already_hint.clone()), true, None, cx);
                                                    });
                                                    return;
                                                }
                                                if let Some(new_id) = moe_btn.update(cx, |m, cx| m.add_agent_profile(a, cx)) {
                                                    let label = moe_btn
                                                        .read(cx)
                                                        .agent_profiles
                                                        .iter()
                                                        .find(|pr| pr.id == new_id)
                                                        .map(|pr| pr.label.clone())
                                                        .unwrap_or_default();
                                                    let name = format!("{} · {label}", a.name());
                                                    let title = i_click.ta("set-account-added", &[("name", name.into())]);
                                                    let new_id_undo = new_id.clone();
                                                    sw_btn.update(cx, |w, cx| {
                                                        w.last_added_profile_id = Some(new_id.clone());
                                                        if a == AgentKind::Agy {
                                                            w.open_agy_editor(new_id, label, window, cx);
                                                        }
                                                        w.show_toast(title, Some(added_hint.clone()), false, Some(new_id_undo), cx);
                                                    });
                                                }
                                            }),
                                    )
                                }),
                        )
                        .when_some(path.clone(), |d, bp| {
                            d.child(
                                div()
                                    .max_w(px(260.))
                                    .truncate()
                                    .font_family(mono_cli.clone())
                                    .text_size(px(11.))
                                    .text_color(p.subtle)
                                    .child(bp),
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
                let prof_label = prof.label.clone();
                let prof_display_name = format!("{} · {}", a.name(), prof.label);
                let action_t = if a == AgentKind::Agy { config_t.clone() } else { signin_t.clone() };
                let rm_t = remove_t.clone();
                let moe_rm = moe_for_profiles.clone();
                let sw_edit = sw_entity.clone();
                let is_new_prof = last_added_id.as_deref() == Some(prof.id.as_str());
                let new_t_c = new_badge_t.clone();
                let login_t_row = login_opened_t.clone();
                let i_rm = i18n_for_agents.clone();
                agents = agents.item(
                    SettingItem::new(
                        prof_display_name.clone(),
                        SettingField::render(move |_, _, _| {
                            let pl = prof_login.clone();
                            let pid = prof_id.clone();
                            let pid2 = prof_id.clone();
                            let lbl = prof_label.clone();
                            let dname = prof_display_name.clone();
                            let m_rm = moe_rm.clone();
                            let sw_e1 = sw_edit.clone();
                            let sw_e2 = sw_edit.clone();
                            let login_row = login_t_row.clone();
                            let i_rm_c = i_rm.clone();
                            let new_t = new_t_c.clone();
                            h_flex()
                                .gap(px(6.))
                                .items_center()
                                .when(is_new_prof, |d| {
                                    d.child(
                                        div()
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded(px(6.))
                                            .bg(p.green.opacity(if p.dark { 0.22 } else { 0.14 }))
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.green)
                                            .child(new_t)
                                            .with_animation(
                                                SharedString::from(format!("acc-new-{pid}")),
                                                Animation::new(Duration::from_millis(1200))
                                                    .repeat()
                                                    .with_easing(pulsating_between(0.45, 1.0)),
                                                gpui::Styled::opacity,
                                            ),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!("signin-{pid}")))
                                        .ghost()
                                        .xsmall()
                                        .label(action_t.clone())
                                        .on_click(move |_, window, cx| {
                                            if a == AgentKind::Agy {
                                                sw_e1.update(cx, |w, cx| w.open_agy_editor(pid2.clone(), lbl.clone(), window, cx));
                                            } else {
                                                match crate::accounts::launch_profile_login(&pl) {
                                                    Ok(()) => sw_e1.update(cx, |w, cx| {
                                                        w.show_toast(login_row.clone(), None, false, None, cx);
                                                    }),
                                                    Err(e) => {
                                                        tracing::warn!(profile = %pl.id, error = %e, "profile login failed");
                                                        sw_e1.update(cx, |w, cx| {
                                                            w.show_toast(e.to_string(), None, true, None, cx);
                                                        });
                                                    }
                                                }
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
                                            let rm_title = i_rm_c.ta("set-account-removed", &[("name", dname.clone().into())]);
                                            m_rm.update(cx, |m, cx| m.remove_agent_profile(&id, cx));
                                            sw_e2.update(cx, |w, cx| {
                                                if w.agy_edit_id.as_deref() == Some(id.as_str()) {
                                                    w.agy_edit_id = None;
                                                    w.agy_edit_err = None;
                                                }
                                                if w.last_added_profile_id.as_deref() == Some(id.as_str()) {
                                                    w.last_added_profile_id = None;
                                                }
                                                w.show_toast(rm_title, None, false, None, cx);
                                            });
                                        }),
                                )
                        }),
                    )
                    .description(prof_acc),
                );

                if a == AgentKind::Agy
                    && agy_editing.as_deref() == Some(prof.id.as_str())
                    && let (Some(l_in), Some(k_in)) = (agy_label_in.clone(), agy_key_in.clone())
                {
                    let pid_save = prof.id.clone();
                    let prof_adc = prof.clone();
                    let moe_save = moe_for_profiles.clone();
                    let sw_save = sw_entity.clone();
                    let sw_cancel = sw_entity.clone();
                    let sw_paste = sw_entity.clone();
                    let sw_adc = sw_entity.clone();
                    let err_msg = agy_err.clone();
                    let save_l = save_agy_t.clone();
                    let cancel_l = cancel_agy_t.clone();
                    let studio_l = open_studio_t.clone();
                    let paste_l = paste_t.clone();
                    let adc_l = adc_login_t.clone();
                    let pasted_msg = pasted_t.clone();
                    let clip_empty_msg = clipboard_empty_t.clone();
                    let login_adc_msg = login_opened_t.clone();
                    let i_save = i18n_for_agents.clone();
                    agents = agents.item(
                        SettingItem::new(
                            format!("{} · {}", prof.label, config_t),
                            SettingField::render(move |_, _, _| {
                                let pid_s = pid_save.clone();
                                let p_adc = prof_adc.clone();
                                let adc_label = prof_adc.label.clone();
                                let m_s = moe_save.clone();
                                let sw_s = sw_save.clone();
                                let sw_c = sw_cancel.clone();
                                let sw_p = sw_paste.clone();
                                let sw_a = sw_adc.clone();
                                let l_read = l_in.clone();
                                let k_read = k_in.clone();
                                let k_paste = k_in.clone();
                                let pasted_t_c = pasted_msg.clone();
                                let clip_empty_c = clip_empty_msg.clone();
                                let login_adc_c = login_adc_msg.clone();
                                let i_sv = i_save.clone();
                                v_flex()
                                    .gap(px(6.))
                                    .w(px(260.))
                                    .child(
                                        h_flex()
                                            .gap(px(6.))
                                            .flex_wrap()
                                            .child(
                                                Button::new("agy-open-studio")
                                                    .xsmall()
                                                    .outline()
                                                    .label(studio_l.clone())
                                                    .on_click(move |_, _, cx| {
                                                        cx.open_url("https://aistudio.google.com/app/api-keys");
                                                    }),
                                            )
                                            .child(
                                                Button::new("agy-paste-key")
                                                    .xsmall()
                                                    .outline()
                                                    .label(paste_l.clone())
                                                    .on_click(move |_, window, cx| {
                                                        let clip = cx
                                                            .read_from_clipboard()
                                                            .and_then(|c| c.text())
                                                            .map(|s| s.trim().to_string())
                                                            .filter(|s| !s.is_empty());
                                                        if let Some(txt) = clip {
                                                            k_paste.update(cx, |st, cx| st.set_value(txt, window, cx));
                                                            sw_p.update(cx, |w, cx| {
                                                                w.agy_edit_err = None;
                                                                w.show_toast(pasted_t_c.clone(), None, false, None, cx);
                                                            });
                                                        } else {
                                                            sw_p.update(cx, |w, cx| {
                                                                w.show_toast(clip_empty_c.clone(), None, true, None, cx);
                                                            });
                                                        }
                                                    }),
                                            ),
                                    )
                                    .when(has_gcloud, |d| {
                                        d.child(
                                            Button::new("agy-adc-login")
                                                .xsmall()
                                                .outline()
                                                .w_full()
                                                .label(adc_l.clone())
                                                .on_click(move |_, _, cx| {
                                                    match crate::accounts::launch_agy_adc_login(&p_adc) {
                                                        Ok(()) => sw_a.update(cx, |w, cx| {
                                                            w.agy_edit_err = None;
                                                            w.show_toast(login_adc_c.clone(), None, false, None, cx);
                                                        }),
                                                        Err(e) => sw_a.update(cx, |w, cx| {
                                                            w.agy_edit_err = Some(e.to_string());
                                                            cx.notify();
                                                        }),
                                                    }
                                                }),
                                        )
                                    })
                                    .child(Input::new(&l_in).small())
                                    .child(Input::new(&k_in).small())
                                    .when_some(err_msg.clone(), |d, e| {
                                        d.child(div().text_size(px(11.5)).text_color(p.red).child(e))
                                    })
                                    .child(
                                        h_flex()
                                            .gap(px(6.))
                                            .justify_end()
                                            .child(
                                                Button::new("agy-edit-save")
                                                    .xsmall()
                                                    .primary()
                                                    .label(save_l.clone())
                                                    .on_click(move |_, _, cx| {
                                                        let lbl = l_read.read(cx).value().to_string();
                                                        let key = k_read.read(cx).value().to_string();
                                                        let disp_lbl = if lbl.trim().is_empty() { adc_label.clone() } else { lbl.trim().to_string() };
                                                        let res = m_s.update(cx, |m, cx| m.configure_agy_profile(&pid_s, lbl, key, cx));
                                                        let saved_name = format!("{} · {disp_lbl}", AgentKind::Agy.name());
                                                        let saved_title = i_sv.ta("set-account-saved", &[("name", saved_name.into())]);
                                                        sw_s.update(cx, |w, cx| {
                                                            match res {
                                                                Ok(()) => {
                                                                    w.agy_edit_id = None;
                                                                    w.agy_edit_err = None;
                                                                    w.last_added_profile_id = None;
                                                                    w.show_toast(saved_title, None, false, None, cx);
                                                                }
                                                                Err(e) => {
                                                                    w.agy_edit_err = Some(e);
                                                                    cx.notify();
                                                                }
                                                            }
                                                        });
                                                    }),
                                            )
                                            .child(
                                                Button::new("agy-edit-cancel")
                                                    .xsmall()
                                                    .outline()
                                                    .label(cancel_l.clone())
                                                    .on_click(move |_, _, cx| {
                                                        sw_c.update(cx, |w, cx| {
                                                            w.agy_edit_id = None;
                                                            w.agy_edit_err = None;
                                                            cx.notify();
                                                        });
                                                    }),
                                            ),
                                    )
                            }),
                        )
                        .description(agy_hint_t.clone()),
                    );
                }
            }
        }
        let agents_page = SettingPage::new(i.t("set-agents")).icon(Icon::empty().path(ph!("terminal-window"))).groups([roles_group, agents]);

        let sidebar_style = gpui::StyleRefinement::default()
            .bg(p.chrome)
            .border_r_1()
            .border_color(p.line)
            .pt(px(14.))
            .pb(px(12.));
        let header_style = gpui::StyleRefinement::default().pt(px(14.)).pr(px(36.));
        let sw_toast_undo = sw_entity.clone();
        let sw_toast_close = sw_entity.clone();
        let moe_toast_undo = moe_for_profiles.clone();
        div()
            .relative()
            .size_full()
            .bg(p.content)
            .text_color(p.text)
            .child(
                Settings::new("settings")
                    .sidebar_width(px(210.))
                    .sidebar_style(&sidebar_style)
                    .header_style(&header_style)
                    .default_selected_index(SelectIndex { page_ix: 0, group_ix: None })
                    .pages([general, plugins_page, agents_page, rules_page, perms_page]),
            )
            .when_some(self.toast.clone(), |d, t| {
                let sw_u = sw_toast_undo.clone();
                let sw_x = sw_toast_close.clone();
                let m_u = moe_toast_undo.clone();
                let accent = if t.is_warn { p.amber } else { p.green };
                let icon_path = if t.is_warn { ph!("warning-circle") } else { ph!("check-circle") };
                let undo_label = undo_t.clone();
                d.child(
                    div()
                        .absolute()
                        .bottom(px(16.))
                        .right(px(20.))
                        .max_w(px(360.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(10.))
                        .bg(p.card)
                        .border_1()
                        .border_color(accent.opacity(0.45))
                        .shadow_lg()
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .items_center()
                                .child(svg().path(icon_path).size(px(15.)).text_color(accent).flex_shrink_0())
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text)
                                                .child(t.title),
                                        )
                                        .when_some(t.detail, |col, det| {
                                            col.child(div().text_size(px(11.5)).text_color(p.subtle).child(det))
                                        }),
                                )
                                .when_some(t.undo_profile_id, |row, pid| {
                                    row.child(
                                        Button::new("settings-toast-undo")
                                            .ghost()
                                            .xsmall()
                                            .label(undo_label.clone())
                                            .on_click(move |_, _, cx| {
                                                let id = pid.clone();
                                                m_u.update(cx, |m, cx| m.remove_agent_profile(&id, cx));
                                                sw_u.update(cx, |w, cx| {
                                                    if w.agy_edit_id.as_deref() == Some(id.as_str()) {
                                                        w.agy_edit_id = None;
                                                        w.agy_edit_err = None;
                                                    }
                                                    w.last_added_profile_id = None;
                                                    w.toast = None;
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                })
                                .child(
                                    Button::new("settings-toast-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::empty().path(ph!("x")))
                                        .on_click(move |_, _, cx| {
                                            sw_x.update(cx, |w, cx| {
                                                w.toast = None;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        )
                        .with_animation(
                            SharedString::from(format!("settings-toast-{}", t.seq)),
                            Animation::new(Duration::from_millis(240)).with_easing(ease_out_quint()),
                            |el, v| el.opacity(v).mb(px(-12. * (1. - v))),
                        ),
                )
            })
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

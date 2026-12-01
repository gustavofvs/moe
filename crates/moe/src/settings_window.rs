//! The Settings window (⌘,): general (language, orchestrator, thinking), plugins, agents.
//! Every change goes through the main window's `Moe`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use gpui::{AnyWindowHandle, ClipboardItem, Context, Entity, FontWeight, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, prelude::*, px, svg};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::setting::{SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings};
use gpui_component::switch::Switch;
use gpui_component::{Icon, Sizable as _, h_flex, v_flex};
use moe_acp::AgentKind;
use moe_core::Level;
use moe_i18n::{I18n, Lang};

use crate::accounts::AgentProfile;
use crate::app::Moe;
use crate::ph;
use crate::theme::Pal;

/// Background-probed CLI binary paths, signed-in accounts, and per-profile accounts so `render`
/// never blocks the UI thread on filesystem / `PATH` walks.
#[derive(Clone, Debug, Default)]
struct SettingsProbe {
    loaded: bool,
    paths: HashMap<AgentKind, Option<String>>,
    accounts: HashMap<AgentKind, Option<String>>,
    profile_accounts: HashMap<String, Option<String>>,
}

impl SettingsProbe {
    fn collect(profiles: Vec<AgentProfile>) -> Self {
        let mut paths = HashMap::new();
        let mut accounts = HashMap::new();
        for a in AgentKind::ALL {
            let bin = match a {
                AgentKind::Claude => "claude",
                AgentKind::Codex => "codex",
                AgentKind::Agy => "agy",
            };
            paths.insert(a, moe_acp::which(bin).map(|p| p.display().to_string()));
            accounts.insert(a, crate::accounts::agent_account(a).map(|acc| acc.display()));
        }
        let mut profile_accounts = HashMap::with_capacity(profiles.len());
        for prof in profiles {
            let acc = prof
                .agent_kind()
                .and_then(|a| crate::accounts::agent_account_in(a, Some(&prof.config_dir)))
                .map(|acc| acc.display());
            profile_accounts.insert(prof.id, acc);
        }
        Self { loaded: true, paths, accounts, profile_accounts }
    }
}

/// Cached SQLite orchestra role picks so `render` and dropdown getters never hit SQLite on every frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RolePicks {
    orch_agent: Option<String>,
    orch_model: Option<String>,
    worker_agent: Option<String>,
    worker_model: Option<String>,
}

impl RolePicks {
    fn load() -> Self {
        Self {
            orch_agent: crate::orchestra::global_pick("orch_agent"),
            orch_model: crate::orchestra::global_pick("orch_model"),
            worker_agent: crate::orchestra::global_pick("worker_agent"),
            worker_model: crate::orchestra::global_pick("worker_model"),
        }
    }
}

/// Subset of `Moe` state that actually affects the Settings window. Used to ignore unrelated
/// main-window notifications (streaming chunks, terminal ticks, etc.).
#[derive(Clone, PartialEq, Eq)]
struct SettingsFingerprint {
    lang: Lang,
    level: Level,
    thinking_display: String,
    thinking_expanded: bool,
    notifications: bool,
    agent: AgentKind,
    projects_len: usize,
    perm_rules_len: usize,
    plugins_state: Vec<(String, bool, Option<String>)>,
    profiles: Vec<(String, String, String)>,
    models_counts: Vec<(AgentKind, usize)>,
}

impl SettingsFingerprint {
    fn capture(m: &Moe) -> Self {
        Self {
            lang: m.i18n.lang,
            level: m.level,
            thinking_display: m.thinking_display.clone(),
            thinking_expanded: m.thinking_expanded,
            notifications: m.notifications,
            agent: m.agent,
            projects_len: m.projects.len(),
            perm_rules_len: m.perm_rules.len(),
            plugins_state: m.plugins.plugins().into_iter().map(|p| (p.name, p.enabled, p.error)).collect(),
            profiles: m.agent_profiles.iter().map(|p| (p.id.clone(), p.agent.clone(), p.label.clone())).collect(),
            models_counts: AgentKind::ALL.into_iter().map(|a| (a, m.models_for(a).len())).collect(),
        }
    }
}

pub struct SettingsWindow {
    main: Entity<Moe>,
    main_window: AnyWindowHandle,
    rules: crate::settings_rules::Rules,
    perms: crate::settings_permissions::Perms,
    cached_i18n: Option<Arc<I18n>>,
    probe: SettingsProbe,
    role_picks: RolePicks,
    last_fp: Option<SettingsFingerprint>,
    _sub: Subscription,
}

impl SettingsWindow {
    pub fn new(main: Entity<Moe>, main_window: AnyWindowHandle, cx: &mut Context<Self>) -> Self {
        // NOTE: `Moe::open_settings` holds an exclusive mutable lease on `Entity<Moe>`, so never
        // call `main.read(cx)` synchronously inside `new`.
        let _sub = cx.observe(&main, |this, main, cx| {
            let (next_fp, profiles_changed, profiles) = {
                let m = main.read(cx);
                let fp = SettingsFingerprint::capture(m);
                let changed = this.last_fp.as_ref().is_some_and(|prev| prev.profiles != fp.profiles);
                let profs = if changed { Some(m.agent_profiles.clone()) } else { None };
                (fp, changed, profs)
            };
            if this.last_fp.as_ref() != Some(&next_fp) {
                this.last_fp = Some(next_fp);
                if profiles_changed
                    && let Some(profs) = profiles
                {
                    this.spawn_probe(profs, cx);
                }
                cx.notify();
            }
        });
        // Run initial CLI/account/SQLite probes off the UI thread on the next tick so the
        // Settings window opens instantaneously without stalling on PATH / filesystem / SQLite I/O.
        let main_for_init = main.clone();
        cx.spawn(async move |weak, cx| {
            let profiles = main_for_init.read_with(cx, |m, _| m.agent_profiles.clone());
            let (probe, picks) = cx
                .background_executor()
                .spawn(async move { (SettingsProbe::collect(profiles), RolePicks::load()) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.probe = probe;
                this.role_picks = picks;
                cx.notify();
            });
        })
        .detach();
        Self {
            main,
            main_window,
            rules: crate::settings_rules::Rules::default(),
            perms: crate::settings_permissions::Perms::default(),
            cached_i18n: None,
            probe: SettingsProbe::default(),
            role_picks: RolePicks::default(),
            last_fp: None,
            _sub,
        }
    }

    fn spawn_probe(&self, profiles: Vec<AgentProfile>, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx| {
            let probe = cx
                .background_executor()
                .spawn(async move { SettingsProbe::collect(profiles) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.probe = probe;
                cx.notify();
            });
        })
        .detach();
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
        let (projects, main_lang, init_fp) = {
            let m = self.main.read(cx);
            let fp = self.last_fp.is_none().then(|| SettingsFingerprint::capture(m));
            (m.projects.clone(), m.i18n.lang, fp)
        };
        if let Some(fp) = init_fp {
            self.last_fp = Some(fp);
        }
        let i18n = match &self.cached_i18n {
            Some(existing) if existing.lang == main_lang => existing.clone(),
            _ => {
                let fresh = Arc::new(I18n::new(main_lang));
                self.cached_i18n = Some(fresh.clone());
                fresh
            }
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
        let this_entity = cx.entity();
        let picks = self.role_picks.clone();
        let eff_orch_agent = picks
            .orch_agent
            .as_deref()
            .and_then(AgentKind::from_code)
            .unwrap_or(m.agent);
        let eff_worker_agent = picks.worker_agent.as_deref().and_then(AgentKind::from_code);
        let worker_same_agent = crate::session::allow_orch_choice_for_worker_model(eff_orch_agent, eff_worker_agent);
        let first_by_agent: HashMap<AgentKind, String> = AgentKind::ALL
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

        let (oa_e_get, oa_e_set) = (this_entity.clone(), this_entity.clone());
        let (om_e_get, om_e_set) = (this_entity.clone(), this_entity.clone());
        let (wa_e_get, wa_e_set) = (this_entity.clone(), this_entity.clone());
        let (wm_e_get, wm_e_set) = (this_entity.clone(), this_entity);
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
                    move |cx| SharedString::from(oa_e_get.read(cx).role_picks.orch_agent.clone().unwrap_or_default()),
                    move |v, cx| {
                        let picked = (!v.is_empty()).then(|| v.to_string());
                        crate::orchestra::set_global_pick("orch_agent", picked.as_deref());
                        crate::orchestra::set_global_pick("orch_model", None);
                        oa_e_set.update(cx, |w, cx| {
                            w.role_picks.orch_agent = picked;
                            w.role_picks.orch_model = None;
                            cx.notify();
                        });
                        oa_set.update(cx, super::app::Moe::board_changed);
                    },
                ),
            ))
            .item(SettingItem::new(
                format!("{} · {}", i.t("orch-agent"), i.t("pick-model")),
                SettingField::dropdown(
                    orch_model_opts,
                    move |cx| SharedString::from(om_e_get.read(cx).role_picks.orch_model.clone().unwrap_or_default()),
                    move |v, cx| {
                        let picked = (!v.is_empty()).then(|| v.to_string());
                        crate::orchestra::set_global_pick("orch_model", picked.as_deref());
                        om_e_set.update(cx, |w, cx| {
                            w.role_picks.orch_model = picked;
                            cx.notify();
                        });
                        om_set.update(cx, super::app::Moe::board_changed);
                    },
                ),
            ))
            .item(SettingItem::new(
                i.t("orch-workers"),
                SettingField::dropdown(
                    worker_role_opts,
                    move |cx| SharedString::from(wa_e_get.read(cx).role_picks.worker_agent.clone().unwrap_or_default()),
                    move |v, cx| {
                        let picked = (!v.is_empty()).then(|| v.to_string());
                        let def_m = picked
                            .as_deref()
                            .and_then(AgentKind::from_code)
                            .filter(|a| *a != eff_orch_agent)
                            .and_then(|a| first_by_agent.get(&a).cloned());
                        crate::orchestra::set_global_pick("worker_agent", picked.as_deref());
                        crate::orchestra::set_global_pick("worker_model", def_m.as_deref());
                        wa_e_set.update(cx, |w, cx| {
                            w.role_picks.worker_agent = picked;
                            w.role_picks.worker_model = def_m;
                            cx.notify();
                        });
                        wa_set.update(cx, super::app::Moe::board_changed);
                    },
                ),
            ));
        if eff_worker_agent.is_some() {
            roles_group = roles_group.item(SettingItem::new(
                format!("{} · {}", i.t("orch-workers"), i.t("pick-model")),
                SettingField::dropdown(
                    worker_model_opts,
                    move |cx| {
                        let cur = wm_e_get.read(cx).role_picks.worker_model.clone().unwrap_or_default();
                        SharedString::from(if cur.is_empty() && !worker_same_agent { fallback_worker_model.clone() } else { cur })
                    },
                    move |v, cx| {
                        let picked = (!v.is_empty()).then(|| v.to_string());
                        crate::orchestra::set_global_pick("worker_model", picked.as_deref());
                        wm_e_set.update(cx, |w, cx| {
                            w.role_picks.worker_model = picked;
                            cx.notify();
                        });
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
        let extra_profiles = m.agent_profiles.clone();
        let moe_for_profiles = self.main.clone();
        let probe = &self.probe;
        let mut agents = SettingGroup::new().title(i.t("set-cli-status")).description(i.t("set-agents-hint"));
        for a in AgentKind::ALL {
            let path = probe.paths.get(&a).cloned().flatten();
            let account = probe.accounts.get(&a).cloned().flatten();
            let probe_loaded = probe.loaded;
            let mono_cli = mono.clone();
            let (ft, mt, add_t) = (found_t.clone(), missing_t.clone(), add_acc_t.clone());
            let supports_profiles = crate::accounts::AgentProfile::env_var(a).is_some();
            let moe_add = moe_for_profiles.clone();
            let desc = match (probe_loaded, &path, &account) {
                (false, _, _) => "…".to_string(),
                (true, Some(_), Some(acc)) => acc.clone(),
                (true, Some(_), None) => no_acc_t.clone(),
                (true, None, _) => String::new(),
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
                        .child({
                            let (label, bg, fg) = if !probe_loaded {
                                (SharedString::from("…"), p.fill, p.subtle)
                            } else if ok {
                                (SharedString::from(ft.clone()), p.green.opacity(if p.dark { 0.16 } else { 0.12 }), p.green)
                            } else {
                                (SharedString::from(mt.clone()), p.fill, p.subtle)
                            };
                            badge(label, bg, fg)
                        })
                        .when(probe_loaded && ok && supports_profiles, |d| {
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
                let prof_acc = if !probe_loaded {
                    "…".to_string()
                } else {
                    probe
                        .profile_accounts
                        .get(&prof.id)
                        .and_then(|o| o.clone())
                        .unwrap_or_else(|| no_acc_t.clone())
                };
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
                .pages([general, plugins_page, agents_page, rules_page, perms_page]),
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

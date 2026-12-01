//! The kanban board of a project (orchestrator mode): full-height lanes of cards from
//! SQLite, drag-and-drop between lanes, live worker status, and the project's coordinator.

use std::path::{Path, PathBuf};

use gpui::{AnyElement, Context, FontWeight, Hsla, IntoElement, Render, SharedString, Window, div, img, prelude::*, px};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use moe_acp::AgentKind;
use moe_core::Item;
use moe_db::{Card, LANES};

use crate::app::Moe;
use crate::ph;
use crate::theme::{Pal, z};

/// A card being dragged to another lane, and its drag preview.
#[derive(Clone)]
pub struct DragCard {
    id: i64,
    title: String,
}

impl Render for DragCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let mono = cx.theme().mono_font_family.clone();
        v_flex()
            .w(z(248.))
            .px(z(12.))
            .py(z(10.))
            .gap(z(4.))
            .rounded(z(10.))
            .bg(p.card)
            .border_1()
            .border_color(p.acc.opacity(0.65))
            .shadow_md()
            .child(div().font_family(mono).text_size(z(11.)).text_color(p.subtle).child(format!("#{}", self.id)))
            .child(div().text_size(z(13.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).line_clamp(2).child(self.title.clone()))
    }
}

fn eid(name: &'static str, n: i64) -> gpui::ElementId {
    gpui::ElementId::NamedInteger(name.into(), n as u64)
}

/// Strips raw inline markdown (`**`, `__`, `` ` ``, leading `# `) from a single-line status
/// snippet and detects legacy `Error:` / `Erro:` prefixes so raw `**Error:**` never leaks.
fn clean_status_line(raw: &str) -> (String, bool) {
    let line = raw
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default()
        .trim();
    if line.is_empty() {
        return (String::new(), false);
    }
    let cleaned = line
        .trim_start_matches('#')
        .trim_start()
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let trimmed = cleaned.trim();
    for prefix in ["Error:", "Erro:", "ERROR:", "ERRO:"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return (rest.trim().to_string(), true);
        }
    }
    (trimmed.to_string(), false)
}

pub(crate) fn lane_accent(lane: &str, p: &Pal) -> Hsla {
    match lane {
        "building" => p.acc,
        "validating" => p.acc.opacity(0.85),
        "needs_you" => p.amber,
        "ready" => p.green,
        "done" => p.green.opacity(0.7),
        _ => p.subtle,
    }
}

fn board_project_badge(dir: &Path, icon_file: Option<PathBuf>, p: &Pal) -> AnyElement {
    if let Some(f) = icon_file {
        return img(f).size(z(26.)).rounded(z(7.)).flex_none().into_any_element();
    }
    let initial = dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|s| s.chars().next())
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    div()
        .size(z(26.))
        .rounded(z(7.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .bg(p.acc.opacity(if p.dark { 0.18 } else { 0.14 }))
        .border_1()
        .border_color(p.acc.opacity(0.32))
        .text_size(z(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.acc)
        .child(initial)
        .into_any_element()
}

impl Moe {
    pub fn open_board(&mut self, project: PathBuf, cx: &mut Context<Self>) {
        tracing::info!(project = %project.display(), "board opened");
        self.board = Some(project);
        self.current = None;
        cx.notify();
    }

    pub fn board_view(&mut self, project: &Path, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let i = &self.i18n;
        let mono = cx.theme().mono_font_family.clone();
        let cards = self.project_cards(project);
        let name = self.project_name(project);
        let icon_file = self.project_icon_file(project);
        let wip = cards.iter().filter(|c| c.in_wip()).count();
        let prefs = self.board_prefs(project);
        let wip_max = prefs.wip_max;
        let waiting = cards.iter().filter(|c| c.in_wip() && c.lane == "needs_you").count();
        let coord = self.coordinator(project).and_then(|c| self.sessions.iter().find(|s| s.id == c));
        let (coord_id, coord_busy) = (coord.map(|c| c.id), coord.is_some_and(|c| c.running || c.connecting));

        // The orchestrator's state and sanitized preview line.
        let (state, line, is_error) = match coord {
            None => (i.t("orch-off"), i.t("orch-off-hint"), false),
            Some(c) if c.connecting => (i.t("orch-starting"), String::new(), false),
            Some(c) => {
                let latest = c.t.items.iter().rev().find_map(|item| match item {
                    Item::Error { text: err } if !err.trim().is_empty() => Some((err.as_str(), true)),
                    Item::Agent { text, .. } if !text.trim().is_empty() => Some((text.as_str(), false)),
                    _ => None,
                });
                let (raw, item_err) = latest.unwrap_or(("", false));
                let (clean, text_err) = clean_status_line(raw);
                let has_err = !c.running && (c.failed || item_err || text_err);
                let label = if c.running {
                    i.t("orch-working")
                } else if has_err {
                    i.t("orch-error")
                } else {
                    i.t("orch-idle")
                };
                (label, clean, has_err)
            }
        };

        let proj_for_btn = project.to_path_buf();
        let proj_for_plan = project.to_path_buf();
        let proj_for_strip = project.to_path_buf();
        let proj_for_empty = project.to_path_buf();
        let orch_cta_label = if coord.is_some() { i.t("orch-open") } else { i.t("orch-start") };

        // ---- Per-project Engine & Model pickers (Orchestrator + Workers) ----------------
        let orch_agent = prefs.orch_agent.as_deref().and_then(AgentKind::from_code).unwrap_or(self.agent);
        let orch_model = prefs.orch_model.clone();
        let orch_models = self.models_for(orch_agent);
        let orch_model_name = orch_model
            .as_deref()
            .and_then(|id| orch_models.iter().find(|m| m.id == id))
            .map(|m| m.name.clone());
        let orch_engine_label = match &orch_model_name {
            Some(m) => format!("{} · {m}", orch_agent.name()),
            None => orch_agent.name().to_string(),
        };

        let worker_agent = prefs.worker_agent.as_deref().and_then(AgentKind::from_code);
        let worker_same_agent = crate::session::allow_orch_choice_for_worker_model(orch_agent, worker_agent);
        let worker_models = worker_agent.map(|a| self.models_for(a)).unwrap_or_default();
        let worker_model = prefs.worker_model.clone().or_else(|| (!worker_same_agent).then(|| worker_models.first().map(|m| m.id.clone())).flatten());
        let worker_model_name = worker_model
            .as_deref()
            .and_then(|id| worker_models.iter().find(|m| m.id == id))
            .map(|m| m.name.clone());
        let worker_engine_label = match (worker_agent, &worker_model_name) {
            (Some(a), Some(m)) => format!("{}: {} · {m}", i.t("orch-workers"), a.name()),
            (Some(a), None) => format!("{}: {}", i.t("orch-workers"), a.name()),
            (None, _) => format!("{}: {}", i.t("orch-workers"), i.t("orch-workers-auto")),
        };
        let first_model_by_agent: std::collections::HashMap<AgentKind, String> = AgentKind::ALL
            .into_iter()
            .filter_map(|a| self.models_for(a).into_iter().next().map(|m| (a, m.id)))
            .collect();

        let entity = cx.entity();
        let proj_o = project.to_path_buf();
        let (tr_agent, tr_model, tr_def, tr_next, tr_restart, tr_workers, tr_auto, tr_wip) = (
            i.t("orch-agent"),
            i.t("pick-model"),
            i.t("model-default"),
            i.t("orch-agent-next"),
            i.t("orch-restart"),
            i.t("orch-workers"),
            i.t("orch-workers-auto"),
            i.t("orch-wip"),
        );
        let coord_running = coord.is_some();
        let orch_picker = Button::new("board-orch-engine")
            .ghost()
            .small()
            .child(
                h_flex()
                    .gap(z(5.))
                    .items_center()
                    .child(img(format!("agents/{}.svg", orch_agent.code())).size(z(13.)).flex_none())
                    .child(div().text_size(z(12.)).text_color(p.text).child(orch_engine_label))
                    .child(crate::view::icon(ph!("caret-down"), 11., p.subtle)),
            )
            .dropdown_menu({
                let (e, proj, models, cur_m, tr_a, tr_m, tr_d, tr_n, tr_r) = (
                    entity.clone(),
                    proj_o,
                    orch_models.clone(),
                    orch_model.clone(),
                    tr_agent.clone(),
                    tr_model.clone(),
                    tr_def.clone(),
                    tr_next.clone(),
                    tr_restart.clone(),
                );
                move |mut menu, _, _| {
                    menu = menu.min_w(z(230.)).label(tr_a.clone());
                    for a in AgentKind::ALL {
                        let (e, proj) = (e.clone(), proj.clone());
                        menu = menu.item(PopupMenuItem::new(a.name()).checked(a == orch_agent).on_click(move |_, _, cx| {
                            crate::orchestra::set_project_pick(&proj, "orch_agent", Some(a.code()));
                            crate::orchestra::set_project_pick(&proj, "orch_model", None);
                            e.update(cx, super::app::Moe::board_changed);
                        }));
                    }
                    if !models.is_empty() {
                        menu = menu.separator().label(tr_m.clone());
                        let (e0, p0) = (e.clone(), proj.clone());
                        menu = menu.item(PopupMenuItem::new(tr_d.clone()).checked(cur_m.is_none()).on_click(move |_, _, cx| {
                            crate::orchestra::set_project_pick(&p0, "orch_model", None);
                            e0.update(cx, super::app::Moe::board_changed);
                        }));
                        for md in &models {
                            let (e, proj, id) = (e.clone(), proj.clone(), md.id.clone());
                            let on = cur_m.as_deref() == Some(md.id.as_str());
                            menu = menu.item(PopupMenuItem::new(md.name.clone()).checked(on).on_click(move |_, _, cx| {
                                crate::orchestra::set_project_pick(&proj, "orch_model", if on { None } else { Some(&id) });
                                e.update(cx, super::app::Moe::board_changed);
                            }));
                        }
                    }
                    if coord_running {
                        let (e, proj) = (e.clone(), proj.clone());
                        menu = menu
                            .separator()
                            .item(PopupMenuItem::new(tr_r.clone()).on_click(move |_, _, cx| {
                                e.update(cx, |m, cx| {
                                    m.stop_orchestrator(&proj, cx);
                                    m.start_orchestrator(proj.clone(), cx);
                                });
                            }))
                            .item(PopupMenuItem::new(tr_n.clone()).disabled(true));
                    }
                    menu.max_h(z(420.)).scrollable(true)
                }
            });

        let proj_w = project.to_path_buf();
        let workers_picker = Button::new("board-worker-engine")
            .ghost()
            .small()
            .child(
                h_flex()
                    .gap(z(5.))
                    .items_center()
                    .when_some(worker_agent, |d, a| d.child(img(format!("agents/{}.svg", a.code())).size(z(13.)).flex_none()))
                    .child(div().text_size(z(12.)).text_color(p.muted).child(worker_engine_label))
                    .child(crate::view::icon(ph!("caret-down"), 11., p.subtle)),
            )
            .dropdown_menu({
                let (e, proj, models, cur_m, tr_w, tr_au, tr_m, tr_d, tr_wl, first_by_agent) = (
                    entity.clone(),
                    proj_w,
                    worker_models.clone(),
                    worker_model.clone(),
                    tr_workers.clone(),
                    tr_auto.clone(),
                    tr_model.clone(),
                    tr_def.clone(),
                    tr_wip.clone(),
                    first_model_by_agent,
                );
                move |mut menu, _, _| {
                    menu = menu.min_w(z(230.)).label(tr_w.clone());
                    let (e0, p0) = (e.clone(), proj.clone());
                    menu = menu.item(PopupMenuItem::new(tr_au.clone()).checked(worker_agent.is_none()).on_click(move |_, _, cx| {
                        crate::orchestra::set_project_pick(&p0, "worker_agent", None);
                        crate::orchestra::set_project_pick(&p0, "worker_model", None);
                        e0.update(cx, super::app::Moe::board_changed);
                    }));
                    for a in AgentKind::ALL {
                        let (e, proj) = (e.clone(), proj.clone());
                        let def_m = (a != orch_agent).then(|| first_by_agent.get(&a).cloned()).flatten();
                        menu = menu.item(PopupMenuItem::new(a.name()).checked(worker_agent == Some(a)).on_click(move |_, _, cx| {
                            crate::orchestra::set_project_pick(&proj, "worker_agent", Some(a.code()));
                            crate::orchestra::set_project_pick(&proj, "worker_model", def_m.as_deref());
                            e.update(cx, super::app::Moe::board_changed);
                        }));
                    }
                    if !models.is_empty() {
                        menu = menu.separator().label(tr_m.clone());
                        if worker_same_agent {
                            let (e0, p0) = (e.clone(), proj.clone());
                            menu = menu.item(PopupMenuItem::new(tr_d.clone()).checked(cur_m.is_none()).on_click(move |_, _, cx| {
                                crate::orchestra::set_project_pick(&p0, "worker_model", None);
                                e0.update(cx, super::app::Moe::board_changed);
                            }));
                        }
                        for md in &models {
                            let (e, proj, id) = (e.clone(), proj.clone(), md.id.clone());
                            let on = cur_m.as_deref() == Some(md.id.as_str());
                            menu = menu.item(PopupMenuItem::new(md.name.clone()).checked(on).on_click(move |_, _, cx| {
                                let next = if on && worker_same_agent { None } else { Some(id.as_str()) };
                                crate::orchestra::set_project_pick(&proj, "worker_model", next);
                                e.update(cx, super::app::Moe::board_changed);
                            }));
                        }
                    }
                    menu = menu.separator().label(tr_wl.clone());
                    for n in 1..=6_i64 {
                        let (e, proj) = (e.clone(), proj.clone());
                        menu = menu.item(PopupMenuItem::new(n.to_string()).checked(n == wip_max).on_click(move |_, _, cx| {
                            crate::orchestra::set_wip_limit(&proj, n);
                            e.update(cx, super::app::Moe::board_changed);
                        }));
                    }
                    menu
                }
            });

        // ---- Header ---------------------------------------------------------------------
        let wip_label = i.ta("board-wip", &[("n", wip.into()), ("max", wip_max.into()), ("waiting", waiting.into())]);
        let header = h_flex()
            .w_full()
            .items_center()
            .gap(z(8.))
            .flex_wrap()
            .child(board_project_badge(project, icon_file, &p))
            .child(
                div()
                    .text_size(z(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .truncate()
                    .child(name),
            )
            .child(
                h_flex()
                    .flex_none()
                    .h(z(24.))
                    .px(z(9.))
                    .gap(z(6.))
                    .items_center()
                    .rounded_full()
                    .bg(p.chrome)
                    .border_1()
                    .border_color(if waiting > 0 { p.amber.opacity(0.4) } else { p.line })
                    .child(
                        div()
                            .size(z(6.))
                            .rounded_full()
                            .bg(if waiting > 0 { p.amber } else if wip > 0 { p.acc } else { p.subtle }),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(z(11.5))
                            .text_color(if waiting > 0 { p.amber } else { p.muted })
                            .child(wip_label),
                    ),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .flex_none()
                    .gap(z(4.))
                    .items_center()
                    .px(z(4.))
                    .py(z(2.))
                    .rounded(z(8.))
                    .bg(p.chrome)
                    .border_1()
                    .border_color(p.line)
                    .child(orch_picker)
                    .child(div().w(px(1.)).h(z(16.)).bg(p.line))
                    .child(workers_picker),
            )
            .child(
                h_flex()
                    .id("board-plan-btn")
                    .flex_none()
                    .h(z(30.))
                    .px(z(10.))
                    .gap(z(6.))
                    .items_center()
                    .rounded(z(8.))
                    .cursor_pointer()
                    .bg(p.chrome)
                    .border_1()
                    .border_color(p.line)
                    .text_size(z(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text)
                    .hover(move |st| st.bg(p.hover).border_color(p.acc.opacity(0.5)))
                    .child(crate::view::icon(ph!("list-checks"), crate::view::IC_SM, p.acc))
                    .child(i.t("plan-btn"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_spec_planner(proj_for_plan.clone(), None, window, cx);
                    })),
            )
            .child(
                h_flex()
                    .id("board-orch-btn")
                    .flex_none()
                    .h(z(30.))
                    .px(z(12.))
                    .gap(z(6.))
                    .items_center()
                    .rounded(z(8.))
                    .cursor_pointer()
                    .bg(if coord.is_some() { p.chrome } else { p.acc })
                    .border_1()
                    .border_color(if coord.is_some() { p.border } else { p.acc })
                    .text_size(z(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if coord.is_some() {
                        p.text
                    } else if p.dark {
                        gpui::rgb(0x1C1A18).into()
                    } else {
                        gpui::rgb(0xFFFCF6).into()
                    })
                    .hover(move |st| {
                        if coord.is_some() {
                            st.bg(p.hover).border_color(p.acc.opacity(0.5))
                        } else {
                            st.bg(p.acc.opacity(0.88))
                        }
                    })
                    .child(crate::view::icon(
                        ph!("tree-structure"),
                        crate::view::IC_SM,
                        if coord.is_some() {
                            p.acc
                        } else if p.dark {
                            gpui::rgb(0x1C1A18).into()
                        } else {
                            gpui::rgb(0xFFFCF6).into()
                        },
                    ))
                    .child(orch_cta_label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| match coord_id {
                        Some(id) => this.select(id, cx),
                        None => {
                            this.start_orchestrator(proj_for_btn.clone(), cx);
                        }
                    })),
            );

        // ---- Orchestrator status strip --------------------------------------------------
        let status_bg = if is_error {
            p.red.opacity(if p.dark { 0.10 } else { 0.07 })
        } else if coord_busy {
            p.acc.opacity(if p.dark { 0.10 } else { 0.08 })
        } else {
            p.chrome
        };
        let status_border = if is_error {
            p.red.opacity(0.32)
        } else if coord_busy {
            p.acc.opacity(0.35)
        } else {
            p.line
        };
        let status_icon: AnyElement = if coord_busy {
            crate::view::glyph("orch-glyph", p.acc).into_any_element()
        } else if is_error {
            crate::view::icon(ph!("warning-circle"), crate::view::IC_MD, p.red).into_any_element()
        } else {
            crate::view::icon(ph!("tree-structure"), crate::view::IC_MD, if coord.is_some() { p.muted } else { p.subtle }).into_any_element()
        };
        let state_color = if is_error {
            p.red
        } else if coord_busy {
            p.text
        } else {
            p.muted
        };
        let has_line = !line.is_empty();
        let status = h_flex()
            .id("orch-status")
            .w_full()
            .min_w_0()
            .gap(z(10.))
            .px(z(12.))
            .py(z(9.))
            .items_center()
            .rounded(z(10.))
            .bg(status_bg)
            .border_1()
            .border_color(status_border)
            .cursor_pointer()
            .hover(move |st| st.bg(if is_error { p.red.opacity(if p.dark { 0.14 } else { 0.10 }) } else { p.hover }))
            .on_click(cx.listener(move |this, _, _, cx| match coord_id {
                Some(id) => this.select(id, cx),
                None => {
                    this.start_orchestrator(proj_for_strip.clone(), cx);
                }
            }))
            .child(status_icon)
            .child(div().flex_none().text_size(z(13.)).font_weight(FontWeight::SEMIBOLD).text_color(state_color).child(state))
            .when(has_line, |d| {
                d.child(div().flex_none().text_size(z(12.)).text_color(p.subtle.opacity(0.6)).child("·"))
                    .child(div().flex_1().min_w_0().truncate().text_size(z(12.5)).text_color(if is_error { p.text.opacity(0.88) } else { p.subtle }).child(line))
            })
            .when(!has_line, |d| d.child(div().flex_1()))
            .child(
                h_flex()
                    .flex_none()
                    .gap(z(4.))
                    .items_center()
                    .text_size(z(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if is_error { p.red } else { p.acc })
                    .child(orch_cta_label)
                    .child(crate::view::icon(ph!("caret-right"), 11., if is_error { p.red } else { p.acc })),
            );

        // ---- Compact empty-board callout (no giant floating void) -----------------------
        let empty_banner = cards.is_empty().then(|| {
            h_flex()
                .w_full()
                .px(z(14.))
                .py(z(11.))
                .gap(z(12.))
                .items_center()
                .rounded(z(10.))
                .bg(p.card)
                .border_1()
                .border_color(p.line)
                .child(
                    div()
                        .size(z(30.))
                        .flex_none()
                        .rounded(z(8.))
                        .bg(p.acc.opacity(0.12))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::view::icon(ph!("columns"), crate::view::IC_MD, p.acc)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(z(2.))
                        .child(div().text_size(z(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(i.t("board-empty")))
                        .child(div().text_size(z(12.)).line_height(z(17.)).text_color(p.subtle).child(i.t("board-empty-hint"))),
                )
                .child(
                    h_flex()
                        .id("board-empty-cta")
                        .flex_none()
                        .h(z(28.))
                        .px(z(10.))
                        .gap(z(5.))
                        .items_center()
                        .rounded(z(7.))
                        .bg(p.fill)
                        .border_1()
                        .border_color(p.border)
                        .cursor_pointer()
                        .hover(move |st| st.bg(p.hover).border_color(p.acc.opacity(0.5)))
                        .text_size(z(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(if coord.is_some() { i.t("orch-open") } else { i.t("orch-start") })
                        .on_click(cx.listener(move |this, _, _, cx| match coord_id {
                            Some(id) => this.select(id, cx),
                            None => {
                                this.start_orchestrator(proj_for_empty.clone(), cx);
                            }
                        })),
                )
        });

        // ---- Full-height Kanban lanes (min_w 224px so titles never truncate) ------------
        let lanes_scroll = self.board_lanes_scroll.clone();
        let mut lanes = h_flex().id("lanes").items_stretch().gap(z(10.)).w_full().flex_1().min_h_0().overflow_x_scroll().track_scroll(&lanes_scroll);
        for lane in LANES {
            let in_lane: Vec<&Card> = cards.iter().filter(|c| c.lane == lane).collect();
            let count = in_lane.len();
            let accent = lane_accent(lane, &p);
            let highlight_count = count > 0 && matches!(lane, "needs_you" | "ready" | "building" | "validating");

            let lane_h_scroll = lanes_scroll.clone();
            let mut list = v_flex()
                .id(SharedString::from(format!("lane-list-{lane}")))
                .flex_1()
                .min_h_0()
                .p(z(8.))
                .gap(z(8.))
                .overflow_y_scroll()
                .on_scroll(move |ev, window, cx| {
                    let d = ev.delta.pixel_delta(window.line_height());
                    if ev.modifiers.shift || d.x.abs() > d.y.abs() {
                        let dx = if d.x.abs() > d.y.abs() { d.x } else { d.y };
                        let max_x = lane_h_scroll.max_offset().x;
                        if max_x > gpui::px(0.) {
                            let mut off = lane_h_scroll.offset();
                            off.x = (off.x + dx).clamp(-max_x, gpui::px(0.));
                            lane_h_scroll.set_offset(off);
                        }
                    }
                    // Never let plain vertical scroll bubble up to `lanes` (GPUI's
                    // overflow_x_scroll converts vertical wheel deltas into horizontal scroll).
                    cx.stop_propagation();
                });
            if in_lane.is_empty() {
                list = list.child(
                    v_flex()
                        .w_full()
                        .px(z(12.))
                        .py(z(18.))
                        .rounded(z(9.))
                        .border_1()
                        .border_color(p.line.opacity(0.65))
                        .bg(p.content.opacity(if p.dark { 0.35 } else { 0.45 }))
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_center()
                                .text_size(z(11.5))
                                .line_height(z(16.5))
                                .text_color(p.subtle.opacity(0.85))
                                .child(i.t(&format!("lane-empty-{lane}"))),
                        ),
                );
            } else {
                for c in &in_lane {
                    list = list.child(self.card_view(c, accent, &p, cx));
                }
            }

            let lane_indicator: AnyElement = if lane == "done" {
                crate::view::icon(ph!("check-circle"), 13., accent).into_any_element()
            } else {
                div().flex_none().size(z(7.)).rounded_full().bg(accent).into_any_element()
            };

            let lane_header = h_flex()
                .flex_none()
                .h(z(36.))
                .px(z(11.))
                .gap(z(7.))
                .items_center()
                .border_b_1()
                .border_color(p.line.opacity(0.75))
                .when(lane == "needs_you" && count > 0, |d| d.bg(p.amber.opacity(if p.dark { 0.08 } else { 0.07 })))
                .child(lane_indicator)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(z(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if count > 0 { p.text } else { p.muted })
                        .child(i.t(&format!("lane-{lane}"))),
                )
                .child(
                    div()
                        .flex_none()
                        .px(z(7.))
                        .py(z(1.5))
                        .rounded_full()
                        .font_family(mono.clone())
                        .text_size(z(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .bg(if highlight_count { accent.opacity(if p.dark { 0.16 } else { 0.12 }) } else { p.fill })
                        .text_color(if highlight_count { accent } else { p.subtle })
                        .child(count.to_string()),
                );

            lanes = lanes.child(
                v_flex()
                    .id(SharedString::from(format!("lane-{lane}")))
                    .flex_1()
                    .min_w(z(224.))
                    .h_full()
                    .min_h_0()
                    .overflow_hidden()
                    .rounded(z(12.))
                    .bg(p.chrome.opacity(if p.dark { 0.62 } else { 0.72 }))
                    .border_1()
                    .border_color(if lane == "needs_you" && count > 0 { p.amber.opacity(0.32) } else { p.line })
                    .drag_over::<DragCard>(move |st, _, _, _| st.bg(p.sel).border_color(p.acc.opacity(0.6)))
                    .on_drop(cx.listener(move |this, d: &DragCard, _, cx| {
                        if let Err(e) = this.move_card(d.id, lane, None, None, cx) {
                            tracing::warn!(card = d.id, lane, error = %e, "card not moved");
                        }
                    }))
                    .child(lane_header)
                    .child(list),
            );
        }

        v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .pt(z(16.))
            .px(z(20.))
            .pb(z(16.))
            .gap(z(12.))
            .child(header)
            .child(status)
            .when_some(empty_banner, gpui::ParentElement::child)
            .child(lanes)
            .into_any_element()
    }

    fn card_view(&self, c: &Card, lane_color: Hsla, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *p;
        let i = &self.i18n;
        let mono = cx.theme().mono_font_family.clone();
        let worker = c.session_key.as_ref().and_then(|k| self.sessions.iter().find(|s| &s.key == k));
        let wid = worker.map(|w| w.id);
        let (id, title) = (c.id, c.title.clone());

        // Top metadata row: #id, urgent pill, attempt badge, external tracker icon.
        let mut top_meta = h_flex()
            .w_full()
            .items_center()
            .gap(z(6.))
            .child(div().font_family(mono.clone()).text_size(z(11.)).text_color(p.subtle).child(format!("#{id}")));
        if c.urgent {
            top_meta = top_meta.child(
                div()
                    .px(z(6.))
                    .py(z(1.))
                    .rounded_full()
                    .bg(p.red.opacity(if p.dark { 0.16 } else { 0.12 }))
                    .text_size(z(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.red)
                    .child(i.t("card-urgent")),
            );
        }
        let blockers = crate::store::with("open blockers", |db| db.open_blockers(id)).unwrap_or_default();
        if !blockers.is_empty() && c.lane != "done" {
            let refs = blockers.iter().map(|(bid, _)| format!("#{bid}")).collect::<Vec<_>>().join(", ");
            top_meta = top_meta.child(
                div()
                    .px(z(6.))
                    .py(z(1.))
                    .rounded_full()
                    .bg(p.amber.opacity(if p.dark { 0.16 } else { 0.12 }))
                    .text_size(z(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.amber)
                    .child(i.ta("card-waits-for", &[("deps", refs.into())])),
            );
        }
        top_meta = top_meta.child(div().flex_1());
        if c.attempts > 1 {
            top_meta = top_meta.child(
                div()
                    .px(z(6.))
                    .py(z(1.))
                    .rounded_full()
                    .bg(p.fill)
                    .text_size(z(10.5))
                    .text_color(p.subtle)
                    .child(i.ta("card-attempt", &[("n", c.attempts.into())])),
            );
        }
        if c.external_id.is_some() {
            top_meta = top_meta.child(crate::view::icon(ph!("bookmark-simple"), 12., p.subtle));
        }

        // Optional branch pill when the card has a worktree branch.
        let branch_pill = c.branch.as_deref().filter(|b| !b.is_empty()).map(|branch| {
            h_flex()
                .max_w_full()
                .px(z(7.))
                .py(z(2.))
                .gap(z(4.))
                .items_center()
                .rounded(z(5.))
                .bg(p.fill)
                .child(crate::view::icon(ph!("git-branch"), 11., p.subtle))
                .child(div().min_w_0().truncate().font_family(mono.clone()).text_size(z(11.)).text_color(p.muted).child(branch.to_string()))
        });

        // Live worker footer: agent icon, state, plan progress bar, and sanitized last line.
        let worker_footer = worker.map(|w| {
            let state = if w.connecting {
                i.t("worker-starting")
            } else if w.running {
                let mins = w.turn_started.map_or(0, |t| t.elapsed().as_secs() / 60);
                if mins > 0 { i.ta("worker-working-for", &[("m", mins.into())]) } else { i.t("worker-working") }
            } else {
                i.t("worker-idle")
            };
            let plan = w.t.plan().map(|pl| (pl.iter().filter(|s| matches!(s.status, moe_core::StepStatus::Done)).count(), pl.len()));
            let raw_last = w.t.last_agent_text().unwrap_or_default();
            let (last, last_err) = clean_status_line(raw_last);
            let active = w.running || w.connecting;

            v_flex()
                .w_full()
                .pt(z(7.))
                .mt(z(2.))
                .gap(z(5.))
                .border_t_1()
                .border_color(p.line)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(z(6.))
                        .text_size(z(11.5))
                        .text_color(if active { p.text } else { p.subtle })
                        .child(img(format!("agents/{}.svg", w.agent.code())).size(z(13.)).flex_none())
                        .when(active, |d| d.child(div().flex_none().size(z(6.)).rounded_full().bg(p.acc)))
                        .child(div().flex_1().min_w_0().truncate().child(state))
                        .when_some(plan.filter(|(_, n)| *n > 0), |d, (done, n)| {
                            let ratio = (done as f32 / n as f32).clamp(0., 1.);
                            d.child(
                                h_flex()
                                    .flex_none()
                                    .gap(z(5.))
                                    .items_center()
                                    .child(
                                        div()
                                            .w(z(34.))
                                            .h(z(4.))
                                            .rounded_full()
                                            .bg(p.fill)
                                            .overflow_hidden()
                                            .child(div().h_full().w(px(f32::from(z(34.)) * ratio)).rounded_full().bg(if done == n { p.green } else { p.acc })),
                                    )
                                    .child(div().font_family(mono.clone()).text_size(z(10.5)).text_color(p.subtle).child(format!("{done}/{n}"))),
                            )
                        }),
                )
                .when(!last.is_empty(), |d| {
                    d.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(z(11.5))
                            .text_color(if last_err { p.red } else { p.subtle })
                            .child(last),
                    )
                })
        });

        let lanes_tr: Vec<(&'static str, String)> = LANES.iter().map(|l| (*l, i.t(&format!("lane-{l}")))).collect();
        let move_to = i.t("card-move");
        let entity = cx.entity();
        v_flex()
            .id(eid("card", id))
            .w_full()
            .min_w_0()
            .gap(z(6.))
            .p(z(11.))
            .rounded(z(10.))
            .bg(p.card)
            .border_1()
            .border_color(if c.urgent { p.red.opacity(0.45) } else { p.border })
            .cursor_pointer()
            .hover(move |st| st.border_color(p.acc.opacity(0.65)).bg(p.card))
            .child(top_meta)
            .child(
                div()
                    .text_size(z(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(z(18.5))
                    .text_color(p.text)
                    .line_clamp(3)
                    .child(title.clone()),
            )
            .when_some(c.note.clone().filter(|n| !n.is_empty()), |d, n| {
                d.child(
                    div()
                        .pl(z(8.))
                        .border_l_2()
                        .border_color(lane_color.opacity(0.55))
                        .text_size(z(12.))
                        .line_height(z(16.5))
                        .text_color(p.muted)
                        .line_clamp(2)
                        .child(n),
                )
            })
            .when_some(branch_pill, gpui::ParentElement::child)
            .when_some(worker_footer, gpui::ParentElement::child)
            .on_drag(DragCard { id, title }, |d, _, _, cx| cx.new(|_| d.clone()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(w) = wid {
                    this.board = None;
                    this.select(w, cx);
                }
            }))
            .context_menu(move |menu, _, _| {
                let mut menu = menu.label(move_to.clone());
                for (lane, label) in &lanes_tr {
                    let (e, lane) = (entity.clone(), *lane);
                    menu = menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, cx| {
                        e.update(cx, |m, cx| {
                            let _ = m.move_card(id, lane, None, None, cx);
                        });
                    }));
                }
                menu
            })
    }

    fn notify_plan(&mut self, id: &str, title: String, body: Option<String>, color: moe_plugins::wit_ui::Color, cx: &mut Context<Self>) {
        self.notify(
            id,
            moe_plugins::wit_ui::Notification {
                title,
                body,
                color,
                progress: moe_plugins::wit_ui::Progress::None,
                sticky: false,
                buttons: vec![],
            },
        );
        cx.notify();
    }

    /// Opens the Spec-to-Board DAG planner dialog for `project`.
    pub fn open_spec_planner(&mut self, project: PathBuf, initial_spec: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = self.i18n.t("plan-spec-placeholder");
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(5, 12).placeholder(placeholder));
        if let Some(spec) = initial_spec {
            input.update(cx, |st, cx| st.set_value(spec, window, cx));
        }
        let (title, hint, gen_lbl, cancel_lbl) = (
            self.i18n.t("plan-title"),
            self.i18n.t("plan-hint"),
            self.i18n.t("plan-generate"),
            self.i18n.t("proj-cancel"),
        );
        let entity = cx.entity();
        crate::view::open_dialog(window, cx, title, 640., move |_, cx| {
            let p = Pal::of(cx);
            let inp = input.clone();
            let e = entity.clone();
            let proj = project.clone();
            v_flex()
                .gap(z(12.))
                .child(div().text_size(z(13.)).text_color(p.muted).child(hint.clone()))
                .child(
                    div()
                        .w_full()
                        .p(z(8.))
                        .rounded(z(8.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.card)
                        .text_size(z(13.5))
                        .child(Textarea::new(&inp).appearance(false)),
                )
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap(z(8.))
                        .child(
                            Button::new("spec-plan-cancel")
                                .outline()
                                .small()
                                .label(cancel_lbl.clone())
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("spec-plan-gen")
                                .primary()
                                .small()
                                .icon(gpui_component::Icon::empty().path(ph!("list-checks")))
                                .label(gen_lbl.clone())
                                .on_click(move |_, window, cx| {
                                    let spec = inp.read(cx).value().trim().to_string();
                                    if spec.is_empty() {
                                        return;
                                    }
                                    window.close_dialog(cx);
                                    let proj2 = proj.clone();
                                    e.update(cx, |this, cx| this.generate_spec_plan(proj2, spec, window, cx));
                                }),
                        ),
                )
                .into_any_element()
        });
    }

    fn generate_spec_plan(&mut self, project: PathBuf, spec: String, window: &mut Window, cx: &mut Context<Self>) {
        let prefs = self.board_prefs(&project);
        let agent = prefs.orch_agent.as_deref().and_then(AgentKind::from_code).unwrap_or(self.agent);
        let model = prefs.orch_model.or_else(|| self.new_model.clone());
        let wh = window.window_handle();
        let (gen_msg, failed_title) = (self.i18n.t("plan-generating"), self.i18n.t("plan-failed"));
        self.notify_plan("plan-gen", gen_msg, None, moe_plugins::wit_ui::Color::Accent, cx);

        cx.spawn(async move |this, cx| {
            let proj_bg = project.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    let memory = std::fs::read_to_string(proj_bg.join(".moe").join("memory.md"))
                        .ok()
                        .map(|s| s.trim().chars().take(4_000).collect::<String>())
                        .filter(|s| !s.is_empty());
                    let prompt = crate::orchestra::build_planner_prompt(&spec, &proj_bg, memory.as_deref());
                    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let raw = crate::orchestra::run_planner_oneshot(agent, model, &proj_bg, prompt, cancel)?;
                    crate::orchestra::parse_plan(&raw)
                })
                .await;
            match res {
                Ok(cards) => {
                    let _ = wh.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.open_plan_preview_dialog(project, cards, window, cx));
                    });
                }
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.notify_plan("plan-gen", failed_title, Some(err), moe_plugins::wit_ui::Color::Red, cx);
                    });
                }
            }
        })
        .detach();
    }

    fn open_plan_preview_dialog(&mut self, project: PathBuf, cards: Vec<crate::orchestra::PlannedCard>, window: &mut Window, cx: &mut Context<Self>) {
        let (title, apply_lbl, cancel_lbl, deps_lbl, root_lbl) = (
            self.i18n.t("plan-preview-title"),
            self.i18n.t("plan-apply"),
            self.i18n.t("proj-cancel"),
            self.i18n.t("plan-deps-prefix"),
            self.i18n.t("plan-root"),
        );
        let entity = cx.entity();
        crate::view::open_dialog(window, cx, title, 720., move |_, cx| {
            let p = Pal::of(cx);
            let mono = cx.theme().mono_font_family.clone();
            let e = entity.clone();
            let proj = project.clone();
            let cards_apply = cards.clone();
            v_flex()
                .gap(z(12.))
                .child(
                    div()
                        .id("plan-preview-list")
                        .max_h(z(420.))
                        .overflow_y_scroll()
                        .child(
                            v_flex().gap(z(8.)).children(cards.iter().enumerate().map(|(idx, card)| {
                                let dep_text = if card.depends_on.is_empty() {
                                    root_lbl.clone()
                                } else {
                                    let ids = card.depends_on.iter().map(|d| format!("#{}", d + 1)).collect::<Vec<_>>().join(", ");
                                    format!("{deps_lbl} {ids}")
                                };
                                v_flex()
                                    .w_full()
                                    .p(z(10.))
                                    .gap(z(4.))
                                    .rounded(z(8.))
                                    .bg(p.chrome)
                                    .border_1()
                                    .border_color(p.line)
                                    .child(
                                        h_flex()
                                            .gap(z(8.))
                                            .items_center()
                                            .child(div().font_family(mono.clone()).text_size(z(11.5)).text_color(p.acc).child(format!("#{}", idx + 1)))
                                            .child(div().flex_1().text_size(z(13.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(card.title.clone()))
                                            .child(div().font_family(mono.clone()).text_size(z(11.)).text_color(if card.depends_on.is_empty() { p.green } else { p.amber }).child(dep_text)),
                                    )
                                    .when(!card.spec.is_empty(), |d| {
                                        d.child(div().text_size(z(12.)).text_color(p.muted).child(card.spec.clone()))
                                    })
                            })),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap(z(8.))
                        .child(
                            Button::new("plan-prev-cancel")
                                .outline()
                                .small()
                                .label(cancel_lbl.clone())
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("plan-prev-apply")
                                .primary()
                                .small()
                                .label(apply_lbl.clone())
                                .on_click(move |_, window, cx| {
                                    let proj2 = proj.clone();
                                    let list = cards_apply.clone();
                                    window.close_dialog(cx);
                                    e.update(cx, |this, cx| {
                                        let key = crate::orchestra::project_key(&proj2);
                                        match crate::store::with("commit plan", |db| Ok(crate::orchestra::commit_plan(db, &key, &list))) {
                                            Some(Ok(ids)) => {
                                                let started = this.dispatch_unblocked_cards(&proj2, cx);
                                                let msg = this.i18n.ta("plan-created", &[("n", ids.len().into()), ("started", started.into())]);
                                                this.board_changed(cx);
                                                this.open_board(proj2.clone(), cx);
                                                this.notify_plan("plan-ok", msg, None, moe_plugins::wit_ui::Color::Green, cx);
                                            }
                                            Some(Err(err)) => {
                                                let t = this.i18n.t("plan-failed");
                                                this.notify_plan("plan-err", t, Some(err.to_string()), moe_plugins::wit_ui::Color::Red, cx);
                                            }
                                            None => {}
                                        }
                                    });
                                }),
                        ),
                )
                .into_any_element()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_status_line_strips_markdown_and_detects_errors() {
        assert_eq!(
            clean_status_line("**Error:** You've hit your 5-hour limit"),
            ("You've hit your 5-hour limit".into(), true)
        );
        assert_eq!(
            clean_status_line("line 1\n\n### Working on `auth.rs` now"),
            ("Working on auth.rs now".into(), false)
        );
        assert_eq!(clean_status_line("   \n  "), (String::new(), false));
    }
}

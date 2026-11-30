use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnyElement, Context, FontWeight, IntoElement, Window, div,
    ease_out_quint, img, pulsating_between};
use moe_acp::AgentKind;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{h_flex, v_flex};

use crate::app::Moe;
use crate::ph;
use crate::session::{Session, ago};
use crate::theme::{Pal, z};
use super::*;

/// A project's icon: a logo found in the repo, else its initial on a tinted square.
/// The project's discovered icon (Orca-style, resolved in the background), else a
/// colored initial.
fn project_icon(dir: &std::path::Path, found: Option<&PathBuf>, p: &Pal) -> AnyElement {
    if let Some(f) = found {
        return img(f.clone()).size(z(18.)).rounded(z(5.)).flex_none().into_any_element();
    }
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let hues = [0.02, 0.08, 0.13, 0.33, 0.52, 0.6, 0.75, 0.9];
    let hue = hues[(hash(&name) % hues.len() as u64) as usize];
    let bg = gpui::hsla(hue, 0.55, if p.dark { 0.45 } else { 0.55 }, 1.);
    div()
        .size(z(18.))
        .flex_none()
        .rounded(z(5.))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(z(11.))
        .font_weight(FontWeight::BOLD)
        .text_color(gpui::white())
        .child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default())
        .into_any_element()
}

impl Moe {
    // ---- sidebar: projects → branches → sessions --------------------------

    pub(super) fn session_row(&self, s: &Session, indent: f32, visible: &Arc<Vec<u64>>, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        self.session_row_inner(s, indent, None, true, visible, p, cx)
    }

    fn session_row_inner(&self, s: &Session, indent: f32, title_override: Option<String>, show_badge: bool, visible: &Arc<Vec<u64>>, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.current == Some(s.id);
        let multi_on = self.selected_sessions.contains(&s.id);
        let id = s.id;
        let title = title_override.unwrap_or_else(|| if s.display_title().is_empty() { self.i18n.t("untitled") } else { s.display_title().to_string() });
        let running = s.running || s.connecting || s.t.awake.is_some();
        let status = if running { p.acc } else if s.failed { p.red } else if s.t.usage.turns > 0 { p.green } else { p.subtle };
        let indicator = div().size(z(5.)).flex_none().rounded_full().bg(status);
        let indicator = if running {
            indicator.with_animation(eid("pulse", id), Animation::new(Duration::from_millis(1100)).repeat().with_easing(pulsating_between(0.4, 1.)), gpui::Styled::opacity).into_any_element()
        } else {
            indicator.into_any_element()
        };
        let badge = show_badge.then(|| self.card_badge(s, &p)).flatten();
        let vis = visible.clone();
        let bulk_ids: Option<Vec<u64>> = (multi_on && self.selected_sessions.len() > 1).then(|| self.selected_sessions.iter().copied().collect());
        h_flex()
            .id(eid("srow", id))
            .relative()
            .w_full()
            .h(z(ROW_H))
            .pl(z(indent))
            .pr(z(8.))
            .gap(z(8.))
            .rounded(z(7.))
            .cursor_pointer()
            .text_size(z(13.5))
            .when(multi_on, |d| d.bg(p.sel).border_1().border_color(p.acc.opacity(0.45)).text_color(p.text).font_weight(FontWeight::MEDIUM))
            .when(!multi_on && on, |d| d.bg(p.sel).text_color(p.text).font_weight(FontWeight::MEDIUM)
                .child(div().absolute().left(z(1.)).top(z(6.)).bottom(z(6.)).w(z(2.)).rounded_full().bg(p.acc)))
            .when(!multi_on && !on, |d| d.text_color(p.muted).hover(move |st| st.bg(p.hover).text_color(p.text)))
            .child(if multi_on {
                icon_slot(div().size(z(15.)).rounded(z(4.)).bg(p.acc).flex().items_center().justify_center().child(icon(ph!("check"), 10.5, gpui::white()))).into_any_element()
            } else {
                icon_slot(img(format!("agents/{}.svg", s.agent.code())).size(z(15.))).into_any_element()
            })
            .child(div().flex_1().min_w_0().truncate().child(title.clone()))
            .when_some(badge, gpui::ParentElement::child)
            .when(s.has_activity(), |d| d.child(div().flex_none().text_right().text_size(z(11.)).text_color(p.subtle).child(ago(s.last_activity))))
            .child(indicator)
            .when_some(leading_card_id(s).and_then(|cid| self.card_popover_for(cid)), |d, pop| {
                d.tooltip(move |_, cx| cx.new(|_| pop.clone()).into())
            })
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                this.click_session(id, ev.modifiers(), &vis, cx);
            }))
            // Drag a row onto another to reorder; the order is remembered.
            .on_drag(DragSession { id, title: title.clone() }, |d, _, _, cx| cx.new(|_| d.clone()))
            .drag_over::<DragSession>(move |st, _, _, _| st.border_t_2().border_color(p.acc))
            .on_drop(cx.listener(move |this, d: &DragSession, _, cx| this.move_session(d.id, id, cx)))
            .context_menu({
                let entity = cx.entity();
                let tr = [self.i18n.t("m-rename"), self.i18n.t("m-fork"), self.i18n.t("m-share"), self.i18n.t(if s.archived { "m-unarchive" } else { "m-archive" }), self.i18n.t("m-delete"), self.i18n.t("m-migrate")];
                let default_lbl = self.i18n.t("set-account-default");
                let mut migrate_opts: Vec<(AgentKind, Option<String>, String, Vec<crate::session::ModelOpt>)> = vec![];
                for a in AgentKind::ALL {
                    let models = self.models_for(a);
                    let extras: Vec<&crate::accounts::AgentProfile> = self.agent_profiles.iter().filter(|p| p.agent_kind() == Some(a)).collect();
                    let def_header = if extras.is_empty() { a.name().to_string() } else { format!("{} ({default_lbl})", a.name()) };
                    migrate_opts.push((a, None, def_header, models.clone()));
                    for prof in extras {
                        migrate_opts.push((a, Some(prof.id.clone()), format!("{} · {}", a.name(), prof.label), models.clone()));
                    }
                }
                let (cur_agent, cur_profile, cur_model) = (s.agent, s.profile_id.clone(), s.model.clone());
                move |menu, window, cx| {
                    if let Some(ids) = &bulk_ids {
                        let n = ids.len();
                        let (e1, ids1) = (entity.clone(), ids.clone());
                        let (e2, ids2) = (entity.clone(), ids.clone());
                        return menu
                            .item(PopupMenuItem::new(format!("{} ({n})", tr[3])).on_click(move |_, _, cx| {
                                let ids = ids1.clone();
                                e1.update(cx, |m, cx| m.archive_sessions(ids, cx));
                            }))
                            .item(PopupMenuItem::new(format!("{} ({n})", tr[4])).on_click(move |_, _, cx| {
                                let ids = ids2.clone();
                                e2.update(cx, |m, cx| m.delete_sessions(ids, cx));
                            }));
                    }
                    let act = |f: fn(&mut Moe, &mut Window, &mut Context<Moe>)| {
                        let e = entity.clone();
                        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                            e.update(cx, |m, cx| {
                                m.select(id, cx);
                                f(m, window, cx);
                            });
                        }
                    };
                    let (em, mopts, cp, cm) = (entity.clone(), migrate_opts.clone(), cur_profile.clone(), cur_model.clone());
                    let msub = PopupMenu::build(window, cx, move |mut m, _, _| {
                        for (idx, (a, pid, header, models)) in mopts.iter().enumerate() {
                            if idx > 0 {
                                m = m.separator();
                            }
                            m = m.label(header.clone());
                            for md in models {
                                let (e, a, pid_c, mid) = (em.clone(), *a, pid.clone(), md.id.clone());
                                let on = a == cur_agent && cp == *pid && cm.as_deref() == Some(md.id.as_str());
                                m = m.item(PopupMenuItem::new(md.name.clone()).checked(on).disabled(on).on_click(move |_, _, cx| {
                                    e.update(cx, |me, cx| me.migrate_session_to_profile(id, a, pid_c.clone(), Some(mid.clone()), cx));
                                }));
                            }
                        }
                        m.max_h(z(420.)).scrollable(true)
                    });
                    menu.item(PopupMenuItem::new(tr[0].clone()).on_click(act(crate::app::Moe::start_rename)))
                        .item(PopupMenuItem::new(tr[1].clone()).on_click(act(|m, _, cx| m.fork(cx))))
                        .item(PopupMenuItem::new(tr[2].clone()).on_click(act(|m, _, cx| m.share(cx))))
                        .item(PopupMenuItem::submenu(tr[5].clone(), msub))
                        .separator()
                        .item(PopupMenuItem::new(tr[3].clone()).on_click(act(|m, _, cx| m.archive(cx))))
                        .item(PopupMenuItem::new(tr[4].clone()).on_click(act(|m, _, cx| m.delete_current(cx))))
                }
            })
    }

    /// The card-state badge of a worker or reviewer row: the board's lane label and colour.
    fn card_badge(&self, s: &Session, p: &Pal) -> Option<AnyElement> {
        let card_id = leading_card_id(s)?;
        self.badge_for_card(card_id, &s.role, p)
    }

    fn badge_for_card(&self, card_id: i64, role: &str, p: &Pal) -> Option<AnyElement> {
        use super::card_badge::{Badge, badge_kind};
        let card = self.cards_by_id.get(&card_id)?;
        let (back, reviewing) = self.card_flags.get(&card.id).copied().unwrap_or_default();
        let kind = badge_kind(role, &card.lane, back, self.integrating == Some(card.id), reviewing)?;
        let lane = |l: &str| (self.i18n.t(&format!("lane-{l}")), crate::board_view::lane_accent(l, p));
        let (ic, (label, color)) = match kind {
            Badge::Building => (ph!("wrench"), lane("building")),
            Badge::Validating => (ph!("list-checks"), lane("validating")),
            Badge::Review => (ph!("shield"), (self.i18n.t("badge-review"), crate::board_view::lane_accent("validating", p))),
            Badge::Ready => (ph!("check-circle"), lane("ready")),
            Badge::NeedsYou => (ph!("chat-circle"), lane("needs_you")),
            Badge::Integrating => (ph!("git-merge"), (self.i18n.t("badge-integrating"), crate::board_view::lane_accent("ready", p))),
            Badge::Failed => (ph!("warning-circle"), (self.i18n.t("badge-failed"), p.red)),
        };
        // Icon-sized rows; the hover card carries the full lane label. Review keeps its word.
        Some(
            h_flex()
                .flex_none()
                .gap(z(3.))
                .child(icon(ic, 12., color))
                .when(kind == Badge::Review, |d| d.child(div().text_size(z(11.)).text_color(color).child(label)))
                .into_any_element(),
        )
    }

    fn branch_row(&self, key_n: u64, branch: &str, main: bool, last: Option<std::time::SystemTime>, dir: PathBuf, p: Pal, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id(eid("branch", key_n))
            .group("branch")
            .w_full()
            .h(z(26.))
            .pl(z(10.))
            .pr(z(8.))
            .gap(z(7.))
            .rounded(z(6.))
            .text_size(z(12.))
            .text_color(p.subtle)
            .hover(move |st| st.bg(p.hover).text_color(p.muted))
            .child(icon(ph!("git-branch"), IC_SM, p.subtle))
            .child(div().min_w_0().truncate().child(branch.to_string()))
            .when(main, |d| d.child(icon(ph!("house"), IC_SM, p.subtle)))
            .child(div().flex_1())
            .child(
                div()
                    .id(eid("branch-new", key_n))
                    .invisible()
                    .group_hover("branch", gpui::Styled::visible)
                    .cursor_pointer()
                    .child(icon(ph!("plus"), IC_SM, p.muted))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.new_in(dir.clone(), window, cx);
                    })),
            )
            .when_some(last, |d, t| d.child(div().text_size(z(12.)).text_color(p.subtle).child(ago(t))))
    }

    pub(super) fn sidebar(&self, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let i = &self.i18n;
        let (open, w) = (self.sidebar_open, SIDEBAR_W);
        let p = *p;
        // Pre-collect visible session order so Shift+Click selects the exact contiguous visual range.
        let mut vis_ids: Vec<u64> = vec![];
        for proj in &self.projects {
            if self.collapsed.contains(proj) {
                continue;
            }
            if let Some(cid) = self.coordinator(proj) {
                vis_ids.extend(self.shown_agents(cid).0);
            }
            let wts = self.worktrees.get(proj);
            let mut groups: Vec<(PathBuf, String, bool)> = vec![];
            for s in self.sessions.iter().filter(|s| s.parent.is_none() && !s.archived && s.role == "chat" && (&s.cwd == proj || wts.is_some_and(|ws| ws.iter().any(|w| w.path == s.cwd)))) {
                let b = s.branch_name.clone().unwrap_or_else(|| "—".into());
                if !groups.iter().any(|(d, gb, _)| d == &s.cwd && gb == &b) {
                    groups.push((s.cwd.clone(), b, &s.cwd == proj));
                }
            }
            groups.sort_by_key(|g| !g.2);
            for (dir, b, _) in groups {
                for s in self.sessions.iter().filter(|s| s.parent.is_none() && !s.archived && s.role == "chat" && s.cwd == dir && s.branch_name.clone().unwrap_or_else(|| "—".into()) == b) {
                    vis_ids.push(s.id);
                    for child in self.sessions.iter().filter(|c| c.parent == Some(s.id) && c.role != "side") {
                        vis_ids.push(child.id);
                    }
                }
            }
        }
        if self.show_archived {
            for s in self.sessions.iter().filter(|s| s.archived) {
                vis_ids.push(s.id);
            }
        }
        let visible = Arc::new(vis_ids);
        let mut list = v_flex().gap(z(1.));
        for (n, proj) in self.projects.iter().enumerate() {
            let name = self.project_name(proj);
            let folded = self.collapsed.contains(proj);
            let (pa, pb) = (proj.clone(), proj.clone());
            list = list.child(
                h_flex()
                    .id(eid("proj", n as u64))
                    .group("proj")
                    .w_full()
                    .h(z(ROW_H))
                    .mt(z(if n == 0 { 0. } else { 12. }))
                    .px(z(8.))
                    .gap(z(8.))
                    .rounded(z(8.))
                    .cursor_pointer()
                    .text_size(z(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(move |st| st.bg(p.hover))
                    .child(project_icon(proj, self.project_icon_file(proj).as_ref(), &p))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child({
                        let pc = proj.clone();
                        div()
                            .id(eid("proj-board", n as u64))
                            .tooltip({
                                let t = format!("{} (⌘B)", i.t("m-board"));
                                move |window, cx| gpui_component::tooltip::Tooltip::new(t.clone()).build(window, cx)
                            })
                            .invisible()
                            .group_hover("proj", gpui::Styled::visible)
                            .child(icon(ph!("columns"), IC_MD, p.muted))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_board(pc.clone(), cx);
                            }))
                    })
                    .child(
                        div()
                            .id(eid("proj-new", n as u64))
                            .tooltip({
                                let t = i.t("new-session");
                                move |window, cx| gpui_component::tooltip::Tooltip::new(t.clone()).build(window, cx)
                            })
                            .invisible()
                            .group_hover("proj", gpui::Styled::visible)
                            .child(icon(ph!("plus"), IC_MD, p.muted))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.select_project(pa.clone(), window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_project(pb.clone(), cx)))
                    .context_menu({
                        let (entity, proj) = (cx.entity(), proj.clone());
                        let tr = (i.t("proj-branch"), i.t("finder"), i.t("proj-remove"), i.t("m-board"), i.t("proj-edit-menu"));
                        move |menu, window, cx| {
                            // Branches are read when the menu opens, so the list is current.
                            let branches = crate::app::local_branches(&proj);
                            let (e1, p1) = (entity.clone(), proj.clone());
                            let sub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                for (b, current) in &branches {
                                    let (e, p, b) = (e1.clone(), p1.clone(), b.clone());
                                    m = m.item(PopupMenuItem::new(b.clone()).checked(*current).on_click(move |_, window, cx| {
                                        let (p, b) = (p.clone(), b.clone());
                                        e.update(cx, |m, cx| m.switch_branch(p, b, window, cx));
                                    }));
                                }
                                m.max_h(z(420.)).scrollable(true)
                            });
                            let (e2, p2, e3, p3, e4, p4) = (entity.clone(), proj.clone(), entity.clone(), proj.clone(), entity.clone(), proj.clone());
                            let (e5, p5) = (entity.clone(), proj.clone());
                            menu.item(PopupMenuItem::new(tr.4.clone()).on_click(move |_, window, cx| e5.update(cx, |m, cx| m.edit_project(p5.clone(), window, cx))))
                                .item(PopupMenuItem::submenu(tr.0.clone(), sub))
                                .item(PopupMenuItem::new(tr.3.clone()).on_click(move |_, _, cx| e4.update(cx, |m, cx| m.open_board(p4.clone(), cx))))
                                .item(PopupMenuItem::new(tr.1.clone()).on_click(move |_, _, _| {
                                    let _ = std::process::Command::new("open").arg(&p2).spawn();
                                    let _ = &e2;
                                }))
                                .separator()
                                .item(PopupMenuItem::new(tr.2.clone()).on_click(move |_, _, cx| e3.update(cx, |m, cx| m.remove_project(&p3, cx))))
                        }
                    }),
            );
            if folded {
                continue;
            }
            // The orchestrator is the project's main agent: its own row under the project,
            // outside any branch, with its workers beneath it.
            {
                let coord = self.coordinator(proj).and_then(|c| self.sessions.iter().find(|s| s.id == c));
                let busy = coord.is_some_and(|c| c.running || c.connecting);
                let on = coord.is_some_and(|c| self.current == Some(c.id));
                let pc = proj.clone();
                list = list.child(
                    h_flex()
                        .id(eid("orch-row", n as u64))
                        .w_full()
                        .h(z(ROW_H))
                        .px(z(8.))
                        .gap(z(8.))
                        .rounded(z(8.))
                        .cursor_pointer()
                        .text_size(z(14.))
                        .when(on, |d| d.bg(p.sel))
                        .when(!on, |d| d.hover(move |st| st.bg(p.hover)))
                        .child(icon_slot(if busy { glyph_n("orch-row-glyph", n as u64, p.acc).into_any_element() } else { icon(ph!("tree-structure"), IC_MD, if coord.is_some() { p.muted } else { p.subtle }).into_any_element() }))
                        .child(div().flex_1().min_w_0().truncate().text_color(if coord.is_some() { p.text } else { p.muted }).child(i.t("orchestrator")))
                        .when_some(coord.filter(|c| c.has_activity()).map(|c| c.last_activity), |d, t| d.child(div().text_size(z(12.)).text_color(p.subtle).child(ago(t))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.start_orchestrator(pc.clone(), cx);
                        }))
                        .context_menu({
                            let (entity, proj) = (cx.entity(), proj.clone());
                            let prefs = self.board_prefs(&proj);
                            let limit = prefs.wip_max;
                            let tr = (i.t("orch-wip"), i.t("orch-open"), i.t(if coord.is_some() { "orch-stop" } else { "orch-start" }), i.t("m-board"), i.t("orch-base"));
                            let tr2 = (i.t("orch-agent"), i.t("orch-workers"), i.t("orch-workers-auto"), i.t("orch-agent-next"));
                            let tr_mig = (i.t("m-migrate"), i.t("m-migrate-orch"), i.t("m-migrate-workers"), i.t("m-migrate-all"));
                            let mig_models: Vec<(AgentKind, Vec<crate::session::ModelOpt>)> = AgentKind::ALL.into_iter().map(|a| (a, self.models_for(a))).collect();
                            let orch_agent = prefs.orch_agent.as_deref().and_then(AgentKind::from_code).unwrap_or(self.agent);
                            let orch_model = prefs.orch_model.clone();
                            let worker_agent = prefs.worker_agent.as_deref().and_then(AgentKind::from_code);
                            let worker_same_agent = crate::session::allow_orch_choice_for_worker_model(orch_agent, worker_agent);
                            let orch_models = self.models_for(orch_agent);
                            let worker_models = worker_agent.map(|a| self.models_for(a)).unwrap_or_default();
                            let worker_model = prefs.worker_model.clone().or_else(|| (!worker_same_agent).then(|| worker_models.first().map(|m| m.id.clone())).flatten());
                            let first_by_agent: std::collections::HashMap<AgentKind, String> = AgentKind::ALL
                                .into_iter()
                                .filter_map(|a| self.models_for(a).into_iter().next().map(|m| (a, m.id)))
                                .collect();
                            let base = prefs.base.clone();
                            let running = coord.is_some();
                            move |menu, window, cx| {
                                let (e1, p1) = (entity.clone(), proj.clone());
                                let sub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                    for n in 1..=6_i64 {
                                        let (e, p) = (e1.clone(), p1.clone());
                                        m = m.item(PopupMenuItem::new(n.to_string()).checked(n == limit).on_click(move |_, _, cx| {
                                            crate::orchestra::set_wip_limit(&p, n);
                                            e.update(cx, crate::app::Moe::board_changed);
                                        }));
                                    }
                                    m
                                });
                                let (e2, p2, e3, p3, e4, p4) = (entity.clone(), proj.clone(), entity.clone(), proj.clone(), entity.clone(), proj.clone());
                                let (e6, p6, base6) = (entity.clone(), proj.clone(), base.clone());
                                let bsub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                    for (b, _) in crate::app::local_branches(&p6) {
                                        let (e, p, b2) = (e6.clone(), p6.clone(), b.clone());
                                        m = m.item(PopupMenuItem::new(b.clone()).checked(base6.as_deref() == Some(b.as_str())).on_click(move |_, _, cx| {
                                            crate::orchestra::set_base_branch(&p, &b2);
                                            e.update(cx, crate::app::Moe::board_changed);
                                        }));
                                    }
                                    m.max_h(z(420.)).scrollable(true)
                                });
                                // The project's main agent & model (applies when the orchestrator next starts).
                                let (e7, p7, tr7, omodels7, om7) = (entity.clone(), proj.clone(), tr2.3.clone(), orch_models.clone(), orch_model.clone());
                                let asub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                    for a in AgentKind::ALL {
                                        let (e, p) = (e7.clone(), p7.clone());
                                        m = m.item(PopupMenuItem::new(a.name()).checked(a == orch_agent).on_click(move |_, _, cx| {
                                            crate::orchestra::set_project_pick(&p, "orch_agent", Some(a.code()));
                                            crate::orchestra::set_project_pick(&p, "orch_model", None);
                                            e.update(cx, crate::app::Moe::board_changed);
                                        }));
                                    }
                                    if !omodels7.is_empty() {
                                        m = m.separator();
                                        for md in &omodels7 {
                                            let (e, p, id) = (e7.clone(), p7.clone(), md.id.clone());
                                            let on = om7.as_deref() == Some(md.id.as_str());
                                            m = m.item(PopupMenuItem::new(md.name.clone()).checked(on).on_click(move |_, _, cx| {
                                                crate::orchestra::set_project_pick(&p, "orch_model", if on { None } else { Some(&id) });
                                                e.update(cx, crate::app::Moe::board_changed);
                                            }));
                                        }
                                    }
                                    m.separator().item(PopupMenuItem::new(tr7.clone()).disabled(true))
                                });
                                // Workers: agent (or the orchestrator's choice) and that agent's model.
                                let (e8, p8, def8, models8, wm8, fba8) = (entity.clone(), proj.clone(), tr2.2.clone(), worker_models.clone(), worker_model.clone(), first_by_agent.clone());
                                let wsub = PopupMenu::build(window, cx, move |mut m, _, _| {
                                    let (e, p) = (e8.clone(), p8.clone());
                                    m = m.item(PopupMenuItem::new(def8.clone()).checked(worker_agent.is_none()).on_click(move |_, _, cx| {
                                        crate::orchestra::set_project_pick(&p, "worker_agent", None);
                                        crate::orchestra::set_project_pick(&p, "worker_model", None);
                                        e.update(cx, crate::app::Moe::board_changed);
                                    }));
                                    for a in AgentKind::ALL {
                                        let (e, p) = (e8.clone(), p8.clone());
                                        let def_m = (a != orch_agent).then(|| fba8.get(&a).cloned()).flatten();
                                        m = m.item(PopupMenuItem::new(a.name()).checked(worker_agent == Some(a)).on_click(move |_, _, cx| {
                                            crate::orchestra::set_project_pick(&p, "worker_agent", Some(a.code()));
                                            crate::orchestra::set_project_pick(&p, "worker_model", def_m.as_deref());
                                            e.update(cx, crate::app::Moe::board_changed);
                                        }));
                                    }
                                    if !models8.is_empty() {
                                        m = m.separator();
                                        for md in &models8 {
                                            let (e, p, id) = (e8.clone(), p8.clone(), md.id.clone());
                                            let on = wm8.as_deref() == Some(md.id.as_str());
                                            m = m.item(PopupMenuItem::new(md.name.clone()).checked(on).on_click(move |_, _, cx| {
                                                let next = if on && worker_same_agent { None } else { Some(id.as_str()) };
                                                crate::orchestra::set_project_pick(&p, "worker_model", next);
                                                e.update(cx, crate::app::Moe::board_changed);
                                            }));
                                        }
                                    }
                                    m.max_h(z(420.)).scrollable(true)
                                });
                                let build_batch_sub = |scope: moe_core::migrate::BatchScope, window: &mut Window, cx: &mut gpui::App| {
                                    let (em, mopts) = (entity.clone(), mig_models.clone());
                                    PopupMenu::build(window, cx, move |mut m, _, _| {
                                        for (idx, (a, models)) in mopts.iter().enumerate() {
                                            if idx > 0 {
                                                m = m.separator();
                                            }
                                            m = m.label(a.name());
                                            for md in models {
                                                let (e, a, mid, sc) = (em.clone(), *a, md.id.clone(), scope.clone());
                                                m = m.item(PopupMenuItem::new(md.name.clone()).on_click(move |_, _, cx| {
                                                    e.update(cx, |me, cx| me.migrate_batch(sc.clone(), a, Some(mid.clone()), cx));
                                                }));
                                            }
                                        }
                                        m.max_h(z(420.)).scrollable(true)
                                    })
                                };
                                let proj_key = proj.display().to_string();
                                let mig_orch = build_batch_sub(moe_core::migrate::BatchScope::OrchestratorOnly { project: proj_key.clone() }, window, cx);
                                let mig_workers = build_batch_sub(moe_core::migrate::BatchScope::ActiveWorkers { project: proj_key.clone() }, window, cx);
                                let mig_all = build_batch_sub(moe_core::migrate::BatchScope::ProjectSessions { project: proj_key }, window, cx);
                                let (mo_l, mw_l, ma_l) = (tr_mig.1.clone(), tr_mig.2.clone(), tr_mig.3.clone());
                                let mig_sub = PopupMenu::build(window, cx, move |m, _, _| {
                                    m.item(PopupMenuItem::submenu(mo_l.clone(), mig_orch.clone()))
                                        .item(PopupMenuItem::submenu(mw_l.clone(), mig_workers.clone()))
                                        .item(PopupMenuItem::submenu(ma_l.clone(), mig_all.clone()))
                                });
                                menu.item(PopupMenuItem::new(tr.3.clone()).on_click(move |_, _, cx| e4.update(cx, |m, cx| m.open_board(p4.clone(), cx))))
                                    .item(PopupMenuItem::new(tr.1.clone()).disabled(!running).on_click(move |_, _, cx| {
                                        e2.update(cx, |m, cx| {
                                            m.start_orchestrator(p2.clone(), cx);
                                        });
                                    }))
                                    .item(PopupMenuItem::submenu(tr_mig.0.clone(), mig_sub))
                                    .item(PopupMenuItem::submenu(tr2.0.clone(), asub))
                                    .item(PopupMenuItem::submenu(tr2.1.clone(), wsub))
                                    .item(PopupMenuItem::submenu(tr.0.clone(), sub))
                                    .item(PopupMenuItem::submenu(tr.4.clone(), bsub))
                                    .separator()
                                    .item(PopupMenuItem::new(tr.2.clone()).on_click(move |_, _, cx| {
                                        e3.update(cx, |m, cx| {
                                            if running {
                                                m.stop_orchestrator(&p3, cx);
                                            } else {
                                                m.start_orchestrator(p3.clone(), cx);
                                            }
                                        });
                                    }))
                            }
                        }),
                );
                if let Some(c) = coord {
                    let cid = c.id;
                    let (shown, hidden) = self.shown_agents(cid);
                    let pairs: Vec<(u64, Option<i64>)> = shown
                        .iter()
                        .filter_map(|id| self.sessions.iter().find(|s| s.id == *id).map(|s| (s.id, leading_card_id(s))))
                        .collect();
                    for group in group_card_agents(&pairs) {
                        match group {
                            AgentGroup::Single(sid) => {
                                if let Some(w) = self.sessions.iter().find(|s| s.id == sid) {
                                    list = list.child(self.session_row(w, 26., &visible, p, cx));
                                }
                            }
                            AgentGroup::Card { card_id, mut sessions } => {
                                sessions.sort_by_key(|sid| {
                                    let role = self.sessions.iter().find(|s| s.id == *sid).map_or("", |s| s.role.as_str());
                                    match role {
                                        "worker" => 0,
                                        "reviewer" => 1,
                                        _ => 2,
                                    }
                                });
                                let card_title = self
                                    .cards_by_id
                                    .get(&card_id)
                                    .map(|card| format!("#{card_id} {}", card.title))
                                    .or_else(|| sessions.first().and_then(|sid| self.sessions.iter().find(|s| s.id == *sid)).map(|s| s.display_title().to_string()))
                                    .unwrap_or_else(|| format!("#{card_id}"));
                                let badge = self.badge_for_card(card_id, "worker", &p).or_else(|| self.badge_for_card(card_id, "reviewer", &p));
                                let first_sid = sessions.first().copied();
                                list = list.child(
                                    h_flex()
                                        .id(eid("card-grp", card_id as u64))
                                        .w_full()
                                        .h(z(ROW_H - 2.))
                                        .pl(z(26.))
                                        .pr(z(8.))
                                        .gap(z(6.))
                                        .rounded(z(6.))
                                        .cursor_pointer()
                                        .text_size(z(13.))
                                        .text_color(p.muted)
                                        .hover(move |st| st.bg(p.hover).text_color(p.text))
                                        .child(div().flex_1().min_w_0().truncate().child(card_title))
                                        .when_some(badge, gpui::ParentElement::child)
                                        .when_some(self.card_popover_for(card_id), |d, pop| {
                                            d.tooltip(move |_, cx| cx.new(|_| pop.clone()).into())
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(sid) = first_sid {
                                                this.select(sid, cx);
                                            }
                                        })),
                                );
                                for sid in sessions {
                                    if let Some(w) = self.sessions.iter().find(|s| s.id == sid) {
                                        let role_name = match w.role.as_str() {
                                            "worker" => self.i18n.t("role-worker"),
                                            "reviewer" => self.i18n.t("role-reviewer"),
                                            other if !other.is_empty() => other.to_string(),
                                            _ => w.display_title().to_string(),
                                        };
                                        list = list.child(self.session_row_inner(w, 40., Some(role_name), false, &visible, p, cx));
                                    }
                                }
                            }
                        }
                    }
                    let open = self.panels.agents_open.contains(&cid);
                    if hidden > 0 || open {
                        let label = if open { self.i18n.t("agents-less") } else { self.i18n.ta("agents-more", &[("n", hidden.into())]) };
                        list = list.child(
                            h_flex()
                                .id(eid("agents-more", cid))
                                .w_full()
                                .h(z(ROW_H))
                                .pl(z(49.))
                                .text_size(z(13.5))
                                .text_color(p.subtle)
                                .cursor_pointer()
                                .hover(move |st| st.text_color(p.text))
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.panels.agents_open.remove(&cid) {
                                        this.panels.agents_open.insert(cid);
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                }
            }
            // Worktrees nobody opened a session in yet stay folded, like Claude's "Hiding N worktrees".
            let wts = self.worktrees.get(proj).cloned().unwrap_or_default();
            let unused: Vec<_> = wts.iter().filter(|w| !self.sessions.iter().any(|s| s.cwd == w.path)).cloned().collect();
            if !unused.is_empty() {
                let shown = self.show_worktrees.contains(proj);
                let pc = proj.clone();
                list = list.child(
                    h_flex()
                        .id(eid("wt-hidden", n as u64))
                        .h(z(26.))
                        .pl(z(10.))
                        .gap(z(8.))
                        .cursor_pointer()
                        .text_size(z(13.))
                        .text_color(p.subtle)
                        .hover(move |st| st.text_color(p.muted))
                        .child(icon(if shown { ph!("caret-down") } else { ph!("caret-right") }, IC_SM, p.subtle))
                        .child(div().truncate().child(i.ta(if shown { "wt-showing" } else { "wt-hidden" }, &[("n", unused.len().into())])))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.show_worktrees.remove(&pc) {
                                this.show_worktrees.insert(pc.clone());
                            }
                            cx.notify();
                        })),
                );
                if shown {
                    for (k, w) in unused.iter().enumerate() {
                        list = list.child(self.branch_row(hash(&w.path.display().to_string()) ^ k as u64, &w.branch, false, None, w.path.clone(), p, cx));
                    }
                }
            }
            // Sessions grouped by (folder, branch): the main checkout first, then worktrees.
            let mut groups: Vec<(PathBuf, String, bool)> = vec![];
            for s in self.sessions.iter().filter(|s| s.parent.is_none() && !s.archived && s.role == "chat" && (&s.cwd == proj || wts.iter().any(|w| w.path == s.cwd))) {
                let b = s.branch_name.clone().unwrap_or_else(|| "—".into());
                if !groups.iter().any(|(d, gb, _)| d == &s.cwd && gb == &b) {
                    groups.push((s.cwd.clone(), b, &s.cwd == proj));
                }
            }
            groups.sort_by_key(|g| !g.2);
            for (dir, b, main) in groups {
                let in_group: Vec<&Session> = self.sessions.iter().filter(|s| s.parent.is_none() && !s.archived && s.role == "chat" && s.cwd == dir && s.branch_name.clone().unwrap_or_else(|| "—".into()) == b).collect();
                let last = in_group.iter().filter(|s| s.has_activity()).map(|s| s.last_activity).max();
                if b != "—" || !main {
                    list = list.child(self.branch_row(hash(&format!("{}{b}", dir.display())), &b, main, last, dir.clone(), p, cx));
                }
                for s in in_group {
                    list = list.child(self.session_row(s, if b == "—" && main { 12. } else { 24. }, &visible, p, cx));
                    for child in self.sessions.iter().filter(|c| c.parent == Some(s.id) && c.role != "side") {
                        list = list.child(self.session_row(child, 44., &visible, p, cx));
                    }
                }
            }
        }
        let sel_count = self.selected_sessions.len();
        let sel_ids: Vec<u64> = self.selected_sessions.iter().copied().collect();
        let content = v_flex()
            .w(z(w))
            .h_full()
            .flex_none()
            .px(z(8.))
            .pt(z(BAR_H + 10.))
            .gap(z(5.))
            .bg(p.rail())
            .border_r_1()
            .border_color(p.line)
            .child(
                h_flex()
                    .id("rail-new")
                    .w_full()
                    .h(z(32.))
                    .px(z(7.))
                    .gap(z(8.))
                    .rounded(z(8.))
                    .bg(p.fill)
                    .border_1()
                    .border_color(p.line)
                    .cursor_pointer()
                    .text_size(z(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text)
                    .hover(move |st| st.bg(p.hover).border_color(p.border))
                    .tooltip({
                        let tip = format!("{} (⌘N)", i.t("new-session"));
                        move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .child(icon_slot(icon(ph!("plus"), IC_MD, p.text)))
                    .child(i.t("new-session"))
                    .on_click(cx.listener(|this, _, window, cx| this.new_session(window, cx))),
            )
            .child({
                let q_now = self.sidebar_search.read(cx).value().to_string();
                h_flex()
                    .w_full()
                    .h(z(28.))
                    .px(z(8.))
                    .gap(z(6.))
                    .items_center()
                    .rounded(z(8.))
                    .bg(p.fill)
                    .border_1()
                    .border_color(p.line)
                    .child(div().flex_1().min_w_0().child(gpui_component::input::Input::new(&self.sidebar_search).small().appearance(false)))
                    .when(!q_now.is_empty(), |d| {
                        d.child(
                            div()
                                .id("sb-search-clear")
                                .cursor_pointer()
                                .p(z(2.))
                                .rounded(z(4.))
                                .hover(move |st| st.bg(p.hover))
                                .child(icon(ph!("x"), 11., p.subtle))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.sidebar_search.update(cx, |s, cx| s.set_value("", window, cx));
                                    cx.notify();
                                })),
                        )
                    })
            })
            .child({
                let q_raw = self.sidebar_search.read(cx).value().to_string();
                let q = q_raw.trim().to_string();
                if q.is_empty() {
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .child(
                            h_flex()
                                .pl(z(8.))
                                .pr(z(6.))
                                .pt(z(6.))
                                .pb(z(2.))
                                .items_center()
                                .text_size(z(13.))
                                .text_color(p.subtle)
                                .child(div().flex_1().child(i.t("projects")))
                                .child(
                                    cds_icon_btn("add-project", ph!("plus"), IC_SM, false, true, format!("{} (⌘O)", i.t("add-project")), p)
                                        .size(z(22.))
                                        .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx))),
                                ),
                        )
                        .child(div().id("projects").flex_1().min_h_0().overflow_y_scroll().pb(z(12.)).child(list).when(self.show_archived, |d| {
                            let mut arch = v_flex().pt(z(12.)).child(div().px(z(8.)).pb(z(4.)).text_size(z(13.)).text_color(p.subtle).child(i.t("archived")));
                            for s in self.sessions.iter().filter(|s| s.archived) {
                                arch = arch.child(self.session_row(s, 10., &visible, p, cx));
                            }
                            d.child(arch)
                        }))
                        .into_any_element()
                } else {
                    let hits = crate::search::search_sessions(&self.sessions, &q, 40);
                    let mut res = v_flex().id("sb-search-results").flex_1().min_h_0().overflow_y_scroll().gap(z(4.)).pb(z(12.));
                    if hits.is_empty() {
                        res = res.child(div().px(z(10.)).py(z(16.)).text_size(z(12.5)).text_color(p.subtle).child(i.t("search-no-results")));
                    } else {
                        for h in hits {
                            let (hit_sid, hit_q) = (h.sid, q.clone());
                            let active = self.current == Some(h.sid) && self.board.is_none();
                            res = res.child(
                                v_flex()
                                    .id(eid("sb-hit", h.sid))
                                    .w_full()
                                    .px(z(8.))
                                    .py(z(6.))
                                    .gap(z(2.))
                                    .rounded(z(8.))
                                    .cursor_pointer()
                                    .when(active, |d| d.bg(p.sel))
                                    .hover(move |st| st.bg(p.hover))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap(z(6.))
                                            .items_center()
                                            .child(div().flex_1().min_w_0().truncate().text_size(z(13.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(h.title))
                                            .when(h.archived, |d| d.child(div().flex_none().text_size(z(10.5)).text_color(p.subtle).child(i.t("archived"))))
                                            .when(h.match_count > 0, |d| d.child(div().flex_none().text_size(z(10.5)).text_color(p.acc).child(h.match_count.to_string()))),
                                    )
                                    .when_some(h.snippet, |d, sn| {
                                        d.child(div().w_full().min_w_0().truncate().text_size(z(11.5)).text_color(p.muted).child(sn))
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_search_hit(hit_sid, hit_q.clone(), window, cx);
                                    })),
                            );
                        }
                    }
                    res.into_any_element()
                }
            })
            .when(sel_count > 0, |d| {
                let (ids_arch, ids_del) = (sel_ids.clone(), sel_ids.clone());
                d.child(
                    h_flex()
                        .w_full()
                        .px(z(10.))
                        .py(z(6.))
                        .gap(z(6.))
                        .items_center()
                        .rounded(z(9.))
                        .border_1()
                        .border_color(p.acc.opacity(0.35))
                        .bg(p.card)
                        .child(div().flex_1().min_w_0().truncate().text_size(z(12.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(i.ta("sel-count", &[("n", sel_count.into())])))
                        .child(
                            cds_icon_btn("bulk-archive", ph!("bookmark-simple"), IC_SM, false, true, i.t("m-archive"), p)
                                .size(z(24.))
                                .on_click(cx.listener(move |this, _, _, cx| this.archive_sessions(ids_arch.clone(), cx))),
                        )
                        .child(
                            div()
                                .id("bulk-delete")
                                .size(z(24.))
                                .rounded(z(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |st| st.bg(p.red.opacity(0.14)))
                                .tooltip({
                                    let tip = i.t("m-delete");
                                    move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .child(icon(ph!("x"), IC_SM, p.red))
                                .on_click(cx.listener(move |this, _, _, cx| this.delete_sessions(ids_del.clone(), cx))),
                        )
                        .child(
                            cds_icon_btn("bulk-clear", ph!("arrow-clockwise"), IC_XS, false, true, i.t("sel-clear"), p)
                                .size(z(24.))
                                .on_click(cx.listener(|this, _, _, cx| this.clear_session_selection(cx))),
                        ),
                )
            })
            .child(
                v_flex()
                    .py(z(8.))
                    .border_t_1()
                    .border_color(p.line)
                    .when(self.sessions.iter().any(|s| s.archived), |d| {
                        let n = self.sessions.iter().filter(|s| s.archived).count();
                        d.child(
                            h_flex()
                                .id("archived-toggle")
                                .h(z(32.))
                                .px(z(8.))
                                .gap(z(8.))
                                .rounded(z(8.))
                                .cursor_pointer()
                                .text_size(z(14.))
                                .text_color(p.muted)
                                .hover(move |st| st.bg(p.hover))
                                .child(icon_slot(icon(ph!("bookmark-simple"), IC_MD, p.muted)))
                                .child(i.ta("archived-n", &[("n", n.into())]))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_archived = !this.show_archived;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        h_flex()
                            .id("sidebar-settings")
                            .h(z(32.))
                            .px(z(8.))
                            .gap(z(8.))
                            .rounded(z(8.))
                            .cursor_pointer()
                            .text_size(z(14.))
                            .text_color(p.muted)
                            .hover(move |st| st.bg(p.hover))
                            .child(icon_slot(icon(ph!("gear-six"), IC_MD, p.muted)))
                            .child(i.t("settings"))
                            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
                    ),
            );
        div().flex_none().h_full().overflow_hidden().child(content).with_animation(
            eid("sidebar", self.sidebar_anim),
            Animation::new(Duration::from_millis(240)).with_easing(ease_out_quint()),
            move |el, v| {
                let t = if open { v } else { 1. - v };
                el.w(z(w * t)).opacity(t)
            },
        )
    }
}

impl Moe {
    /// The orchestrator's agents the sidebar lists (running first, then newest; at most
    /// `SUBS_SHOWN` unless opened) and how many are folded under "More".
    fn shown_agents(&self, cid: u64) -> (Vec<u64>, usize) {
        use crate::panels::{SubEntry, SubKey, fold_subs};
        let all = self
            .sessions
            .iter()
            .filter(|w| w.parent == Some(cid) && !w.archived && w.role != "side")
            .map(|w| SubEntry { key: SubKey::Session(w.id), running: w.running || w.connecting || w.t.awake.is_some(), at: w.last_activity })
            .collect();
        let (rows, hidden) = fold_subs(all, self.panels.agents_open.contains(&cid));
        (rows.into_iter().filter_map(|e| if let SubKey::Session(id) = e.key { Some(id) } else { None }).collect(), hidden)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum AgentGroup {
    Single(u64),
    Card { card_id: i64, sessions: Vec<u64> },
}

/// Groups orchestrator child sessions that share a card id (e.g. Worker + Reviewer on `#72`)
/// into a single task header with role sub-rows; lone sessions stay flat.
fn group_card_agents(items: &[(u64, Option<i64>)]) -> Vec<AgentGroup> {
    let mut counts: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
    for &(_, cid) in items {
        if let Some(id) = cid {
            *counts.entry(id).or_default() += 1;
        }
    }
    let mut out: Vec<AgentGroup> = Vec::new();
    let mut seen: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
    for &(sid, cid) in items {
        if let Some(id) = cid
            && counts.get(&id).copied().unwrap_or(0) > 1
        {
            if let Some(&idx) = seen.get(&id) {
                if let AgentGroup::Card { sessions, .. } = &mut out[idx] {
                    sessions.push(sid);
                }
            } else {
                seen.insert(id, out.len());
                out.push(AgentGroup::Card { card_id: id, sessions: vec![sid] });
            }
        } else {
            out.push(AgentGroup::Single(sid));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_multiple_sessions_of_same_card_only() {
        let g = group_card_agents(&[(1, Some(72)), (2, Some(73)), (3, Some(72)), (4, None)]);
        assert_eq!(
            g,
            vec![
                AgentGroup::Card { card_id: 72, sessions: vec![1, 3] },
                AgentGroup::Single(2),
                AgentGroup::Single(4),
            ]
        );
    }
}

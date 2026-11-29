//! The kanban board of a project (orchestrator mode): lanes of cards from SQLite, a
//! demand input, drag between lanes, and the switch for the project's coordinator.

use std::path::{Path, PathBuf};

use gpui::{AnyElement, Context, FontWeight, IntoElement, Render, SharedString, Window, div, img, prelude::*};
use gpui_component::input::Input;
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_component::{h_flex, v_flex};
use moe_db::{Card, LANES};

use crate::app::Moe;
use crate::bx;
use crate::orchestra::WIP_LIMIT;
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
        div().w(z(240.)).px(z(10.)).py(z(8.)).rounded(z(10.)).bg(p.card).border_1().border_color(p.border).shadow_md().text_size(z(14.)).text_color(p.text).child(self.title.clone())
    }
}

fn eid(name: &'static str, n: i64) -> gpui::ElementId {
    gpui::ElementId::NamedInteger(name.into(), n as u64)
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
        let cards = Self::board_cards(project);
        let name = project.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let wip = cards.iter().filter(|c| c.session_key.is_some() && matches!(c.lane.as_str(), "building" | "validating")).count();
        let coord = self.coordinator(project).and_then(|c| self.sessions.iter().find(|s| s.id == c));
        let (coord_id, coord_busy) = (coord.map(|c| c.id), coord.is_some_and(|c| c.running || c.connecting));
        // The orchestrator's state in one line, like Orchestrator.inc's main agent.
        let (state, line) = match coord {
            None => (i.t("orch-off"), i.t("orch-off-hint")),
            Some(c) if c.connecting => (i.t("orch-starting"), String::new()),
            Some(c) => {
                let last = c.t.last_agent_text().unwrap_or_default();
                let last = last.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().to_string();
                (i.t(if c.running { "orch-working" } else { "orch-idle" }), last)
            }
        };
        let header = h_flex()
            .gap(z(12.))
            .child(div().text_size(z(22.)).font_weight(FontWeight::SEMIBOLD).child(name))
            .child(div().text_size(z(13.)).text_color(p.subtle).child(i.ta("board-wip", &[("n", wip.into()), ("max", WIP_LIMIT.into())])))
            .child(div().flex_1());
        let status = h_flex()
            .id("orch-status")
            .gap(z(10.))
            .px(z(14.))
            .py(z(10.))
            .rounded(z(12.))
            .bg(p.fill)
            .min_w_0()
            .cursor_pointer()
            .hover(move |st| st.bg(p.hover))
            .on_click({
                let proj = project.to_path_buf();
                // Opens the orchestrator's conversation, starting it when it is off.
                cx.listener(move |this, _, _, cx| {
                    match coord_id {
                        Some(id) => this.select(id, cx),
                        None => {
                            this.start_orchestrator(proj.clone(), cx);
                        }
                    }
                })
            })
            .child(if coord_busy { crate::view::glyph("orch-glyph", p.acc).into_any_element() } else { crate::view::icon(bx!("sitemap"), 16., if coord.is_some() { p.muted } else { p.subtle }).into_any_element() })
            .child(div().flex_none().text_size(z(14.)).font_weight(FontWeight::SEMIBOLD).text_color(if coord_busy { p.text } else { p.muted }).child(state))
            .child(div().flex_1().min_w_0().truncate().text_size(z(14.)).text_color(p.subtle).child(line))
            .when(coord.is_some(), |d| d.child(div().flex_none().text_size(z(13.)).text_color(p.acc).child(i.t("orch-open"))));
        let ask = div().w_full().child(Input::new(&self.board_input));
        // Six lanes share the width; a narrow window scrolls them sideways.
        let mut lanes = h_flex().id("lanes").items_start().gap(z(8.)).w_full().flex_1().min_h_0().overflow_x_scroll();
        for lane in LANES {
            let in_lane: Vec<&Card> = cards.iter().filter(|c| c.lane == lane).collect();
            let mut list = v_flex().id(SharedString::from(format!("lane-list-{lane}"))).gap(z(8.)).overflow_y_scroll();
            if in_lane.is_empty() {
                list = list.child(div().px(z(4.)).py(z(6.)).text_size(z(12.)).line_height(z(17.)).text_color(p.subtle).child(i.t(&format!("lane-empty-{lane}"))));
            }
            for c in in_lane.iter() {
                list = list.child(self.card_view(c, &p, cx));
            }
            let accent = match lane {
                "needs_you" => Some(p.amber),
                "ready" => Some(p.green),
                "building" | "validating" => Some(p.acc),
                _ => None,
            };
            lanes = lanes.child(
                v_flex()
                    .id(SharedString::from(format!("lane-{lane}")))
                    .flex_1()
                    .min_w(z(118.))
                    .overflow_hidden()
                    .max_h_full()
                    .rounded(z(12.))
                    .bg(p.fill.opacity(0.6))
                    .p(z(8.))
                    .gap(z(8.))
                    .drag_over::<DragCard>(move |st, _, _, _| st.bg(p.sel))
                    .on_drop(cx.listener(move |this, d: &DragCard, _, cx| {
                        if let Err(e) = this.move_card(d.id, lane, None, None, cx) {
                            tracing::warn!(card = d.id, lane, error = %e, "card not moved");
                        }
                    }))
                    .child(
                        h_flex()
                            .px(z(4.))
                            .gap(z(6.))
                            .text_size(z(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.muted)
                            .min_w_0()
                            .when_some(accent, |d, a| d.child(div().flex_none().size(z(7.)).rounded_full().bg(a)))
                            .child(div().min_w_0().truncate().child(i.t(&format!("lane-{lane}"))))
                            .child(div().flex_none().text_color(p.subtle).font_weight(FontWeight::NORMAL).child(in_lane.len().to_string())),
                    )
                    .child(list),
            );
        }
        v_flex()
            .size_full()
            .pt(z(44. + 16.))
            .px(z(24.))
            .pb(z(20.))
            .gap(z(12.))
            .child(header)
            .child(status)
            .child(ask)
            .when(cards.is_empty(), |d| {
                d.child(
                    v_flex()
                        .items_center()
                        .gap(z(6.))
                        .py(z(28.))
                        .child(div().text_size(z(16.)).text_color(p.muted).child(i.t("board-empty")))
                        .child(div().max_w(z(520.)).text_center().text_size(z(13.)).text_color(p.subtle).child(i.t("board-empty-hint"))),
                )
            })
            .child(lanes)
            .into_any_element()
    }

    fn card_view(&self, c: &Card, p: &Pal, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *p;
        let i = &self.i18n;
        let worker = c.session_key.as_ref().and_then(|k| self.sessions.iter().find(|s| &s.key == k));
        let wid = worker.map(|w| w.id);
        let (id, title) = (c.id, c.title.clone());
        let mut meta = h_flex().gap(z(6.)).text_size(z(12.)).text_color(p.subtle).child(format!("#{id}"));
        if c.urgent {
            meta = meta.child(div().px(z(6.)).rounded(z(5.)).bg(p.red.opacity(0.15)).text_color(p.red).child(i.t("card-urgent")));
        }
        // The worker, like a session row on Orchestrator.inc's board: agent, what it is
        // doing now, how far its plan is.
        let worker_line = worker.map(|w| {
            let state = if w.connecting {
                i.t("worker-starting")
            } else if w.running {
                let mins = w.turn_started.map_or(0, |t| t.elapsed().as_secs() / 60);
                if mins > 0 { i.ta("worker-working-for", &[("m", mins.into())]) } else { i.t("worker-working") }
            } else {
                i.t("worker-idle")
            };
            let plan = w.t.plan().map(|pl| (pl.iter().filter(|s| matches!(s.status, moe_core::StepStatus::Done)).count(), pl.len()));
            let last = w.t.last_agent_text().unwrap_or_default().lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().to_string();
            v_flex()
                .gap(z(3.))
                .child(
                    h_flex()
                        .gap(z(6.))
                        .text_size(z(12.))
                        .text_color(if w.running { p.text } else { p.subtle })
                        .child(img(format!("agents/{}.svg", w.agent.code())).size(z(12.)))
                        .when(w.running || w.connecting, |d| d.child(div().size(z(6.)).rounded_full().bg(p.acc)))
                        .child(state)
                        .when_some(plan.filter(|(_, n)| *n > 0), |d, (done, n)| d.child(div().text_color(p.subtle).child(format!("· {done}/{n}")))),
                )
                .when(!last.is_empty(), |d| d.child(div().text_size(z(12.)).text_color(p.subtle).truncate().child(last)))
        });
        if c.attempts > 1 {
            meta = meta.child(i.ta("card-attempt", &[("n", c.attempts.into())]));
        }
        if c.external_id.is_some() {
            meta = meta.child(crate::view::icon(bx!("bookmark"), 12., p.subtle));
        }
        let lanes_tr: Vec<(&'static str, String)> = LANES.iter().map(|l| (*l, i.t(&format!("lane-{l}")))).collect();
        let move_to = i.t("card-move");
        let entity = cx.entity();
        v_flex()
            .id(eid("card", id))
            .gap(z(6.))
            .p(z(10.))
            .rounded(z(10.))
            .bg(p.card)
            .border_1()
            .border_color(if c.urgent { p.red.opacity(0.5) } else { p.border })
            .cursor_pointer()
            .hover(move |st| st.border_color(p.acc.opacity(0.6)))
            .child(div().text_size(z(14.)).line_height(z(19.)).text_color(p.text).line_clamp(3).child(title.clone()))
            .when_some(worker_line, |d, w| d.child(w))
            .when_some(c.note.clone().filter(|n| !n.is_empty()), |d, n| d.child(div().text_size(z(12.)).text_color(p.muted).line_clamp(3).child(n)))
            .child(meta)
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
}

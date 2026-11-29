//! The kanban board of a project (orchestrator mode): lanes of cards from SQLite, a
//! demand input, drag between lanes, and the switch for the project's coordinator.

use std::path::{Path, PathBuf};

use gpui::{AnyElement, Context, FontWeight, IntoElement, Render, SharedString, Window, div, img, prelude::*};
use gpui_component::input::Input;
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_component::{Sizable as _, h_flex, v_flex};
use moe_db::{Card, LANES};

use crate::app::Moe;
use crate::bx;
use crate::orchestra::{WIP_LIMIT, project_key};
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
        let wip = moe_db::Db::open_default().ok().and_then(|db| db.wip(&project_key(project)).ok()).unwrap_or(0);
        let coord = self.coordinator(project);
        let coord_busy = coord.is_some_and(|c| self.sessions.iter().any(|s| s.id == c && (s.running || s.connecting)));
        let proj = project.to_path_buf();
        let header = h_flex()
            .gap(z(12.))
            .px(z(24.))
            .pt(z(16.))
            .pb(z(12.))
            .child(div().text_size(z(22.)).font_weight(FontWeight::SEMIBOLD).child(i.ta("board-title", &[("name", name.into())])))
            .child(div().text_size(z(13.)).text_color(p.subtle).child(i.ta("board-wip", &[("n", wip.into()), ("max", WIP_LIMIT.into())])))
            .child(div().flex_1())
            .child(
                h_flex()
                    .id("orch-toggle")
                    .gap(z(6.))
                    .px(z(12.))
                    .py(z(6.))
                    .rounded(z(8.))
                    .cursor_pointer()
                    .text_size(z(14.))
                    .when(coord.is_some(), |d| d.bg(p.fill))
                    .when(coord.is_none(), |d| d.bg(p.text).text_color(p.content))
                    .child(crate::view::icon(if coord.is_some() { bx!("sitemap") } else { bx!("play") }, 15., if coord.is_some() { if coord_busy { p.acc } else { p.muted } } else { p.content }))
                    .child(i.t(if coord.is_some() { "orch-open" } else { "orch-start" }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.start_orchestrator(proj.clone(), cx);
                    })),
            );
        let mut lanes = h_flex().id("lanes").items_start().gap(z(12.)).px(z(24.)).pb(z(24.)).flex_1().min_h_0().overflow_x_scroll();
        for lane in LANES {
            let in_lane: Vec<&Card> = cards.iter().filter(|c| c.lane == lane).collect();
            let mut col = v_flex()
                .id(SharedString::from(format!("lane-{lane}")))
                .w(z(260.))
                .flex_none()
                .max_h_full()
                .rounded(z(12.))
                .bg(p.fill)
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
                        .child(i.t(&format!("lane-{lane}")))
                        .child(div().text_color(p.subtle).font_weight(FontWeight::NORMAL).child(in_lane.len().to_string())),
                );
            if lane == "inbox" {
                col = col.child(div().child(Input::new(&self.board_input).small()));
            }
            let mut list = v_flex().id(SharedString::from(format!("lane-list-{lane}"))).gap(z(8.)).overflow_y_scroll();
            for c in in_lane {
                list = list.child(self.card_view(c, &p, cx));
            }
            lanes = lanes.child(col.child(list));
        }
        v_flex().size_full().pt(z(44.)).child(header).child(lanes).into_any_element()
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
        if let Some(w) = worker {
            meta = meta.child(img(format!("agents/{}.svg", w.agent.code())).size(z(12.)));
            if w.running || w.connecting {
                meta = meta.child(div().size(z(6.)).rounded_full().bg(p.acc));
            }
        }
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
            .child(div().text_size(z(14.)).text_color(p.text).child(title.clone()))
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

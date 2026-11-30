//! Competitive Arena launcher and side-by-side comparison modal dialogs.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{Context, FontWeight, IntoElement, Render, Window, div, img, prelude::*, px};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use moe_acp::AgentKind;

use crate::app::Moe;
use crate::orchestra::{ArenaContestant, branch_diff, default_contestants, project_key};
use crate::ph;
use crate::store;
use crate::theme::{Pal, z};

struct ArenaLauncherView {
    app: gpui::Entity<Moe>,
    project: PathBuf,
    card_id: Option<i64>,
    prompt: gpui::Entity<TextareaState>,
    picks: Vec<(AgentKind, bool)>,
    recent: Vec<moe_db::ArenaRun>,
}

impl Render for ArenaLauncherView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let mono = cx.theme().mono_font_family.clone();
        let i = &self.app.read(cx).i18n;
        let (hint, engines_lbl, recent_lbl, launch_lbl, cancel_lbl) = (
            i.t("arena-hint"),
            i.t("arena-engines"),
            i.t("arena-recent"),
            i.t("arena-launch"),
            i.t("proj-cancel"),
        );
        let selected_count = self.picks.iter().filter(|(_, on)| *on).count();

        v_flex()
            .gap(z(12.))
            .child(div().text_size(z(13.)).text_color(p.muted).child(hint))
            .child(
                div()
                    .w_full()
                    .p(z(8.))
                    .rounded(z(8.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.card)
                    .text_size(z(13.5))
                    .child(Textarea::new(&self.prompt).appearance(false)),
            )
            .child(
                h_flex()
                    .gap(z(8.))
                    .items_center()
                    .flex_wrap()
                    .child(div().text_size(z(12.5)).font_weight(FontWeight::MEDIUM).text_color(p.muted).child(engines_lbl))
                    .children(self.picks.iter().enumerate().map(|(idx, (kind, on))| {
                        let on = *on;
                        h_flex()
                            .id(("arena-eng", idx))
                            .px(z(10.))
                            .py(z(5.))
                            .gap(z(6.))
                            .items_center()
                            .rounded(z(8.))
                            .cursor_pointer()
                            .bg(if on { p.acc.opacity(if p.dark { 0.2 } else { 0.14 }) } else { p.chrome })
                            .border_1()
                            .border_color(if on { p.acc } else { p.line })
                            .text_size(z(12.5))
                            .text_color(if on { p.text } else { p.muted })
                            .child(img(format!("agents/{}.svg", kind.code())).size(z(14.)).flex_none())
                            .child(kind.name())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.picks[idx].1 = !this.picks[idx].1;
                                cx.notify();
                            }))
                    })),
            )
            .when(!self.recent.is_empty(), |d| {
                d.child(
                    v_flex()
                        .gap(z(6.))
                        .child(div().text_size(z(12.)).font_weight(FontWeight::MEDIUM).text_color(p.subtle).child(recent_lbl))
                        .children(self.recent.iter().take(3).map(|run| {
                            let run_id = run.id;
                            let summary = format!("#{} · {} · {}", run.id, run.status, run.prompt.lines().next().unwrap_or_default());
                            let app = self.app.clone();
                            let proj = self.project.clone();
                            h_flex()
                                .id(("arena-rec", run_id as usize))
                                .px(z(10.))
                                .py(z(6.))
                                .gap(z(8.))
                                .items_center()
                                .rounded(z(7.))
                                .bg(p.chrome)
                                .border_1()
                                .border_color(p.line)
                                .cursor_pointer()
                                .hover(move |st| st.bg(p.hover))
                                .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).text_size(z(11.5)).text_color(p.muted).child(summary))
                                .child(crate::view::icon(ph!("caret-right"), 12., p.subtle))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let p2 = proj.clone();
                                    app.update(cx, |this, cx| this.open_arena_dialog(p2, run_id, window, cx));
                                })
                        })),
                )
            })
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap(z(8.))
                    .child(
                        Button::new("arena-cancel")
                            .outline()
                            .small()
                            .label(cancel_lbl)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("arena-start")
                            .primary()
                            .small()
                            .icon(Icon::empty().path(ph!("columns")))
                            .label(launch_lbl)
                            .disabled(selected_count < 2)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let prompt = this.prompt.read(cx).value().trim().to_string();
                                if prompt.is_empty() {
                                    return;
                                }
                                let contestants: Vec<ArenaContestant> = this
                                    .picks
                                    .iter()
                                    .filter(|(_, on)| *on)
                                    .map(|(agent, _)| ArenaContestant {
                                        label: agent.name().to_string(),
                                        agent: *agent,
                                        model: None,
                                    })
                                    .collect();
                                if contestants.len() < 2 {
                                    return;
                                }
                                let (proj, cid) = (this.project.clone(), this.card_id);
                                window.close_dialog(cx);
                                this.app.update(cx, |m, cx| match m.start_arena(proj.clone(), prompt, contestants, cid, cx) {
                                    Ok(run_id) => m.open_arena_dialog(proj, run_id, window, cx),
                                    Err(err) => {
                                        let t = m.i18n.t("arena-launch-err");
                                        m.notify_arena("arena-err", t, Some(err), moe_plugins::wit_ui::Color::Red, cx);
                                    }
                                });
                            })),
                    ),
            )
    }
}

struct ArenaCompareView {
    app: gpui::Entity<Moe>,
    project: PathBuf,
    run_id: i64,
}

impl Render for ArenaCompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let mono = cx.theme().mono_font_family.clone();
        let run = store::with("arena run", |db| db.arena_run(self.run_id)).flatten();
        let entries = store::with("arena entries", |db| db.arena_entries(self.run_id)).unwrap_or_default();
        let moe = self.app.read(cx);
        let i = &moe.i18n;
        let (st_run, st_val, st_pass, st_fail, st_acc, st_disc, open_lbl, diff_lbl, acc_lbl, disc_lbl, no_diff_lbl, err_lbl, copy_lbl) = (
            i.t("arena-st-running"),
            i.t("arena-st-validating"),
            i.t("arena-st-passed"),
            i.t("arena-st-failed"),
            i.t("arena-st-accepted"),
            i.t("arena-st-discarded"),
            i.t("arena-open-session"),
            i.t("arena-view-diff"),
            i.t("arena-accept"),
            i.t("arena-discard"),
            i.t("arena-no-diff"),
            i.t("arena-diff-err"),
            i.t("set-copy-cmd"),
        );

        let completed = run.as_ref().is_some_and(|r| r.status != "running");
        let base_branch = run.as_ref().map_or_else(|| "HEAD".into(), |r| r.base_branch.clone());

        v_flex()
            .gap(z(12.))
            .when_some(run.as_ref(), |d, r| {
                d.child(
                    div()
                        .p(z(10.))
                        .rounded(z(8.))
                        .bg(p.chrome)
                        .border_1()
                        .border_color(p.line)
                        .text_size(z(12.5))
                        .text_color(p.muted)
                        .line_clamp(3)
                        .child(r.prompt.clone()),
                )
            })
            .child(
                h_flex()
                    .w_full()
                    .gap(z(10.))
                    .items_stretch()
                    .children(entries.iter().map(|e| {
                        let live = moe.sessions.iter().find(|s| s.key == e.session_key);
                        let live_running = live.is_some_and(|s| s.running || s.connecting);
                        let tokens = live.map_or(e.tokens, |s| (s.t.usage.tokens as i64).max(e.tokens));
                        let secs = live.map_or(e.elapsed_secs, |s| {
                            let s_secs = s.turn_started.map_or(s.t.usage.agent_secs as i64, |t| t.elapsed().as_secs() as i64);
                            s_secs.max(e.elapsed_secs)
                        });
                        let (status_lbl, status_color) = match e.status.as_str() {
                            "accepted" => (st_acc.clone(), p.green),
                            "discarded" => (st_disc.clone(), p.subtle),
                            "validating" => (st_val.clone(), p.acc),
                            "done" => (st_pass.clone(), p.green),
                            "failed" => (st_fail.clone(), p.red),
                            _ if live_running => (st_run.clone(), p.acc),
                            _ => (st_run.clone(), p.muted),
                        };
                        let eid = e.id;
                        let run_id = self.run_id;
                        let sid_opt = live.map(|s| s.id);
                        let proj = self.project.clone();
                        let base = base_branch.clone();
                        let wt = PathBuf::from(&e.worktree);
                        let br = e.branch.clone();
                        let label = e.label.clone();
                        let no_diff = no_diff_lbl.clone();
                        let err_t = err_lbl.clone();
                        let copy_t = copy_lbl.clone();
                        let acc_t = acc_lbl.clone();
                        let app1 = self.app.clone();
                        let app2 = self.app.clone();
                        let app3 = self.app.clone();
                        let cost_str = e.cost.map_or_else(String::new, |c| format!(" · ${c:.3}"));
                        let gate_preview = e.gate_output.clone().unwrap_or_default();

                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .p(z(12.))
                            .gap(z(8.))
                            .rounded(z(10.))
                            .bg(p.card)
                            .border_1()
                            .border_color(if e.status == "accepted" { p.green.opacity(0.6) } else { p.border })
                            .child(
                                h_flex()
                                    .gap(z(8.))
                                    .items_center()
                                    .child(img(format!("agents/{}.svg", e.agent)).size(z(16.)).flex_none())
                                    .child(div().flex_1().text_size(z(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(e.label.clone()))
                                    .child(
                                        div()
                                            .px(z(7.))
                                            .py(z(2.))
                                            .rounded_full()
                                            .bg(status_color.opacity(if p.dark { 0.16 } else { 0.12 }))
                                            .text_size(z(11.))
                                            .text_color(status_color)
                                            .child(status_lbl),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(mono.clone())
                                    .text_size(z(11.5))
                                    .text_color(p.subtle)
                                    .child(format!("{secs}s · {tokens} tok{cost_str}")),
                            )
                            .when(!gate_preview.is_empty(), |d| {
                                d.child(
                                    div()
                                        .p(z(7.))
                                        .rounded(z(6.))
                                        .bg(p.chrome)
                                        .font_family(mono.clone())
                                        .text_size(z(11.))
                                        .text_color(if e.gate_passed == Some(false) { p.red } else { p.muted })
                                        .line_clamp(4)
                                        .child(gate_preview),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                h_flex()
                                    .gap(z(6.))
                                    .flex_wrap()
                                    .when_some(sid_opt, |d, sid| {
                                        d.child(
                                            Button::new(("arena-open", eid as usize))
                                                .outline()
                                                .xsmall()
                                                .label(open_lbl.clone())
                                                .on_click(move |_, window, cx| {
                                                    window.close_dialog(cx);
                                                    app1.update(cx, |m, cx| {
                                                        m.board = None;
                                                        m.select(sid, cx);
                                                    });
                                                }),
                                        )
                                    })
                                    .child(
                                        Button::new(("arena-diff", eid as usize))
                                            .outline()
                                            .xsmall()
                                            .label(diff_lbl.clone())
                                            .disabled(completed)
                                            .on_click(move |_, window, cx| {
                                                let wh = window.window_handle();
                                                let a = app2.clone();
                                                let (p2, b2, w2, br2, l2, nd, et, ct, at) = (
                                                    proj.clone(),
                                                    base.clone(),
                                                    wt.clone(),
                                                    br.clone(),
                                                    label.clone(),
                                                    no_diff.clone(),
                                                    err_t.clone(),
                                                    copy_t.clone(),
                                                    acc_t.clone(),
                                                );
                                                cx.spawn(async move |cx| {
                                                    let diff_res = cx
                                                        .background_executor()
                                                        .spawn(async move { branch_diff(&p2, &b2, &w2, &br2) })
                                                        .await;
                                                    match diff_res {
                                                        Ok(diff) if diff.trim().is_empty() => {
                                                            a.update(cx, |m, cx| {
                                                                m.notify_arena("arena-nd", nd, None, moe_plugins::wit_ui::Color::Muted, cx);
                                                            });
                                                        }
                                                        Ok(diff) => {
                                                            let a_accept = a.clone();
                                                            let _ = wh.update(cx, |_, window, cx| {
                                                                crate::view::open_preview_dialog(
                                                                    window,
                                                                    cx,
                                                                    l2,
                                                                    diff,
                                                                    "diff",
                                                                    ct,
                                                                    Some((
                                                                        at,
                                                                        std::sync::Arc::new(move |_, cx| {
                                                                            a_accept.update(cx, |m, cx| m.accept_arena_winner(run_id, eid, cx));
                                                                        }),
                                                                    )),
                                                                );
                                                            });
                                                        }
                                                        Err(err) => {
                                                            a.update(cx, |m, cx| {
                                                                m.notify_arena("arena-derr", et, Some(err), moe_plugins::wit_ui::Color::Red, cx);
                                                            });
                                                        }
                                                    }
                                                })
                                                .detach();
                                            }),
                                    )
                                    .child(
                                        Button::new(("arena-win", eid as usize))
                                            .primary()
                                            .xsmall()
                                            .label(acc_lbl.clone())
                                            .disabled(completed)
                                            .on_click(move |_, window, cx| {
                                                window.close_dialog(cx);
                                                app3.update(cx, |m, cx| m.accept_arena_winner(run_id, eid, cx));
                                            }),
                                    ),
                            )
                    })),
            )
            .when(!completed, |d| {
                let app = self.app.clone();
                let run_id = self.run_id;
                d.child(
                    h_flex().w_full().justify_end().child(
                        Button::new("arena-discard")
                            .danger()
                            .small()
                            .label(disc_lbl)
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                app.update(cx, |m, cx| m.discard_arena_run(run_id, cx));
                            }),
                    ),
                )
            })
    }
}

impl Moe {
    /// Opens the competitive Arena launcher modal.
    pub fn open_arena_launcher(
        &mut self,
        project: PathBuf,
        initial_prompt: Option<String>,
        card_id: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = self.i18n.t("arena-prompt-placeholder");
        let prompt = cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 10).placeholder(placeholder));
        if let Some(p) = initial_prompt {
            prompt.update(cx, |st, cx| st.set_value(p, window, cx));
        }
        let defaults: Vec<AgentKind> = default_contestants(self.agent).into_iter().map(|c| c.agent).collect();
        let picks: Vec<(AgentKind, bool)> = AgentKind::ALL.into_iter().map(|a| (a, defaults.contains(&a))).collect();
        let recent = store::with("arena runs", |db| db.arena_runs(&project_key(&project))).unwrap_or_default();
        let app = cx.entity();
        let view = cx.new(|_| ArenaLauncherView {
            app,
            project,
            card_id,
            prompt,
            picks,
            recent,
        });
        let title = self.i18n.t("arena-title");
        crate::view::open_dialog(window, cx, title, 640., move |_, _| view.clone().into_any_element());
    }

    /// Opens the live side-by-side comparison modal for Arena `run_id`.
    pub fn open_arena_dialog(&mut self, project: PathBuf, run_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity();
        let view = cx.new(|_| ArenaCompareView { app, project, run_id });
        let weak = view.downgrade();
        cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(600)).await;
                let still_active = store::with("arena entries", |db| db.arena_entries(run_id))
                    .unwrap_or_default()
                    .iter()
                    .any(|e| matches!(e.status.as_str(), "running" | "validating"));
                if weak.update(cx, |_, cx| cx.notify()).is_err() || !still_active {
                    break;
                }
            }
        })
        .detach();
        let title = self.i18n.ta("arena-compare-title", &[("id", run_id.into())]);
        crate::view::open_dialog(window, cx, title, 920., move |_, _| view.clone().into_any_element());
    }
}

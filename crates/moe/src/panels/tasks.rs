use std::time::Duration;

use gpui::{AnyElement, Context, FontWeight, IntoElement, SharedString, div};
use gpui_component::{h_flex, v_flex};
use moe_core::{BgTask, TaskStatus};

use crate::app::Moe;
use crate::ph;
use crate::theme::{Pal, z};
use super::*;

/// Tasks depth-first under their parents, as (depth, index); a task whose parent isn't listed
/// (or is itself) is a root.
fn task_tree(tasks: &[BgTask]) -> Vec<(usize, usize)> {
    fn walk(tasks: &[BgTask], parent: Option<&str>, depth: usize, out: &mut Vec<(usize, usize)>) {
        for (i, t) in tasks.iter().enumerate() {
            let here = match parent {
                Some(p) => t.parent.as_deref() == Some(p) && t.id != p,
                None => t.parent.as_ref().is_none_or(|p| *p == t.id || !tasks.iter().any(|x| &x.id == p)),
            };
            if here {
                out.push((depth, i));
                walk(tasks, Some(&t.id), depth + 1, out);
            }
        }
    }
    let mut out = vec![];
    walk(tasks, None, 0, &mut out);
    out
}

/// Rows the Subagentes list shows before folding the rest under "More…".
pub(crate) const SUBS_SHOWN: usize = 5;

/// One row of the Subagentes list: another session, or an Agent tool call of this one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SubKey {
    Session(u64),
    Own(String),
}

pub(crate) struct SubEntry {
    pub key: SubKey,
    pub running: bool,
    pub at: std::time::SystemTime,
}

/// Running first, then most recent (stable, so equal times keep their order); when collapsed
/// and over `SUBS_SHOWN`, only the first rows plus how many are hidden.
pub(crate) fn fold_subs(mut v: Vec<SubEntry>, open: bool) -> (Vec<SubEntry>, usize) {
    v.sort_by(|a, b| b.running.cmp(&a.running).then(b.at.cmp(&a.at)));
    let hidden = if open { 0 } else { v.len().saturating_sub(SUBS_SHOWN) };
    v.truncate(v.len() - hidden);
    (v, hidden)
}

impl Moe {
    // ---- Tarefas em segundo plano -------------------------------------------------------

    pub(super) fn tasks_panel(&mut self, sid: u64, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let kids: Vec<(u64, String, &'static str, bool)> = self
            .sessions
            .iter()
            .filter(|s| s.parent == Some(sid) && !s.archived && s.role != "side")
            .map(|s| (s.id, s.display_title().to_string(), s.status(), s.running || s.connecting))
            .collect();
        let tasks: Vec<BgTask> = self.sessions.iter().find(|s| s.id == sid).map(|s| s.t.tasks.clone()).unwrap_or_default();
        let mut list = v_flex().gap(z(2.)).p(z(8.));
        if kids.is_empty() && tasks.is_empty() {
            list = list.child(div().p(z(12.)).text_size(z(13.)).text_color(p.subtle).child(self.i18n.t("tasks-none")));
        }
        for (id, title, status, busy) in kids {
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("task-{id}")))
                    .h(z(32.))
                    .px(z(8.))
                    .gap(z(8.))
                    .rounded(z(6.))
                    .cursor_pointer()
                    .hover(move |st| st.bg(p.hover))
                    .text_size(z(13.))
                    .child(div().size(z(7.)).rounded_full().bg(if busy { p.acc } else { p.subtle }))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .child(div().text_color(p.subtle).child(status))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx))),
            );
        }
        // Claude Code's own background tasks, laid out like Claude Desktop's panel:
        // "Running" and a foldable "Finished", each task followed by its children.
        let now = moe_core::now_ms();
        let tree = task_tree(&tasks);
        let mut sections = v_flex().min_w_0().px(z(12.)).py(z(12.)).gap(z(32.));
        for running in [true, false] {
            let mut rows: Vec<(usize, &BgTask)> = vec![];
            let mut in_section = false;
            for &(depth, i) in &tree {
                if depth == 0 {
                    in_section = (tasks[i].status == TaskStatus::Running) == running;
                }
                if in_section {
                    rows.push((depth, &tasks[i]));
                }
            }
            if rows.is_empty() {
                continue;
            }
            let closed = !running && self.panels.tasks_done_closed;
            let mut head = h_flex().id(if running { "bg-running" } else { "bg-finished" }).h(z(24.)).px(z(6.)).gap(z(4.)).text_size(z(12.)).font_weight(FontWeight::MEDIUM).text_color(p.subtle).child(self.i18n.t(if running { "tasks-running" } else { "tasks-finished" }));
            if !running {
                head = head.cursor_pointer().child(crate::view::icon(if closed { ph!("caret-right") } else { ph!("caret-down") }, 12., p.subtle)).on_click(cx.listener(|this, _, _, cx| {
                    this.panels.tasks_done_closed = !this.panels.tasks_done_closed;
                    cx.notify();
                }));
            }
            let mut sec = v_flex().child(head);
            for (depth, t) in rows.into_iter().filter(|_| !closed) {
                sec = sec.child(self.task_row(depth, t, now, &p, cx));
            }
            sections = sections.child(sec);
        }
        if tasks.iter().any(|t| t.status == TaskStatus::Running) && !self.panels.tasks_tick {
            // The live times: one redraw a second while the pane shows a running task.
            self.panels.tasks_tick = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update(cx, |this, cx| {
                    this.panels.tasks_tick = false;
                    cx.notify();
                });
            })
            .detach();
        }
        div().id("tasks").size_full().overflow_y_scroll().child(list).when(!tasks.is_empty(), |d| d.child(sections)).into_any_element()
    }

    /// One background task: 36 px row indented 20 px a level, title, then status and time on
    /// the right in footnote; a click unfolds its summary (Claude Desktop's `JV` and row-output).
    fn task_row(&self, depth: usize, t: &BgTask, now: u64, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let (i, p) = (&self.i18n, *p);
        let open = self.panels.tasks_open.contains(&t.id);
        let top = depth == 0;
        let status = match t.status {
            TaskStatus::Failed => Some((i.t("tasks-failed"), p.red)),
            TaskStatus::Stopped => Some((i.t("tasks-stopped"), p.subtle)),
            _ => None,
        };
        let pad = z(6. + 20. * depth as f32);
        let tid = t.id.clone();
        let row = h_flex()
            .id(SharedString::from(format!("bg-{}", t.id)))
            .h(z(36.))
            .w_full()
            .min_w_0()
            .gap(z(4.))
            .pl(pad)
            .pr(z(6.))
            .rounded(z(6.))
            .cursor_pointer()
            .hover(move |st| st.bg(p.hover))
            .text_size(z(if top { 14. } else { 12. }))
            .text_color(if top { p.text } else { p.subtle })
            .child(crate::view::icon(if open { ph!("caret-down") } else { ph!("caret-right") }, 12., p.subtle))
            .child(div().flex_1().min_w_0().truncate().child(moe_core::one_line(&t.title)))
            .child(
                h_flex()
                    .flex_none()
                    .gap(z(6.))
                    .text_size(z(12.))
                    .text_color(p.subtle)
                    .when_some(status, |d, (s, c)| d.child(div().text_color(c).child(s)))
                    .child(crate::view::secs_text(t.elapsed_ms(now) / 1000)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.panels.tasks_open.remove(&tid) {
                    this.panels.tasks_open.insert(tid.clone());
                }
                cx.notify();
            }));
        let body = open.then(|| {
            let text = if t.summary.is_empty() {
                i.t(if t.status == TaskStatus::Running { "tasks-no-output-yet" } else { "tasks-no-output" })
            } else {
                t.summary.clone()
            };
            div().pl(pad + z(16.)).pr(z(6.)).pb(z(8.)).text_size(z(12.)).text_color(p.subtle).child(text)
        });
        v_flex().child(row).children(body).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bg(id: &str, parent: Option<&str>) -> BgTask {
        BgTask { id: id.into(), kind: String::new(), title: id.into(), status: TaskStatus::Running, started_at: 0, ended_at: None, duration_ms: None, summary: String::new(), output_file: None, parent: parent.map(str::to_string) }
    }

    #[test]
    fn tasks_follow_their_parents() {
        let tasks = [bg("w", None), bg("x", None), bg("s1", Some("w")), bg("s2", Some("s1")), bg("orphan", Some("gone")), bg("loop", Some("loop"))];
        assert_eq!(task_tree(&tasks), [(0, 0), (1, 2), (2, 3), (0, 1), (0, 4), (0, 5)]);
    }

    #[test]
    fn subs_fold_after_five_running_first() {
        let t0 = std::time::SystemTime::UNIX_EPOCH;
        let e = |n: u64, running: bool| SubEntry { key: SubKey::Session(n), running, at: t0 + Duration::from_secs(n) };
        let all = || (1..=8).map(|n| e(n, n == 2)).collect::<Vec<_>>();
        let (rows, hidden) = fold_subs(all(), false);
        let ids: Vec<_> = rows.iter().map(|r| r.key.clone()).collect();
        assert_eq!(ids, [2, 8, 7, 6, 5].map(SubKey::Session));
        assert_eq!(hidden, 3);
        let (rows, hidden) = fold_subs(all(), true);
        assert_eq!((rows.len(), hidden), (8, 0));
        assert_eq!(fold_subs(all().into_iter().take(5).collect(), false).1, 0);
    }
}

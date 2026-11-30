use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, IntoElement, SharedString, div};
use gpui_component::button::Button;
use gpui_component::input::Textarea;
use gpui_component::{h_flex, v_flex};

use crate::app::Moe;
use crate::theme::{Pal, z};
use super::*;
use super::diff;

fn git_out(cwd: &std::path::Path, args: &[&str]) -> String {
    std::process::Command::new("git").arg("-C").arg(cwd).args(args).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default()
}

/// `git diff --numstat` lines as (file, added, removed); binary files ("-") count 0.
fn parse_numstat(out: &str) -> Vec<(String, u64, u64)> {
    out.lines()
        .filter_map(|l| {
            let mut it = l.split('\t');
            let (a, r, f) = (it.next()?, it.next()?, it.next()?);
            Some((f.to_string(), a.parse().unwrap_or(0), r.parse().unwrap_or(0)))
        })
        .collect()
}

impl Moe {
    // ---- Alterações ----------------------------------------------------------------------

    pub(super) fn changes_panel(&mut self, sid: u64, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let cwd = self.sessions.iter().find(|s| s.id == sid).map_or_else(|| self.cwd.clone(), |s| s.cwd.clone());
        let scope = (sid, cwd.clone());
        if self.panels.changes_scope.as_ref() != Some(&scope) {
            self.panels.changes_scope = Some(scope);
            self.panels.changes = None;
            self.panels.change_open = None;
            self.panels.comment_edit = None;
        }
        let open = self.panels.change_open.clone();
        // git runs in the background (never in render): on the 3 s staleness check, and when the open file changes.
        let stale = self.panels.changes.as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(3));
        let need_diff = open.as_ref().is_some_and(|f| self.panels.change_diff.as_ref().is_none_or(|(d, _)| d != f));
        if (stale || need_diff) && !self.panels.changes_busy {
            self.panels.changes_busy = true;
            let (scope, file) = ((sid, cwd.clone()), open.clone());
            let cwd = cwd.clone();
            cx.spawn(async move |this, cx| {
                let (files, diff) = cx
                    .background_executor()
                    .spawn(async move {
                        let files = parse_numstat(&git_out(&cwd, &["diff", "--numstat", "HEAD"]));
                        let diff = file.map(|f| {
                            let text = git_out(&cwd, &["diff", "HEAD", "--", &f]);
                            (f, text)
                        });
                        (files, diff)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.panels.changes_busy = false;
                    // The panel moved to another session or folder meanwhile: drop the stale answer.
                    if this.panels.changes_scope.as_ref() == Some(&scope) {
                        this.panels.changes = Some((Instant::now(), files));
                        this.panels.change_diff = diff;
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        let loaded = self.panels.changes.is_some();
        let files = self.panels.changes.as_ref().map(|(_, f)| f.clone()).unwrap_or_default();
        let mut list = v_flex().gap(z(2.)).p(z(8.));
        if loaded && files.is_empty() {
            list = list.child(div().p(z(12.)).text_size(z(13.)).text_color(p.subtle).child(self.i18n.t("changes-none")));
        }
        for (f, a, r) in &files {
            let fp = f.clone();
            let on = open.as_deref() == Some(f.as_str());
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("chg-{f}")))
                    .h(z(30.))
                    .px(z(8.))
                    .gap(z(8.))
                    .rounded(z(6.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.sel))
                    .hover(move |st| st.bg(p.hover))
                    .text_size(z(13.))
                    .child(div().flex_1().min_w_0().truncate().child(f.clone()))
                    .child(div().text_color(p.green).child(format!("+{a}")))
                    .child(div().text_color(p.red).child(format!("−{r}")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.panels.change_open = if this.panels.change_open.as_deref() == Some(fp.as_str()) { None } else { Some(fp.clone()) };
                        cx.notify();
                    })),
            );
        }
        let diff = open.and_then(|f| {
            let (_, out) = self.panels.change_diff.as_ref().filter(|(d, _)| *d == f)?;
            Some(self.diff_lines(sid, &f, diff::parse(out), &p, cx))
        });
        let pending = self.panels.comments.get(&sid).map_or(0, Vec::len);
        let send = (pending > 0).then(|| {
            let label = self.i18n.ta("changes-send-review", &[("n", pending.into())]);
            div().px(z(8.)).pt(z(8.)).child(Button::new("chg-send-review").small().primary().label(label).on_click(cx.listener(move |this, _, _, cx| {
                let comments = this.panels.comments.remove(&sid).unwrap_or_default();
                this.panels.comment_edit = None;
                if !comments.is_empty() {
                    tracing::info!(sid, n = comments.len(), "send review comments");
                    this.send_review(sid, diff::review_prompt(&comments), cx);
                }
                cx.notify();
            })))
        });
        div().id("changes").size_full().overflow_y_scroll().children(send).child(list).when_some(diff, gpui::ParentElement::child).into_any_element()
    }

    /// The open file's diff, one row per line: "+" on hover, pending comments under their lines.
    fn diff_lines(&mut self, sid: u64, file: &str, lines: Vec<diff::DLine>, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let mono = cx.theme().mono_font_family.clone();
        let mut col = v_flex().px(z(12.)).pb(z(12.)).text_size(z(12.)).font_family(mono).bg(p.code_bg).rounded(z(8.)).py(z(6.));
        for (i, l) in lines.into_iter().enumerate() {
            let color = match l.kind {
                diff::Kind::Add => p.green,
                diff::Kind::Del => p.red,
                diff::Kind::Hunk => p.subtle,
                _ => p.muted,
            };
            let gid = SharedString::from(format!("chg-line-{i}"));
            let mut row = h_flex().id(gid.clone()).group(gid.clone()).items_start().gap(z(4.)).child(
                div().w(z(18.)).flex_none().when(l.commentable(), |d| {
                    let (file, l, tip) = (file.to_string(), l.clone(), self.i18n.t("changes-comment"));
                    let existing = self.panels.comments.get(&sid).and_then(|v| v.iter().find(|c| c.at(&file, &l)).cloned());
                    d.child(
                        div().id(SharedString::from(format!("chg-add-{i}"))).invisible().group_hover(gid.clone(), gpui::Styled::visible).cursor_pointer().text_color(p.acc).tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)).child("+").on_click(cx.listener(move |this, _, window, cx| {
                            let c = existing.clone().unwrap_or_else(|| diff::Comment { file: file.clone(), kind: l.kind, no: l.no, line: l.text.clone(), body: String::new() });
                            let ph = this.i18n.t("changes-comment-placeholder");
                            this.panels.comment_input.update(cx, |s, cx| {
                                s.set_placeholder(ph, window, cx);
                                s.set_value(c.body.clone(), window, cx);
                                s.focus(window, cx);
                            });
                            this.panels.comment_edit = Some(c);
                            cx.notify();
                        })),
                    )
                }),
            );
            row = row.child(div().flex_1().min_w_0().text_color(color).child(if l.text.is_empty() { " ".to_string() } else { l.text.clone() }));
            col = col.child(row);
            if !l.commentable() {
                continue;
            }
            let mine = |c: &diff::Comment| c.at(file, &l);
            if self.panels.comment_edit.as_ref().is_some_and(mine) {
                col = col.child(self.comment_editor(sid, &p, cx));
            } else if let Some(c) = self.panels.comments.get(&sid).and_then(|v| v.iter().find(|c| mine(c))).cloned() {
                col = col.child(self.comment_marker(sid, i, c, &p, cx));
            }
        }
        col.into_any_element()
    }

    fn comment_editor(&self, sid: u64, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let (save_t, cancel_t) = (self.i18n.t("changes-comment-save"), self.i18n.t("changes-comment-cancel"));
        v_flex()
            .ml(z(22.))
            .my(z(4.))
            .gap(z(6.))
            .child(div().rounded(z(8.)).border_1().border_color(p.border).bg(p.card).px(z(8.)).py(z(4.)).child(Textarea::new(&self.panels.comment_input).appearance(false)))
            .child(
                h_flex()
                    .gap(z(6.))
                    .child(Button::new("chg-comment-save").small().primary().label(save_t).on_click(cx.listener(move |this, _, _, cx| {
                        let body = this.panels.comment_input.read(cx).value().trim().to_string();
                        if let Some(mut c) = this.panels.comment_edit.take() {
                            let v = this.panels.comments.entry(sid).or_default();
                            v.retain(|o| !(o.file == c.file && o.kind == c.kind && o.no == c.no));
                            if !body.is_empty() {
                                c.body = body;
                                v.push(c);
                                v.sort_by(|a, b| (&a.file, a.no, a.kind as u8).cmp(&(&b.file, b.no, b.kind as u8)));
                            }
                        }
                        cx.notify();
                    })))
                    .child(Button::new("chg-comment-cancel").small().outline().label(cancel_t).on_click(cx.listener(|this, _, _, cx| {
                        this.panels.comment_edit = None;
                        cx.notify();
                    }))),
            )
            .into_any_element()
    }

    fn comment_marker(&self, sid: u64, i: usize, c: diff::Comment, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let (edit, key) = (c.clone(), c.clone());
        h_flex()
            .ml(z(22.))
            .my(z(2.))
            .px(z(8.))
            .py(z(4.))
            .gap(z(8.))
            .rounded(z(6.))
            .border_l_2()
            .border_color(p.acc)
            .bg(p.hover)
            .font_family(cx.theme().font_family.clone())
            .child(
                div()
                    .id(SharedString::from(format!("chg-cm-{i}")))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .child(c.body)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.panels.comment_input.update(cx, |s, cx| {
                            s.set_value(edit.body.clone(), window, cx);
                            s.focus(window, cx);
                        });
                        this.panels.comment_edit = Some(edit.clone());
                        cx.notify();
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("chg-rm-{i}"))).ghost().xsmall().label("×").tooltip(self.i18n.t("changes-comment-remove")).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(v) = this.panels.comments.get_mut(&sid) {
                        v.retain(|o| !(o.file == key.file && o.kind == key.kind && o.no == key.no));
                    }
                    cx.notify();
                })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn numstat_parses_counts_and_binaries() {
        assert_eq!(super::parse_numstat("3\t1\ta.rs\n-\t-\timg.png\nbad\n"), vec![("a.rs".into(), 3, 1), ("img.png".into(), 0, 0)]);
    }
}

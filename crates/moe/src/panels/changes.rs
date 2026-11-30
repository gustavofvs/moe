use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, IntoElement, SharedString, div};
use gpui_component::text::TextView;
use gpui_component::{h_flex, v_flex};

use crate::app::Moe;
use crate::theme::{Pal, z};
use super::*;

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
            Some(div().px(z(12.)).pb(z(12.)).text_size(z(12.)).child(TextView::markdown(SharedString::from(format!("chg-diff-{f}")), format!("```diff\n{out}\n```")).selectable(true)))
        });
        div().id("changes").size_full().overflow_y_scroll().child(list).when_some(diff, gpui::ParentElement::child).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn numstat_parses_counts_and_binaries() {
        assert_eq!(super::parse_numstat("3\t1\ta.rs\n-\t-\timg.png\nbad\n"), vec![("a.rs".into(), 3, 1), ("img.png".into(), 0, 0)]);
    }
}

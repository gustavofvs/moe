use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, IntoElement, SharedString, div};
use gpui_component::text::TextView;
use gpui_component::{h_flex, v_flex};

use crate::app::Moe;
use crate::theme::{Pal, z};
use super::*;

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
        let stale = self.panels.changes.as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(3));
        if stale {
            let out = std::process::Command::new("git").arg("-C").arg(&cwd).args(["diff", "--numstat", "HEAD"]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
            let files = out.lines().filter_map(|l| {
                let mut it = l.split('\t');
                let (a, r, f) = (it.next()?, it.next()?, it.next()?);
                Some((f.to_string(), a.parse().unwrap_or(0), r.parse().unwrap_or(0)))
            }).collect();
            self.panels.changes = Some((Instant::now(), files));
        }
        let files = self.panels.changes.as_ref().map(|(_, f)| f.clone()).unwrap_or_default();
        let open = self.panels.change_open.clone();
        let mut list = v_flex().gap(z(2.)).p(z(8.));
        if files.is_empty() {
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
        let diff = open.map(|f| {
            let out = std::process::Command::new("git").arg("-C").arg(&cwd).args(["diff", "HEAD", "--"]).arg(&f).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
            div().px(z(12.)).pb(z(12.)).text_size(z(12.)).child(TextView::markdown(SharedString::from(format!("chg-diff-{f}")), format!("```diff\n{out}\n```")).selectable(true))
        });
        div().id("changes").size_full().overflow_y_scroll().child(list).when_some(diff, gpui::ParentElement::child).into_any_element()
    }
}

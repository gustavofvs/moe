//! Settings → Permissions: the persistent permission rules (card #66), per scope, with edit and remove.

use gpui::{Context, Entity, ParentElement as _, Styled as _, Window, div, prelude::*, px};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputState};
use gpui_component::setting::{SettingGroup, SettingItem, SettingPage};
use gpui_component::{Icon, Sizable as _, h_flex, v_flex};
use moe_core::permrules::{PermRule, Verdict};
use moe_i18n::I18n;

use crate::app::Moe;
use crate::ph;
use crate::settings_window::SettingsWindow;
use crate::theme::Pal;

/// The rule being edited (index into the rules) and its fields.
pub struct Edit {
    pub ix: usize,
    pub verdict: Verdict,
    /// Scope: `None` is global.
    pub project: Option<String>,
    pub tool: Entity<InputState>,
    pub pattern: Entity<InputState>,
}

#[derive(Default)]
pub struct Perms {
    pub edit: Option<Edit>,
}

/// Rule indexes per scope: global first, then each project in first-seen order.
pub fn grouped(rules: &[PermRule]) -> Vec<(Option<String>, Vec<usize>)> {
    let mut out: Vec<(Option<String>, Vec<usize>)> = vec![(None, vec![])];
    for (ix, r) in rules.iter().enumerate() {
        match out.iter_mut().find(|(s, _)| *s == r.project) {
            Some((_, v)) => v.push(ix),
            None => out.push((r.project.clone(), vec![ix])),
        }
    }
    out.retain(|(_, v)| !v.is_empty());
    out
}

/// The scope after `current`: global, then each project in turn, then global again.
pub fn next_scope(scopes: &[String], current: Option<&str>) -> Option<String> {
    match current {
        None => scopes.first().cloned(),
        Some(c) => scopes.iter().position(|s| s == c).and_then(|i| scopes.get(i + 1)).cloned(),
    }
}

/// The rules with `edit` applied; `None` when the tool is empty (a rule needs one).
pub fn edited(rules: &[PermRule], ix: usize, verdict: Verdict, tool: &str, pattern: &str, project: Option<String>) -> Option<Vec<PermRule>> {
    let tool = tool.trim();
    if tool.is_empty() || ix >= rules.len() {
        return None;
    }
    let mut out = rules.to_vec();
    out[ix].verdict = verdict;
    out[ix].project = project;
    out[ix].tool = tool.to_string();
    out[ix].pattern = Some(pattern.trim().to_string()).filter(|p| !p.is_empty());
    Some(out)
}

impl SettingsWindow {
    /// Projects a rule can be scoped to: the sidebar's, plus any a stored rule already names.
    fn scopes(&self, cx: &gpui::App, rules: &[PermRule]) -> Vec<String> {
        let mut out: Vec<String> = self.main_handle().read(cx).projects.iter().map(|p| p.display().to_string()).collect();
        for p in rules.iter().filter_map(|r| r.project.clone()) {
            if !out.contains(&p) {
                out.push(p);
            }
        }
        out
    }

    fn start_edit(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.main_rules(cx).get(ix).cloned() else { return };
        let (tool, pattern) = (r.tool.clone(), r.pattern.clone().unwrap_or_default());
        let tool = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value(tool, window, cx);
            s
        });
        let pattern = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value(pattern, window, cx);
            s
        });
        self.perms_mut().edit = Some(Edit { ix, verdict: r.verdict, project: r.project.clone(), tool, pattern });
        cx.notify();
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.perms_mut().edit.as_ref() else { return };
        let (ix, verdict, project, tool, pattern) = (e.ix, e.verdict, e.project.clone(), e.tool.read(cx).value().to_string(), e.pattern.read(cx).value().to_string());
        if let Some(rules) = edited(&self.main_rules(cx), ix, verdict, &tool, &pattern, project) {
            self.main_handle().update(cx, |m, cx| m.set_perm_rules(rules, cx));
            self.perms_mut().edit = None;
        }
        cx.notify();
    }

    fn remove_rule(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut rules = self.main_rules(cx);
        if ix < rules.len() {
            rules.remove(ix);
            self.main_handle().update(cx, |m, cx| m.set_perm_rules(rules, cx));
        }
        self.perms_mut().edit = None;
        cx.notify();
    }
}

pub fn page(w: &mut SettingsWindow, i: &I18n, p: Pal, cx: &mut Context<SettingsWindow>) -> SettingPage {
    let rules = w.main_rules(cx);
    let this = cx.entity();
    let editing = w.perms_mut().edit.as_ref().map(|e| (e.ix, e.verdict, e.project.clone(), e.tool.clone(), e.pattern.clone()));
    let scopes = w.scopes(cx, &rules);
    let t = |k: &str| gpui::SharedString::from(i.t(k));
    let (allow_t, deny_t, edit_t, remove_t, save_t, cancel_t, empty_t, global_t) =
        (t("set-permissions-allow"), t("set-permissions-deny"), t("set-permissions-edit"), t("set-permissions-remove"), t("set-permissions-save"), t("set-permissions-cancel"), t("set-permissions-empty"), t("set-permissions-global"));
    let groups = grouped(&rules);

    let body = SettingItem::render(move |_, _, _| {
        let mut col = v_flex().w_full().gap(px(12.));
        if groups.is_empty() {
            col = col.child(div().text_size(px(13.)).text_color(p.muted).child(empty_t.clone()));
        }
        for (scope, ixs) in &groups {
            let name = scope.as_deref().map_or_else(|| global_t.to_string(), Moe::scope_name);
            let mut sec = v_flex().gap(px(6.)).child(div().text_size(px(12.)).text_color(p.muted).child(name));
            for &ix in ixs {
                let r = &rules[ix];
                let (word, color) = if r.verdict == Verdict::Allow { (allow_t.clone(), p.green) } else { (deny_t.clone(), p.red) };
                let row = h_flex().gap(px(8.)).items_center().px(px(10.)).py(px(6.)).rounded(px(8.)).border_1().border_color(p.line).bg(p.card);
                if let Some((eix, verdict, project, tool, pattern)) = editing.clone().filter(|e| e.0 == ix) {
                    let (v1, s1, c1, g1) = (this.clone(), this.clone(), this.clone(), this.clone());
                    let scopes = scopes.clone();
                    let scope_label = project.as_deref().map_or_else(|| global_t.to_string(), Moe::scope_name);
                    let (vw, vc) = if verdict == Verdict::Allow { (allow_t.clone(), p.green) } else { (deny_t.clone(), p.red) };
                    sec = sec.child(
                        row.child(
                            Button::new(gpui::ElementId::Integer(eix as u64 + 70_000)).small().outline().label(vw).text_color(vc).on_click(move |_, _, cx| {
                                v1.update(cx, |s, cx| {
                                    if let Some(e) = s.perms_mut().edit.as_mut() {
                                        e.verdict = if e.verdict == Verdict::Allow { Verdict::Deny } else { Verdict::Allow };
                                    }
                                    cx.notify();
                                });
                            }),
                        )
                        .child(Button::new(gpui::ElementId::Integer(eix as u64 + 75_000)).small().outline().label(scope_label).on_click(move |_, _, cx| {
                            g1.update(cx, |s, cx| {
                                if let Some(e) = s.perms_mut().edit.as_mut() {
                                    e.project = next_scope(&scopes, e.project.as_deref());
                                }
                                cx.notify();
                            });
                        }))
                        .child(div().w(px(120.)).child(Input::new(&tool).small()))
                        .child(div().flex_1().child(Input::new(&pattern).small()))
                        .child(Button::new(gpui::ElementId::Integer(eix as u64 + 71_000)).small().label(save_t.clone()).on_click(move |_, _, cx| s1.update(cx, SettingsWindow::save_edit)))
                        .child(Button::new(gpui::ElementId::Integer(eix as u64 + 72_000)).small().outline().label(cancel_t.clone()).on_click(move |_, _, cx| {
                            c1.update(cx, |s, cx| {
                                s.perms_mut().edit = None;
                                cx.notify();
                            });
                        })),
                    );
                } else {
                    let (e1, r1) = (this.clone(), this.clone());
                    sec = sec.child(
                        row.child(div().text_size(px(12.)).text_color(color).w(px(56.)).child(word))
                            .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).child(r.label()))
                            .child(Button::new(gpui::ElementId::Integer(ix as u64 + 73_000)).small().outline().label(edit_t.clone()).on_click(move |_, window, cx| e1.update(cx, |s, cx| s.start_edit(ix, window, cx))))
                            .child(Button::new(gpui::ElementId::Integer(ix as u64 + 74_000)).small().outline().label(remove_t.clone()).on_click(move |_, _, cx| r1.update(cx, |s, cx| s.remove_rule(ix, cx)))),
                    );
                }
            }
            col = col.child(sec);
        }
        col
    });
    SettingPage::new(i.t("set-permissions-page")).icon(Icon::empty().path(ph!("shield"))).group(SettingGroup::new().description(i.t("set-permissions-hint")).item(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(project: Option<&str>, tool: &str) -> PermRule {
        PermRule { verdict: Verdict::Allow, tool: tool.into(), pattern: None, project: project.map(Into::into) }
    }

    #[test]
    fn groups_global_first_then_projects() {
        let rules = [rule(Some("/b"), "Bash"), rule(None, "Edit"), rule(Some("/a"), "Read"), rule(Some("/b"), "Write")];
        assert_eq!(grouped(&rules), vec![(None, vec![1]), (Some("/b".into()), vec![0, 3]), (Some("/a".into()), vec![2])]);
        assert_eq!(grouped(&[]), vec![]);
    }

    #[test]
    fn edit_applies_and_rejects_empty_tool() {
        let rules = [rule(None, "Bash")];
        let out = edited(&rules, 0, Verdict::Deny, " Bash ", " rm* ", Some("/a".into())).unwrap();
        assert_eq!(out[0].project.as_deref(), Some("/a"));
        assert_eq!(edited(&out, 0, Verdict::Deny, "Bash", "rm*", None).unwrap()[0].project, None);
        assert_eq!((out[0].verdict, out[0].tool.as_str(), out[0].pattern.as_deref()), (Verdict::Deny, "Bash", Some("rm*")));
        assert_eq!(edited(&rules, 0, Verdict::Allow, "Bash", "  ", None).unwrap()[0].pattern, None);
        assert!(edited(&rules, 0, Verdict::Allow, " ", "x", None).is_none() && edited(&rules, 3, Verdict::Allow, "Bash", "", None).is_none());
    }

    #[test]
    fn scope_cycles_global_projects_global() {
        let scopes = vec!["/a".to_string(), "/b".to_string()];
        assert_eq!(next_scope(&scopes, None).as_deref(), Some("/a"));
        assert_eq!(next_scope(&scopes, Some("/a")).as_deref(), Some("/b"));
        assert_eq!(next_scope(&scopes, Some("/b")), None);
        assert_eq!(next_scope(&[], None), None);
    }
}

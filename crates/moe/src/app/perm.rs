//! Persistent permission rules (card #66): stored in the database settings, applied to every
//! permission request before the user sees it, and created from the permission card.

use std::path::Path;

use gpui::Context;
use moe_core::Item;
use moe_core::permrules::{PermRule, Verdict, auto_verdict, rule_from_request};
use moe_i18n::I18n;

use crate::session::Session;
use super::*;

const KEY: &str = "perm_rules";

pub fn load_rules() -> Vec<PermRule> {
    let text = crate::store::with("load permission rules", |db| db.setting(KEY)).flatten();
    text.and_then(|t| serde_json::from_str(&t).map_err(|e| tracing::warn!(error = %e, "permission rules unreadable")).ok()).unwrap_or_default()
}

pub fn save_rules(rules: &[PermRule]) {
    let json = serde_json::to_string(rules).unwrap_or_else(|_| "[]".into());
    crate::store::with("save permission rules", |db| db.set_setting(KEY, &json));
}

/// Answers permission `idx` with the first option of `verdict`'s kind; returns the option's name.
fn answer_verdict(s: &mut Session, idx: usize, verdict: Verdict, note: impl FnOnce() -> String) -> bool {
    let client = s.client.clone();
    let Some(Item::Permission(p)) = s.t.items.get_mut(idx) else { return false };
    let (once, any) = if verdict == Verdict::Allow { ("allow_once", "allow") } else { ("reject_once", "reject") };
    let Some(o) = p.options.iter().find(|o| o.kind == once).or_else(|| p.options.iter().find(|o| o.kind.starts_with(any))) else { return false };
    if let Some(c) = client {
        c.respond(p.rpc_id.clone(), moe_acp::permission_selected(&o.id));
    }
    p.answer = Some(note());
    true
}

/// Answers permission `idx` from a matching rule, or from the session's "Always allow"; true when answered.
pub(super) fn rule_answer(s: &mut Session, idx: usize, rules: &[PermRule], project: &str, i: &I18n) -> bool {
    let cwd = s.cwd.display().to_string();
    let Some(Item::Permission(p)) = s.t.items.get(idx) else { return false };
    let Some(tool) = p.tool.as_deref().filter(|_| p.answer.is_none() && p.questions.is_empty()) else { return false };
    let Some((verdict, rule)) = auto_verdict(rules, project, &cwd, tool, p.target.as_deref(), p.session_always) else { return false };
    let rule = rule.cloned();
    tracing::info!(sid = s.id, rule = ?rule.as_ref().map(PermRule::label), ?verdict, "permission answered automatically");
    let note = || match (&rule, verdict) {
        (Some(r), Verdict::Allow) => i.ta("perm-by-rule-allow", &[("rule", r.label().into())]),
        (Some(r), Verdict::Deny) => i.ta("perm-by-rule-deny", &[("rule", r.label().into())]),
        (None, _) => i.t("perm-session-always"),
    };
    answer_verdict(s, idx, verdict, note)
}

impl Moe {
    /// "Always in this project" / "Never": stores the rule made from the request and answers it.
    pub fn answer_with_rule(&mut self, sid: u64, idx: usize, verdict: Verdict, cx: &mut Context<Self>) {
        let project = self.project_of(sid).map(|p| p.display().to_string()).unwrap_or_default();
        let key = if verdict == Verdict::Allow { "perm-by-rule-allow" } else { "perm-by-rule-deny" };
        let Some(s) = self.session_mut(sid) else { return };
        let Some(Item::Permission(p)) = s.t.items.get(idx) else { return };
        let (Some(tool), None) = (p.tool.clone(), &p.answer) else { return };
        // An argument tool without its argument would make a rule for the whole tool.
        if p.target.is_none() && moe_core::permrules::takes_argument(&tool) {
            return;
        }
        let rule = rule_from_request(verdict, &tool, p.target.as_deref(), &project, &s.cwd.display().to_string());
        let note = self.i18n.ta(key, &[("rule", rule.label().into())]);
        if let Some(s) = self.session_mut(sid) {
            answer_verdict(s, idx, verdict, || note);
        }
        if !self.perm_rules.contains(&rule) {
            self.perm_rules.push(rule);
            save_rules(&self.perm_rules);
        }
        cx.notify();
    }

    pub fn set_perm_rules(&mut self, rules: Vec<PermRule>, cx: &mut Context<Self>) {
        self.perm_rules = rules;
        save_rules(&self.perm_rules);
        cx.notify();
    }

    /// Display name of a rule's scope: the project folder, or `None` for global.
    pub fn scope_name(project: &str) -> String {
        Path::new(project).file_name().map_or_else(|| project.to_string(), |n| n.to_string_lossy().into_owned())
    }
}

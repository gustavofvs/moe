//! Agent migration across models and engines (ADR 0017, card #76).

use std::path::Path;

use gpui::Context;
use moe_acp::AgentKind;
use moe_core::Item;
use moe_core::migrate::{BatchScope, CardContext, SessionCandidate, build_handoff, select_batch};
use moe_plugins::wit_ui::{Button, Color, Notification, Progress};

use super::Moe;
use crate::store;
use crate::toast::APP;

/// Formats an engine + optional profile + optional model id for dividers and handoff headers.
fn engine_label(agent: AgentKind, profile_label: Option<&str>, model: Option<&str>, models: &[crate::session::ModelOpt]) -> String {
    let base = match profile_label {
        Some(pl) if !pl.is_empty() => format!("{} ({pl})", agent.name()),
        _ => agent.name().to_string(),
    };
    match model {
        Some(id) if !id.is_empty() && id != "default" => {
            let name = models.iter().find(|m| m.id == id).map_or(id, |m| m.name.as_str());
            format!("{base} · {name}")
        }
        _ => base,
    }
}

/// Short `git status --short --branch` snapshot for handoff context.
fn git_state_summary(dir: &Path) -> Option<String> {
    let out = std::process::Command::new("git").args(["status", "--short", "--branch"]).current_dir(dir).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Role instructions are separate from the short conversation handoff and must survive engine changes.
fn role_instructions(role: &str, transcript: &moe_core::Transcript) -> Option<String> {
    let kind = match role {
        "coordinator" => "orchestrator",
        "worker" | "reviewer" => "worker",
        "side" => "side",
        _ => return None,
    };
    transcript.items.iter().rev().find_map(|item| match item {
        Item::User { text, system: Some(k), .. } if k == kind => Some(text.clone()),
        _ => None,
    })
}

impl Moe {
    /// Migrates a single session to `(target_agent, target_model)` on the default profile.
    pub fn migrate_session(&mut self, sid: u64, target_agent: AgentKind, target_model: Option<String>, cx: &mut Context<Self>) {
        self.migrate_session_to_profile(sid, target_agent, None, target_model, cx);
    }

    /// Migrates a single session to `(target_agent, target_profile, target_model)` in place,
    /// preserving its transcript, worktree, branch, card lease, plan, and queued messages.
    pub fn migrate_session_to_profile(
        &mut self,
        sid: u64,
        target_agent: AgentKind,
        target_profile: Option<String>,
        target_model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let target_models = self.models_for(target_agent);
        let Some((old_agent, old_profile, old_model, old_models, was_running, cwd, card_id, role)) = self
            .sessions
            .iter()
            .find(|s| s.id == sid)
            .map(|s| (s.agent, s.profile_id.clone(), s.model.clone(), s.models.clone(), s.running, s.cwd.clone(), s.card_id, s.role.clone()))
        else {
            return;
        };

        let same_engine = old_agent == target_agent;
        let same_profile = old_profile == target_profile;
        let same_model = target_model.as_deref().is_none_or(|m| old_model.as_deref() == Some(m));
        if same_engine && same_profile && same_model {
            return;
        }

        let old_prof_lbl = self.profile_label(old_agent, old_profile.as_deref());
        let new_prof_lbl = self.profile_label(target_agent, target_profile.as_deref());
        let from_label = engine_label(old_agent, old_prof_lbl.as_deref(), old_model.as_deref(), &old_models);
        let to_label = engine_label(target_agent, new_prof_lbl.as_deref(), target_model.as_deref(), &target_models);

        // If this is a project's orchestrator, keep its saved preference in sync.
        if role == "coordinator" {
            crate::orchestra::set_project_pick(&cwd, "orch_agent", Some(target_agent.code()));
            crate::orchestra::set_project_pick(&cwd, "orch_model", target_model.as_deref());
        }

        // Same engine AND same profile, and engine supports live model switch: just switch model.
        if same_engine && same_profile && matches!(old_agent, AgentKind::Claude | AgentKind::Codex) {
            if let Some(s) = self.session_mut(sid) {
                s.model = target_model;
                s.t.items.push(Item::Migrated { from: from_label.clone(), to: to_label.clone() });
            }
            tracing::info!(sid, %from_label, %to_label, "session switched model in place");
            self.save(sid);
            self.board_changed(cx);
            cx.notify();
            return;
        }

        // Cross-engine or cross-account profile: stop old process safely first so two agents
        // never touch the same worktree concurrently, and clear resume id (scoped per config dir).
        if was_running {
            self.cancel_turn(sid, cx);
        }
        let card_ctx = card_id
            .and_then(|cid| store::with("card", |db| db.card(cid)))
            .map(|c| CardContext { id: c.id, title: c.title, spec: c.spec, note: c.note, branch: c.branch });
        let git_summary = git_state_summary(&cwd);

        let instructions = if role == "coordinator" {
            let board = crate::orchestra::cards_json(&Self::board_cards(&cwd), &self.sessions);
            Some(crate::orchestra::coordinator_prompt(&cwd, &board))
        } else {
            self.sessions.iter().find(|s| s.id == sid).and_then(|s| role_instructions(&role, &s.t))
        };

        let handoff = {
            let Some(s) = self.session_mut(sid) else { return };
            let was_active = was_running || !s.queued.is_empty();
            crate::app::stop_agent(s);
            s.client = None;
            s.acp_id = None;
            s.running = false;
            s.connecting = false;
            s.t.resume = None;
            s.preamble = instructions;
            let h = build_handoff(&s.t, &from_label, &to_label, git_summary.as_deref(), card_ctx.as_ref(), was_active);
            s.agent = target_agent;
            s.profile_id = target_profile;
            s.models = target_models;
            s.model = target_model;
            s.effort = None;
            // Clear the previous engine's context window stats until the new engine reports its own.
            s.t.context = None;
            s.t.usage.ctx_used = 0;
            s.t.usage.ctx_size = 0;
            s.t.items.push(Item::Migrated { from: from_label.clone(), to: to_label.clone() });
            h
        };
        tracing::info!(sid, %from_label, %to_label, "session migrated with handoff");
        self.save(sid);
        self.send_system(sid, handoff, "migrate", cx);
        self.board_changed(cx);
        cx.notify();
    }

    /// Migrates all sessions matching `scope` to `(target_agent, target_model)`.
    pub fn migrate_batch(&mut self, scope: BatchScope, target_agent: AgentKind, target_model: Option<String>, cx: &mut Context<Self>) {
        let candidates: Vec<SessionCandidate> = self
            .sessions
            .iter()
            .map(|s| SessionCandidate {
                id: s.id,
                project: self.project_of(s.id).unwrap_or_else(|| s.cwd.clone()).display().to_string(),
                role: s.role.clone(),
                agent: s.agent.code().to_string(),
                model: s.model.clone(),
                archived: s.archived,
                running: s.running || s.connecting,
            })
            .collect();
        let ids = select_batch(&candidates, &scope, target_agent.code(), target_model.as_deref());
        tracing::info!(count = ids.len(), ?scope, target = target_agent.code(), "batch migrating sessions");
        for id in ids {
            self.migrate_session(id, target_agent, target_model.clone(), cx);
        }
    }

    /// Suggests migrating non-archived sessions of `(from_agent, from_profile)` when a quota
    /// limit is hit. Prefers another signed-in profile of the same engine with available quota
    /// before falling back to an alternate installed engine (ADR 0018).
    pub fn suggest_quota_migration_from(&mut self, from_agent: AgentKind, from_profile: Option<&str>, cx: &mut Context<Self>) {
        let count = self
            .sessions
            .iter()
            .filter(|s| !s.archived && s.role != "side" && s.agent == from_agent && s.profile_id.as_deref() == from_profile)
            .count();
        if count == 0 {
            return;
        }

        // 1. Prefer another signed-in profile of the same engine that is not near its limit.
        let mut alt_same_engine: Option<(Option<String>, String)> = None;
        if from_profile.is_some()
            && crate::accounts::agent_account_in(from_agent, None).is_some()
            && self.limits_for(from_agent, None).is_none_or(|l| !l.near_limit())
        {
            alt_same_engine = Some((None, format!("{} ({})", from_agent.name(), self.i18n.t("set-account-default"))));
        }
        if alt_same_engine.is_none() {
            for prof in &self.agent_profiles {
                if prof.agent_kind() != Some(from_agent) || from_profile == Some(prof.id.as_str()) {
                    continue;
                }
                if crate::accounts::agent_account_in(from_agent, Some(&prof.config_dir)).is_some()
                    && self.limits_for(from_agent, Some(&prof.id)).is_none_or(|l| !l.near_limit())
                {
                    alt_same_engine = Some((Some(prof.id.clone()), format!("{} · {}", from_agent.name(), prof.label)));
                    break;
                }
            }
        }

        if let Some((to_profile, to_name)) = alt_same_engine {
            let from_name = match self.profile_label(from_agent, from_profile) {
                Some(lbl) => format!("{} · {lbl}", from_agent.name()),
                None => from_agent.name().to_string(),
            };
            let title = self.i18n.ta("migrate-quota-title", &[("agent", from_name.into())]);
            let body = self.i18n.ta("migrate-quota-body", &[("n", (count as i64).into()), ("to", to_name.clone().into())]);
            let btn = self.i18n.ta("migrate-quota-btn", &[("to", to_name.into())]);
            let fp = from_profile.unwrap_or("_");
            let tp = to_profile.as_deref().unwrap_or("_");
            let action = format!("migrate-profile:{}:{fp}:{tp}", from_agent.code());
            self.notify(
                &format!("quota-{}-{fp}", from_agent.code()),
                Notification {
                    title,
                    body: Some(body),
                    color: Color::Amber,
                    progress: Progress::None,
                    sticky: true,
                    buttons: vec![Button { label: btn, action }],
                },
            );
            cx.notify();
            return;
        }

        // 2. Fallback: pick the first installed alternate engine (Codex preferred when leaving Claude).
        let target = match from_agent {
            AgentKind::Claude => [AgentKind::Codex, AgentKind::Agy],
            AgentKind::Codex => [AgentKind::Claude, AgentKind::Agy],
            AgentKind::Agy => [AgentKind::Codex, AgentKind::Claude],
        }
        .into_iter()
        .find(|a| {
            let bin = match a {
                AgentKind::Claude => "claude",
                AgentKind::Codex => "codex",
                AgentKind::Agy => "agy",
            };
            moe_acp::which(bin).is_some()
        });
        let Some(target) = target else { return };

        let title = self.i18n.ta("migrate-quota-title", &[("agent", from_agent.name().into())]);
        let body = self.i18n.ta("migrate-quota-body", &[("n", (count as i64).into()), ("to", target.name().into())]);
        let btn = self.i18n.ta("migrate-quota-btn", &[("to", target.name().into())]);
        let action = format!("migrate:{}:{}", from_agent.code(), target.code());
        self.notify(
            &format!("quota-{}", from_agent.code()),
            Notification {
                title,
                body: Some(body),
                color: Color::Amber,
                progress: Progress::None,
                sticky: true,
                buttons: vec![Button { label: btn, action }],
            },
        );
        cx.notify();
    }

    /// Handles clicks on buttons inside Moe's own app toasts (`plugin == APP`).
    pub(crate) fn app_toast_action(&mut self, toast_id: &str, action: &str, cx: &mut Context<Self>) {
        self.toasts.dismiss(APP, toast_id);
        if let Some(rest) = action.strip_prefix("migrate-profile:") {
            let parts: Vec<&str> = rest.split(':').collect();
            if parts.len() == 3
                && let Some(agent) = AgentKind::from_code(parts[0])
            {
                let from_p = (parts[1] != "_").then(|| parts[1].to_string());
                let to_p = (parts[2] != "_").then(|| parts[2].to_string());
                let ids: Vec<(u64, Option<String>)> = self
                    .sessions
                    .iter()
                    .filter(|s| !s.archived && s.role != "side" && s.agent == agent && s.profile_id == from_p)
                    .map(|s| (s.id, s.model.clone()))
                    .collect();
                for (id, model) in ids {
                    self.migrate_session_to_profile(id, agent, to_p.clone(), model, cx);
                }
            }
        } else if let Some(rest) = action.strip_prefix("migrate:")
            && let Some((from_code, to_code)) = rest.split_once(':')
            && let Some(target) = AgentKind::from_code(to_code)
        {
            let target_model = self.models_for(target).into_iter().next().map(|m| m.id);
            self.migrate_batch(BatchScope::EngineSessions { from_agent: from_code.to_string() }, target, target_model, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_restores_role_instructions_separately_from_recent_chat() {
        let mut t = moe_core::Transcript::default();
        t.items.push(Item::User { text: "orchestrator rules".into(), images: vec![], at: 0, system: Some("orchestrator".into()) });
        t.items.push(Item::User { text: "worker contract".into(), images: vec![], at: 0, system: Some("worker".into()) });
        t.items.push(Item::User { text: "recent handoff".into(), images: vec![], at: 0, system: Some("migrate".into()) });
        assert_eq!(role_instructions("coordinator", &t).as_deref(), Some("orchestrator rules"));
        assert_eq!(role_instructions("worker", &t).as_deref(), Some("worker contract"));
        assert_eq!(role_instructions("reviewer", &t).as_deref(), Some("worker contract"));
        assert!(role_instructions("chat", &t).is_none());
    }
}

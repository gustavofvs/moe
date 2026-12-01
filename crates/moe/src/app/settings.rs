
use gpui::{Context, Window};
use moe_acp::AgentKind;
use moe_core::{Item, Level};
use moe_i18n::{I18n, Lang};

use crate::settings::Settings;
use super::*;

impl Moe {
    pub fn save_settings(&self) {
        Settings {
            lang: Some(self.i18n.lang.code().into()),
            agent: Some(self.agent.code().into()),
            cwd: Some(self.cwd.clone()),
            level: Some(self.level.code().into()),
            projects: self.projects.clone(),
            plugins: self.plugin_overrides.clone(),
            plugin_approved: self.plugin_approved.clone(),
            thinking: Some(self.thinking_expanded),
            thinking_display: Some(self.thinking_display.clone()),
            perm_mode: Some(self.new_perm_mode.clone()),
            inspector: Some(self.inspector_open),
            sidebar: Some(self.sidebar_open),
            notifications: Some(self.notifications),
            names: self.project_names.clone(),
            icons: self.custom_icons.clone(),
            enhance_agent: self.enhance_agent.map(|a| a.code().into()),
            enhance_model: self.enhance_model.clone().filter(|v| !v.trim().is_empty()),
            enhance_instructions: (!self.enhance_instructions.trim().is_empty()).then(|| self.enhance_instructions.clone()),
        }
        .save();
    }

    pub fn set_enhance_agent(&mut self, agent: Option<AgentKind>, cx: &mut Context<Self>) {
        self.enhance_agent = agent;
        self.enhance_model = None;
        crate::enhance::clear_agent_cooldown(agent);
        self.save_settings();
        cx.notify();
    }

    pub fn set_enhance_model(&mut self, model: Option<String>, cx: &mut Context<Self>) {
        self.enhance_model = model.map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        crate::enhance::clear_agent_cooldown(self.enhance_agent);
        self.save_settings();
        cx.notify();
    }

    pub fn set_enhance_instructions(&mut self, text: String, cx: &mut Context<Self>) {
        self.enhance_instructions = text;
        self.save_settings();
        cx.notify();
    }

    /// Keeps the computer awake while Moe runs, like Claude's toggle.
    pub fn toggle_keep_awake(&mut self, cx: &mut Context<Self>) {
        match self.keep_awake.take() {
            Some(_) => {
                tracing::info!("keep awake off");
            }
            None => match crate::platform::KeepAwake::start() {
                Ok(guard) => {
                    tracing::info!("keep awake on");
                    self.keep_awake = Some(guard);
                }
                Err(e) => tracing::warn!(error = %e, "keep awake failed"),
            },
        }
        cx.notify();
    }

    pub fn set_perm_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        tracing::info!(%mode, "permission mode");
        if let Some(s) = self.current.and_then(|id| self.sessions.iter_mut().find(|s| s.id == id)) {
            s.perm_mode.clone_from(&mode);
            s.choice_dirty = true;
            // Takes effect now, not on the next message: answer what is already waiting.
            let pending: Vec<usize> = s.t.items.iter().enumerate().filter_map(|(i, it)| matches!(it, Item::Permission(p) if p.answer.is_none()).then_some(i)).collect();
            for i in pending {
                auto_answer(s, i);
            }
        }
        self.new_perm_mode = mode;
        self.save_settings();
        cx.notify();
    }

    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.inspector_open = !self.inspector_open;
        self.inspector_anim += 1;
        self.save_settings();
        cx.notify();
    }

    /// Model/effort from the composer's picker: for the open session (sent with its next
    /// prompt) or for the next new one.
    pub fn set_choice(&mut self, model: Option<String>, effort: Option<String>, cx: &mut Context<Self>) {
        tracing::info!(?model, ?effort, "model picked");
        if let Some(s) = self.current.and_then(|id| self.sessions.iter_mut().find(|s| s.id == id)) {
            // Efforts depend on the model: drop one the new model does not offer.
            let keep = effort.filter(|e| model.as_ref().or(s.model.as_ref()).and_then(|m| s.models.iter().find(|x| &x.id == m)).is_none_or(|m| m.efforts.contains(e)));
            s.model = model;
            s.effort = keep;
            s.choice_dirty = true;
        } else {
            self.new_model = model;
            self.new_effort = effort;
        }
        cx.notify();
    }

    /// Settings (⌘,) as a dialog over the main window, like Claude's.
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::{ParentElement as _, Styled as _};
        use gpui_component::WindowExt as _;
        if window.has_active_dialog(cx) {
            return;
        }
        let main = cx.entity();
        let view = cx.new(|cx| crate::settings_window::SettingsWindow::new(main, window.window_handle(), cx));
        tracing::info!("settings opened");
        let bg = crate::theme::Pal::of(cx).content;
        // Solid + full-bleed (p_0 + overflow_hidden, no top title bar) so the Settings sidebar runs
        // edge-to-edge top-to-bottom like macOS System Settings; the × close button stays top-right.
        window.open_dialog(cx, move |d, _, _| {
            d.bg(bg)
                .p_0()
                .overflow_hidden()
                .w(crate::theme::z(820.))
                .child(gpui::div().h(crate::theme::z(580.)).child(view.clone()))
        });
    }

    pub fn toggle_lang(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_lang(self.i18n.lang.toggle(), window, cx);
    }

    pub fn set_lang(&mut self, lang: Lang, _window: &mut Window, cx: &mut Context<Self>) {
        self.i18n = I18n::new(lang);
        self.plugins.set_lang(lang.code());
        cx.set_menus(crate::menus(&self.i18n));
        self.save_settings();
        cx.notify();
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        self.sidebar_anim += 1;
        self.save_settings();
        cx.notify();
    }

    pub fn set_level(&mut self, level: Level, cx: &mut Context<Self>) {
        self.level = level;
        if let Some(id) = self.current
            && let Some(s) = self.session_mut(id)
        {
            s.level = level;
        }
        self.save_settings();
        cx.notify();
    }

    pub fn set_agent(&mut self, agent: AgentKind, cx: &mut Context<Self>) {
        self.agent = agent;
        let models = self.models_for(agent);
        // Also switch an unstarted current session so picking an engine before turn 1 works live.
        if let Some(id) = self.current
            && let Some(s) = self.session_mut(id)
            && s.client.is_none()
            && s.acp_id.is_none()
            && !s.running
            && s.t.usage.turns == 0
        {
            s.agent = agent;
            s.models = models;
            s.model = None;
            s.effort = None;
            self.save(id);
        }
        self.save_settings();
        cx.notify();
    }
}

//! The few choices worth remembering between launches, as one JSON value in the
//! database's settings table (imported once from the old settings.json).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

#[derive(Default)]
pub struct Settings {
    pub lang: Option<String>,
    pub agent: Option<String>,
    pub cwd: Option<PathBuf>,
    pub level: Option<String>,
    /// Project folders shown in the sidebar, in order.
    pub projects: Vec<PathBuf>,
    /// Plugin name → enabled, over each plugin's default.
    pub plugins: BTreeMap<String, bool>,
    /// Plugin name → the permissions the user approved when enabling it (user plugins only run when they still match).
    pub plugin_approved: BTreeMap<String, Vec<String>>,
    pub thinking: Option<bool>,
    pub thinking_display: Option<String>,
    /// Permission mode new sessions start in (the last one picked).
    pub perm_mode: Option<String>,
    pub inspector: Option<bool>,
    pub sidebar: Option<bool>,
    /// macOS notifications and the Dock badge (on unless turned off).
    pub notifications: Option<bool>,
    /// Display names and icons the user gave projects, by folder.
    pub names: BTreeMap<String, String>,
    pub icons: BTreeMap<String, String>,
    /// Prompt Enhancer preferences: optional engine override, model override, and custom instructions.
    pub enhance_agent: Option<String>,
    pub enhance_model: Option<String>,
    pub enhance_instructions: Option<String>,
}

pub fn data_dir() -> PathBuf {
    moe_db::data_dir()
}

impl Settings {
    pub fn load() -> Self {
        let text = crate::store::with("load settings", |db| db.setting("app")).flatten().or_else(|| {
            let old = std::fs::read_to_string(data_dir().join("settings.json")).ok()?;
            tracing::info!("settings imported from settings.json");
            Some(old)
        });
        let Some(text) = text else { return Settings::default() };
        let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "settings unreadable; using defaults");
            Value::Null
        });
        let s = |k: &str| v[k].as_str().map(str::to_string);
        let mut projects: Vec<PathBuf> = v["projects"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(PathBuf::from).filter(|p| p.is_dir()).collect()).unwrap_or_default();
        // Workers' worktrees that older versions saved as projects by mistake.
        projects.retain(|p| {
            let worker = crate::orchestra::is_worker_worktree(p);
            if worker {
                tracing::info!(project = %p.display(), "worker worktree dropped from the projects");
            }
            !worker
        });
        let map = |k: &str| -> BTreeMap<String, String> { v[k].as_object().map(|o| o.iter().filter_map(|(k, x)| x.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default() };
        let plugins = v["plugins"].as_object().map(|o| o.iter().filter_map(|(k, x)| x.as_bool().map(|b| (k.clone(), b))).collect()).unwrap_or_default();
        let plugin_approved = v["plugin_approved"].as_object().map(|o| o.iter().map(|(k, x)| (k.clone(), x.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default())).collect()).unwrap_or_default();
        Settings {
            lang: s("lang"),
            agent: s("agent"),
            cwd: s("cwd").map(PathBuf::from),
            level: s("level"),
            projects,
            plugins,
            plugin_approved,
            thinking: v["thinking"].as_bool(),
            thinking_display: s("thinking_display"),
            perm_mode: s("perm_mode"),
            inspector: v["inspector"].as_bool(),
            sidebar: v["sidebar"].as_bool(),
            notifications: v["notifications"].as_bool(),
            names: map("names"),
            icons: map("icons"),
            enhance_agent: s("enhance_agent"),
            enhance_model: s("enhance_model"),
            enhance_instructions: s("enhance_instructions"),
        }
    }

    pub fn save(&self) {
        let v = json!({
            "lang": self.lang, "agent": self.agent, "cwd": self.cwd, "level": self.level, "projects": self.projects, "plugins": self.plugins, "plugin_approved": self.plugin_approved,
            "thinking": self.thinking, "thinking_display": self.thinking_display, "perm_mode": self.perm_mode, "inspector": self.inspector, "sidebar": self.sidebar, "notifications": self.notifications, "names": self.names, "icons": self.icons,
            "enhance_agent": self.enhance_agent, "enhance_model": self.enhance_model, "enhance_instructions": self.enhance_instructions,
        });
        crate::store::with("save settings", |db| db.set_setting("app", &v.to_string()));
    }
}

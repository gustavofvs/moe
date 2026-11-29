//! The few choices worth remembering between launches.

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
    pub thinking: Option<bool>,
    pub thinking_display: Option<String>,
    /// Permission mode new sessions start in (the last one picked).
    pub perm_mode: Option<String>,
    pub inspector: Option<bool>,
    pub sidebar: Option<bool>,
    /// Session keys in the order the user dragged them to in the sidebar.
    pub order: Vec<String>,
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Library/Application Support/Moe")
}

fn path() -> PathBuf {
    data_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        let Ok(text) = std::fs::read_to_string(path()) else { return Settings::default() };
        let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "settings.json unreadable; using defaults");
            Value::Null
        });
        let s = |k: &str| v[k].as_str().map(str::to_string);
        let projects = v["projects"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(PathBuf::from).filter(|p| p.is_dir()).collect()).unwrap_or_default();
        let plugins = v["plugins"].as_object().map(|o| o.iter().filter_map(|(k, x)| x.as_bool().map(|b| (k.clone(), b))).collect()).unwrap_or_default();
        let order = v["order"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        Settings {
            lang: s("lang"),
            agent: s("agent"),
            cwd: s("cwd").map(PathBuf::from),
            level: s("level"),
            projects,
            plugins,
            thinking: v["thinking"].as_bool(),
            thinking_display: s("thinking_display"),
            perm_mode: s("perm_mode"),
            inspector: v["inspector"].as_bool(),
            sidebar: v["sidebar"].as_bool(),
            order,
        }
    }

    pub fn save(&self) {
        let v = json!({"lang": self.lang, "agent": self.agent, "cwd": self.cwd, "level": self.level, "projects": self.projects, "plugins": self.plugins, "thinking": self.thinking, "thinking_display": self.thinking_display, "perm_mode": self.perm_mode, "inspector": self.inspector, "sidebar": self.sidebar, "order": self.order});
        let r = std::fs::create_dir_all(data_dir()).and_then(|()| std::fs::write(path(), serde_json::to_vec_pretty(&v).unwrap_or_default()));
        if let Err(e) = r {
            tracing::warn!(error = %e, "settings not saved");
        }
    }
}

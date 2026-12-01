//! Moe's plugin API: WebAssembly components against \`wit/moe-plugin.wit\` (world \`plugin\`),
//! run by wasmtime in a sandbox.
//!
//! A plugin folder holds \`plugin.json\` and \`plugin.wasm\` (a component; the bundled ones are
//! written in TypeScript and built with \`jco componentize\`, see plugins/). The component
//! gets an empty WASI (no preopened dirs, no env, no sockets) plus the \`host\` interface,
//! where every call checks a permission declared in plugin.json:
//!
//! | host call | permission |
//! |---|---|
//! | \`log\`, \`i18n.*\`, \`lang\`, \`home\` | always |
//! | \`set-band\`, \`set-panel\`, \`set-view\`, \`open-view\` | \`ui\` |
//! | \`send\`, \`copy\` | \`send\`, \`copy\` |
//! | \`read-text\`, \`exists\` | \`read:<path prefix>\` |
//! | \`open\` | \`open:<path prefix>\` |
//! | \`register-mcp\`, \`call-mcp\` | \`mcp:<command prefix>\` |
//! | \`exec.run\` | \`exec:<command prefix>\` (absolute path; no shell, 120 s, 1 MB per stream) |
//! | \`board.*\` and the \`card-moved\` event | \`board\` |

mod exec;
mod i18n;
mod mcp;
mod platform;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Cache, CacheConfig, Config, Engine, Store, UpdateDeadline};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

mod bindings {
    wasmtime::component::bindgen!({ path: "../../wit", world: "plugin" });
}

/// The WIT types (\`Band\`, \`Panel\`, \`Session\`, \`Event\`, …) as Rust structs.
/// The WIT types (`Event`, `Session`, …) as Rust structs.
pub use bindings::moe::plugin::types as wit;
/// UI the plugins draw (`Band`, `Panel`, …).
pub use bindings::moe::plugin::ui as wit_ui;

#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("plugin manifest: {0}")]
    Manifest(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Why a `board` call failed; plugins see its text.
#[derive(Debug, thiserror::Error)]
enum BoardError {
    #[error("{0}")]
    Db(#[from] moe_db::DbError),
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("card {0} not found")]
    NoCard(i64),
    #[error("card {card} already has external id {external}")]
    Linked { card: i64, external: String },
}

pub type Result<T, E = PluginError> = std::result::Result<T, E>;

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub description: String,
    pub permissions: Vec<String>,
    /// Seconds between \`tick\` events; 0 = none.
    pub every: u64,
    /// The plugin API it was written for ("^0.1"); None = the host's current MAJOR.
    pub api: Option<String>,
    pub builtin: bool,
    pub dir: Option<PathBuf>,
    pub enabled: bool,
    /// Load error, if it failed.
    pub error: Option<String>,
}

/// Something a plugin asked the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Send { session: u64, text: String },
    Copy(String),
    Open(String),
    OpenView { plugin: String, id: String },
}

/// A notification change from a plugin, or from the app itself (plugin "Moe").
#[derive(Clone, Debug)]
pub enum NoteOp {
    Set { plugin: String, id: String, n: wit_ui::Notification },
    Dismiss { plugin: String, id: String },
}

/// What plugins currently show and contribute. The UI reads it every frame.
#[derive(Default)]
pub struct Shared {
    /// (plugin, id) → band.
    pub bands: BTreeMap<(String, String), wit_ui::Band>,
    /// (plugin, id) → panel.
    pub panels: BTreeMap<(String, String), wit_ui::Panel>,
    /// (plugin, id) → dedicated side-pane view.
    pub views: BTreeMap<(String, String), wit_ui::View>,
    /// (plugin, server).
    pub mcp: Vec<(String, bindings::moe::plugin::mcp::Server)>,
    pub outbox: Vec<Command>,
    /// Notification changes the app has not applied to its toast stack yet.
    pub notes: Vec<NoteOp>,
    pub lang: String,
    /// Bumped on every UI change, so the app repaints only when needed.
    pub version: u64,
    /// Every plugin found, with load errors; filled as they load.
    pub plugins: Vec<Manifest>,
    /// Name of the plugin being loaded right now (startup screen).
    pub loading: Option<String>,
    /// Plugins currently initializing (`load`) or handling an event/action (shown with a spinner).
    pub busy: HashSet<String>,
    /// All plugins are instantiated (or failed); slow `load` work continues asynchronously per plugin.
    pub ready: bool,
}

enum Msg {
    Emit { event: Arc<wit::Event>, only: Option<String> },
    Stop,
}

enum PluginMsg {
    Emit(Arc<wit::Event>),
    Stop,
}

pub struct Host {
    tx: mpsc::Sender<Msg>,
    pub shared: Arc<Mutex<Shared>>,
}

fn home() -> PathBuf {
    moe_db::home_dir()
}

/// The real path (symlinks resolved); for a file that does not exist yet, its real parent + name.
fn canon(p: &str) -> Option<String> {
    let p = Path::new(p);
    let real = match std::fs::canonicalize(p) {
        Ok(r) => r,
        Err(_) => std::fs::canonicalize(p.parent()?).ok()?.join(p.file_name()?),
    };
    Some(real.display().to_string())
}

fn expand(p: &str) -> String {
    p.strip_prefix("~/")
        .or_else(|| p.strip_prefix("~\\"))
        .map_or_else(|| p.to_string(), |rest| home().join(rest).display().to_string())
}

/// Where user plugins live.
pub fn plugins_dir() -> PathBuf {
    moe_db::data_dir().join("plugins")
}

fn parse_manifest(text: &str, builtin: bool, dir: Option<PathBuf>) -> serde_json::Result<Manifest> {
    let v: serde_json::Value = serde_json::from_str(text)?;
    Ok(Manifest {
        name: v["name"].as_str().unwrap_or("unnamed").to_string(),
        version: v["version"].as_str().unwrap_or("0.0.0").to_string(),
        description: v["description"].as_str().unwrap_or_default().to_string(),
        permissions: v["permissions"].as_array().map(|a| a.iter().filter_map(serde_json::Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
        every: v["every"].as_u64().unwrap_or(0),
        api: v["api"].as_str().map(str::to_string),
        builtin,
        dir,
        // User plugins are untrusted: they start off until the user approves their permissions.
        enabled: builtin && v["enabled_by_default"].as_bool().unwrap_or(true),
        error: None,
    })
}

/// The plugin API this host implements: the WIT package version (a test keeps them equal).
pub const HOST_API: &str = "0.1.0";

/// Whether a plugin written for `required` ("^0.1", "0.1.2", "1") can run on `host` ("0.1.0"):
/// same MAJOR and a MINOR no higher than the host's (ADR 0016). A patch part is ignored.
pub fn api_compatible(required: &str, host: &str) -> std::result::Result<(), String> {
    let part = |s: &str| -> Option<Vec<u64>> {
        let v: Vec<u64> = s.trim().trim_start_matches(['^', '~', '=']).split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
        (1..=3).contains(&v.len()).then_some(v)
    };
    let (Some(r), Some(h)) = (part(required), part(host)) else { return Err(format!("plugin API \"{required}\" is not a version like ^0.1")) };
    let (rm, rn, hm, hn) = (r[0], r.get(1).copied().unwrap_or(0), h[0], h.get(1).copied().unwrap_or(0));
    if rm != hm {
        Err(format!("needs plugin API {required}, but this Moe provides {host}: a different major version"))
    } else if rn > hn {
        Err(format!("needs plugin API {required}, but this Moe provides {host}: update Moe"))
    } else {
        Ok(())
    }
}

/// Whether a plugin runs: built-ins follow the user's override over their default; a user
/// plugin runs only when the user turned it on *and* approved exactly its current permissions.
fn resolve_enabled(m: &Manifest, on: Option<bool>, approved: Option<&Vec<String>>) -> bool {
    if m.builtin {
        return on.unwrap_or(m.enabled);
    }
    let sorted = |v: &[String]| {
        let mut v = v.to_vec();
        v.sort();
        v
    };
    on == Some(true) && approved.is_some_and(|a| sorted(a) == sorted(&m.permissions))
}

/// A URL starts with a scheme (`https://`); a file path that merely contains "://" is a path,
/// so it still gets canonicalized and can't escape its grant through a symlink.
fn is_url(s: &str) -> bool {
    s.split_once("://").is_some_and(|(scheme, _)| scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)))
}

/// Host-side caps per plugin (bands, panels, views, toasts) and the memory limit.
const MAX_KEYS: usize = 32;
const MAX_MEMORY: usize = 512 << 20;
/// Total epoch ticks (100 ms) that exec/mcp time may hand back to one event: 120 s.
const REFUND_CAP: u64 = 1200;

fn limits() -> wasmtime::StoreLimits {
    wasmtime::StoreLimitsBuilder::new().memory_size(MAX_MEMORY).table_elements(100_000).instances(16).tables(16).memories(16).build()
}

/// Per-plugin store data: permissions, the shared UI state, and an empty WASI.
struct State {
    name: String,
    perms: Vec<String>,
    shared: Arc<Mutex<Shared>>,
    wasi: WasiCtx,
    table: ResourceTable,
    /// Moe's database, opened on the first `board` call.
    db_path: PathBuf,
    db: Option<moe_db::Db>,
    /// Epoch ticks spent inside `exec.run` this event; handed back to the event's budget.
    exec_ticks: u64,
    /// How many more ticks this event may get back (resets at dispatch).
    refund_left: u64,
    limits: wasmtime::StoreLimits,
    /// Toast ids this plugin raised and has not dismissed.
    toasts: HashSet<String>,
    /// Fluent (`.ftl`) bundles for this plugin (from `locales/*.ftl` and `i18n.add-ftl`).
    i18n: i18n::PluginI18n,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

impl State {
    fn has(&self, p: &str) -> bool {
        self.perms.iter().any(|x| x == p)
    }

    /// `kind:<prefix>` grants any path (after ~ expansion) under that prefix, compared by path
    /// component, with symlinks resolved. A URL is granted when the prefix ends at a "/" boundary.
    fn grants(&self, kind: &str, path: &str) -> bool {
        let path = expand(path);
        // A prefix grant must not be escapable with "..".
        if Path::new(&path).components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            return false;
        }
        let url = kind == "open" && is_url(&path);
        let path = if url { path } else { match canon(&path) { Some(p) => p, None => return false } };
        self.perms.iter().filter_map(|p| p.strip_prefix(kind).and_then(|r| r.strip_prefix(':'))).any(|prefix| {
            let prefix = expand(prefix);
            if url {
                path.strip_prefix(&prefix).is_some_and(|rest| prefix.ends_with('/') || rest.is_empty() || rest.starts_with('/'))
            } else {
                canon(&prefix).is_some_and(|prefix| Path::new(&path).starts_with(prefix))
            }
        })
    }

    /// Hands exec/mcp wait time back to the event's epoch budget, up to the per-event cap.
    fn refund(&mut self, took: Duration) {
        let ticks = u64::try_from(took.as_millis() / 100).unwrap_or(u64::MAX).min(self.refund_left);
        self.refund_left -= ticks;
        self.exec_ticks += ticks;
    }

    fn deny(&self, call: &str, needs: &str) -> String {
        tracing::warn!(plugin = %self.name, call, needs, "plugin call denied: permission not declared");
        format!("permission denied: {call} needs \"{needs}\" in plugin.json")
    }

    /// The kanban database, for plugins with the `board` permission.
    fn board_db(&mut self, call: &str) -> std::result::Result<&moe_db::Db, String> {
        if !self.has("board") {
            return Err(self.deny(call, "board"));
        }
        if self.db.is_none() {
            let db = moe_db::Db::open(&self.db_path).map_err(|e| {
                tracing::error!(plugin = %self.name, error = %e, "board: cannot open the database");
                format!("board: {e}")
            })?;
            self.db = Some(db);
        }
        Ok(self.db.as_ref().expect("opened above"))
    }

    /// Runs a board call, logging why it failed.
    fn board<T>(&mut self, call: &str, f: impl FnOnce(&moe_db::Db, &Path) -> std::result::Result<T, BoardError>) -> std::result::Result<T, String> {
        let name = self.name.clone();
        let path = self.db_path.clone();
        let db = self.board_db(call)?;
        f(db, &path).map_err(|e| {
            tracing::warn!(plugin = %name, call, error = %e, "board call failed");
            e.to_string()
        })
    }

    fn ui(&self, call: &str, f: impl FnOnce(&mut Shared) -> std::result::Result<(), String>) -> std::result::Result<(), String> {
        if !self.has("ui") {
            return Err(self.deny(call, "ui"));
        }
        let mut sh = self.shared.lock().unwrap();
        f(&mut sh)?;
        sh.version += 1;
        Ok(())
    }

    /// Sets or removes `map[(self.name, id)]`; a new key past `MAX_KEYS` for this plugin is an error.
    fn put<V>(&self, map: impl FnOnce(&mut Shared) -> &mut BTreeMap<(String, String), V>, id: String, v: Option<V>) -> impl FnOnce(&mut Shared) -> std::result::Result<(), String> {
        let name = self.name.clone();
        move |sh| {
            let map = map(sh);
            let key = (name, id);
            match v {
                Some(v) => {
                    if !map.contains_key(&key) && map.keys().filter(|k| k.0 == key.0).count() >= MAX_KEYS {
                        return Err(format!("limit: at most {MAX_KEYS} entries per plugin"));
                    }
                    map.insert(key, v);
                }
                None => drop(map.remove(&key)),
            }
            Ok(())
        }
    }
}

use bindings::moe::plugin::{app, board as board_if, exec as exec_if, fs, i18n as i18n_if, log, mcp as mcp_if, types, ui};

fn wit_card(c: moe_db::Card) -> board_if::Card {
    board_if::Card { id: c.id, project: c.project, title: c.title, spec: c.spec, lane: c.lane, urgent: c.urgent, branch: c.branch, external_id: c.external_id, note: c.note }
}

impl board_if::Host for State {
    fn list_cards(&mut self, project: Option<String>) -> std::result::Result<Vec<board_if::Card>, String> {
        self.board("board.list", |db, _| Ok(db.cards(project.as_deref())?.into_iter().map(wit_card).collect()))
    }

    fn upsert(&mut self, c: board_if::NewCard) -> std::result::Result<i64, String> {
        let name = self.name.clone();
        self.board("board.upsert", |db, _| {
            let id = db.upsert_external(&moe_db::NewCard {
                project: c.project,
                title: c.title,
                spec: c.spec,
                lane: c.lane,
                urgent: c.urgent,
                external_id: c.external_id,
                note: c.note,
                budget_tokens: None,
            })?;
            tracing::info!(plugin = %name, id, "plugin upserted a card");
            Ok(id)
        })
    }

    fn link(&mut self, id: i64, external_id: String) -> std::result::Result<(), String> {
        let name = self.name.clone();
        self.board("board.link", |db, path| {
            let card = db.card(id).map_err(|e| match e {
                moe_db::DbError::NoCard(n) => BoardError::NoCard(n),
                e => e.into(),
            })?;
            if let Some(external) = card.external_id {
                return Err(BoardError::Linked { card: id, external });
            }
            // shortcut: moe-db has no setter for external_id, so this one write uses its own
            // connection; move it into moe-db (`Db::link_external`) when that crate is open.
            let conn = rusqlite::Connection::open(path)?;
            conn.busy_timeout(Duration::from_secs(5))?;
            conn.execute("UPDATE cards SET external_id = ?2 WHERE id = ?1 AND external_id IS NULL", rusqlite::params![id, external_id])?;
            db.log(id, "note", &format!("linked to {external_id}"))?;
            tracing::info!(plugin = %name, id, external_id, "plugin linked a card");
            Ok(())
        })
    }

    fn move_to(&mut self, id: i64, lane: String, note: Option<String>) -> std::result::Result<board_if::Card, String> {
        let name = self.name.clone();
        self.board("board.move-to", |db, _| {
            let card = db.move_card(id, &lane, None, note.as_deref())?;
            tracing::info!(plugin = %name, id, lane, "plugin moved a card");
            Ok(wit_card(card))
        })
    }
}

impl types::Host for State {}

impl log::Host for State {
    fn write(&mut self, level: log::Level, message: String) {
        match level {
            log::Level::Error => tracing::error!(plugin = %self.name, "{message}"),
            log::Level::Warn => tracing::warn!(plugin = %self.name, "{message}"),
            log::Level::Debug => tracing::debug!(plugin = %self.name, "{message}"),
            log::Level::Info => tracing::info!(plugin = %self.name, "{message}"),
        }
    }
}

impl i18n_if::Host for State {
    fn add_ftl(&mut self, lang: String, source: String) -> std::result::Result<(), String> {
        self.i18n.add_ftl(&lang, &source)
    }

    fn t(&mut self, id: String, args: Vec<i18n_if::Arg>) -> String {
        let lang = self.shared.lock().unwrap().lang.clone();
        self.i18n.format(&lang, &id, &args)
    }

    fn has(&mut self, id: String) -> bool {
        let lang = self.shared.lock().unwrap().lang.clone();
        self.i18n.has(&lang, &id)
    }
}

impl app::Host for State {
    fn lang(&mut self) -> String {
        self.shared.lock().unwrap().lang.clone()
    }

    fn home(&mut self) -> String {
        home().display().to_string()
    }

    fn send(&mut self, session: u64, text: String) -> std::result::Result<(), String> {
        if !self.has("send") {
            return Err(self.deny("app.send", "send"));
        }
        self.shared.lock().unwrap().outbox.push(Command::Send { session, text });
        Ok(())
    }

    fn copy(&mut self, text: String) -> std::result::Result<(), String> {
        if !self.has("copy") {
            return Err(self.deny("app.copy", "copy"));
        }
        self.shared.lock().unwrap().outbox.push(Command::Copy(text));
        Ok(())
    }

    fn open(&mut self, path: String) -> std::result::Result<(), String> {
        let path = expand(&path);
        if !self.grants("open", &path) {
            return Err(self.deny("app.open", &format!("open:{path}")));
        }
        self.shared.lock().unwrap().outbox.push(Command::Open(path));
        Ok(())
    }
}

impl ui::Host for State {
    fn set_band(&mut self, id: String, band: Option<ui::Band>) -> std::result::Result<(), String> {
        let put = self.put(|sh| &mut sh.bands, id, band);
        self.ui("ui.set-band", put)
    }

    fn notify(&mut self, id: String, n: ui::Notification) -> std::result::Result<(), String> {
        let plugin = self.name.clone();
        if !self.toasts.contains(&id) && self.toasts.len() >= MAX_KEYS {
            return Err(format!("limit: at most {MAX_KEYS} toasts per plugin"));
        }
        // shortcut: ids of toasts that expire on their own stay counted until dismissed; fine while plugins reuse a few ids.
        self.ui("ui.notify", |sh| {
            sh.notes.push(NoteOp::Set { plugin, id: id.clone(), n });
            Ok(())
        })?;
        self.toasts.insert(id);
        Ok(())
    }

    fn dismiss(&mut self, id: String) -> std::result::Result<(), String> {
        let plugin = self.name.clone();
        self.toasts.remove(&id);
        self.ui("ui.dismiss", |sh| {
            sh.notes.push(NoteOp::Dismiss { plugin, id });
            Ok(())
        })
    }

    fn set_panel(&mut self, id: String, panel: Option<ui::Panel>) -> std::result::Result<(), String> {
        let put = self.put(|sh| &mut sh.panels, id, panel);
        self.ui("ui.set-panel", put)
    }

    fn set_view(&mut self, id: String, view: Option<ui::View>) -> std::result::Result<(), String> {
        let put = self.put(|sh| &mut sh.views, id, view);
        self.ui("ui.set-view", put)
    }

    fn open_view(&mut self, id: String) -> std::result::Result<(), String> {
        let plugin = self.name.clone();
        self.ui("ui.open-view", |sh| {
            sh.outbox.push(Command::OpenView { plugin, id });
            Ok(())
        })
    }
}

impl fs::Host for State {
    fn read_text(&mut self, path: String) -> std::result::Result<Option<String>, String> {
        let path = expand(&path);
        if !self.grants("read", &path) {
            return Err(self.deny("fs.read-text", &format!("read:{path}")));
        }
        Ok(std::fs::read_to_string(&path).ok())
    }

    fn exists(&mut self, path: String) -> std::result::Result<bool, String> {
        let path = expand(&path);
        if !self.grants("read", &path) {
            return Err(self.deny("fs.exists", &format!("read:{path}")));
        }
        Ok(Path::new(&path).exists())
    }
}

impl mcp_if::Host for State {
    fn register(&mut self, server: mcp_if::Server) -> std::result::Result<(), String> {
        let command = expand(&server.command);
        if !self.grants("mcp", &command) {
            return Err(self.deny("mcp.register", &format!("mcp:{command}")));
        }
        tracing::info!(plugin = %self.name, server = %server.name, "plugin registered an MCP server");
        let mut sh = self.shared.lock().unwrap();
        sh.mcp.retain(|(p, s)| !(p == &self.name && s.name == server.name));
        sh.mcp.push((self.name.clone(), mcp_if::Server { command, ..server }));
        Ok(())
    }

    fn call(&mut self, command: String, args: Vec<String>, tool: String, arguments_json: String) -> std::result::Result<String, String> {
        let command = expand(&command);
        if !self.grants("mcp", &command) {
            return Err(self.deny("mcp.call", &format!("mcp:{command}")));
        }
        let arguments: serde_json::Value = serde_json::from_str(&arguments_json).map_err(|e| format!("arguments-json: {e}"))?;
        let start = Instant::now();
        let out = mcp::call(&command, &args, &tool, &arguments);
        self.refund(start.elapsed());
        out
    }
}

impl exec_if::Host for State {
    fn run(&mut self, command: String, args: Vec<String>, cwd: Option<String>) -> std::result::Result<exec_if::Output, String> {
        let command = expand(&command);
        // Exact paths only: "exec:~/.cargo/bin/mytool" must not grant ".../mytool-other" or a PATH lookup.
        let cmd_path = Path::new(&command);
        let granted = cmd_path.is_absolute()
            && !cmd_path.components().any(|c| matches!(c, std::path::Component::ParentDir))
            && self.perms.iter().filter_map(|p| p.strip_prefix("exec:")).map(expand).any(|pre| {
                let pre_path = Path::new(&pre);
                cmd_path == pre_path || cmd_path.starts_with(pre_path)
            });
        if !granted {
            return Err(self.deny("exec.run", &format!("exec:{command}")));
        }
        let cwd = cwd.map_or_else(home, |c| PathBuf::from(expand(&c)));
        let start = Instant::now();
        let out = exec::run(&command, &args, &cwd);
        let took = start.elapsed();
        self.refund(took);
        match &out {
            Ok(o) => tracing::info!(plugin = %self.name, %command, ?args, code = o.code, ms = took.as_millis(), "plugin exec"),
            Err(e) => tracing::warn!(plugin = %self.name, %command, ?args, error = %e, ms = took.as_millis(), "plugin exec failed"),
        }
        out
    }
}

struct Live {
    m: Manifest,
    store: Store<State>,
    plugin: bindings::Plugin,
    /// Seconds (since the thread started) of the next `tick`.
    next: u64,
    /// Epoch ticks one event may run.
    budget: u64,
    /// Trapped: wasmtime poisons the store, so it never runs again.
    dead: bool,
}

struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn engine() -> wasmtime::Result<Engine> {
    let mut c = Config::new();
    c.wasm_component_model(true);
    // TypeScript plugins carry a JS engine (~12 MB); compiling it takes seconds, so the
    // machine code is cached on disk and later launches load it in milliseconds.
    let mut cache = CacheConfig::new();
    cache.with_directory(moe_db::cache_dir().join("wasmtime"));
    match Cache::new(cache) {
        Ok(cache) => drop(c.cache(Some(cache))),
        Err(e) => tracing::warn!(error = %e, "wasm compile cache unavailable; plugins compile on every launch"),
    }
    // A runaway plugin is interrupted instead of freezing the plugin thread.
    c.epoch_interruption(true);
    Engine::new(&c)
}

fn instantiate(engine: &Engine, m: &Manifest, wasm: &[u8], shared: &Arc<Mutex<Shared>>) -> wasmtime::Result<Live> {
    let component = Component::new(engine, wasm)?;
    let mut linker: Linker<State> = Linker::new(engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    bindings::Plugin::add_to_linker::<State, HasSelf<State>>(&mut linker, |s| s)?;
    // Empty WASI: nothing inherited, no preopens, no network.
    let wasi = WasiCtxBuilder::new().allow_tcp(false).allow_udp(false).allow_ip_name_lookup(false).build();
    let mut i18n = i18n::PluginI18n::default();
    if let Some(dir) = &m.dir {
        let loc_dir = if m.builtin { dir.join(format!("{}.locales", m.name)) } else { dir.join("locales") };
        i18n.load_dir(&m.name, &loc_dir);
    }
    let state = State { name: m.name.clone(), perms: m.permissions.clone(), shared: shared.clone(), wasi, table: ResourceTable::new(), db_path: moe_db::default_path(), db: None, exec_ticks: 0, refund_left: REFUND_CAP, limits: limits(), toasts: HashSet::new(), i18n };
    let mut store = Store::new(engine, state);
    store.limiter(|s| &mut s.limits);
    store.set_epoch_deadline(EPOCH_BUDGET);
    // Time blocked in exec.run (up to 120 s) does not count against the event's budget.
    store.epoch_deadline_callback(|mut cx| match std::mem::take(&mut cx.data_mut().exec_ticks) {
        0 => Err(wasmtime::Trap::Interrupt.into()),
        ticks => Ok(UpdateDeadline::Continue(ticks)),
    });
    let plugin = bindings::Plugin::instantiate(&mut store, &component, &linker)?;
    Ok(Live { m: m.clone(), store, plugin, next: m.every, budget: EPOCH_BUDGET, dead: false })
}

/// Epoch ticks (100 ms each) one event may run: 30 s, enough for an MCP call.
const EPOCH_BUDGET: u64 = 300;

/// Marks a plugin as busy in `Shared` for the lifetime of a `dispatch` or startup load.
struct BusyGuard<'a> {
    name: &'a str,
    shared: &'a Mutex<Shared>,
}

impl<'a> BusyGuard<'a> {
    fn enter(name: &'a str, shared: &'a Mutex<Shared>) -> Self {
        let mut sh = shared.lock().unwrap();
        if sh.busy.insert(name.to_string()) {
            sh.version += 1;
        }
        Self { name, shared }
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        let mut sh = self.shared.lock().unwrap();
        if sh.busy.remove(self.name) {
            sh.version += 1;
        }
    }
}

fn dispatch(l: &mut Live, event: &wit::Event, shared: &Mutex<Shared>) {
    // Card events carry board data: only plugins that may read the board see them.
    if l.dead || matches!(event, wit::Event::CardMoved(_)) && !l.store.data().has("board") {
        return;
    }
    let _busy = BusyGuard::enter(&l.m.name, shared);
    l.store.set_epoch_deadline(l.budget);
    let st = l.store.data_mut();
    (st.exec_ticks, st.refund_left) = (0, REFUND_CAP);
    if let Err(e) = l.plugin.moe_plugin_handler().call_on_event(&mut l.store, event) {
        tracing::error!(plugin = %l.m.name, error = %e, "plugin trapped; it is stopped until the plugin host restarts");
        l.dead = true;
        let mut sh = shared.lock().unwrap();
        if let Some(x) = sh.plugins.iter_mut().find(|x| x.name == l.m.name) {
            x.error = Some(format!("{e:#}"));
        }
        sh.version += 1;
    }
}

impl Host {
    /// Loads plugins on the plugin thread. `builtin_dir` holds the bundled ones as
    /// `<name>.json` + `<name>.wasm`; `user_dir` holds one folder per plugin
    /// (`plugin.json` + `plugin.wasm`). A user plugin with a built-in's name replaces it.
    /// `overrides` turns plugins on/off by name over their defaults; a user plugin also needs
    /// `approved` (name → the permissions the user saw when enabling it) to match its manifest.
    pub fn start(builtin_dir: &Path, user_dir: &Path, overrides: &BTreeMap<String, bool>, approved: &BTreeMap<String, Vec<String>>, lang: &str) -> Host {
        let shared = Arc::new(Mutex::new(Shared { lang: lang.to_string(), ..Shared::default() }));
        let mut found: Vec<(Manifest, Vec<u8>)> = vec![];
        let mut add = |manifest: std::io::Result<String>, wasm: std::io::Result<Vec<u8>>, builtin: bool, dir: &Path| {
            let m = manifest.map_err(PluginError::from).and_then(|t| Ok(parse_manifest(&t, builtin, Some(dir.to_path_buf()))?));
            match (m, wasm) {
                (Ok(mut m), Ok(bytes)) => {
                    if let Some(req) = m.api.as_deref() {
                        m.error = api_compatible(req, HOST_API).err();
                    } else {
                        tracing::warn!(plugin = %m.name, host_api = HOST_API, "plugin.json has no \"api\": assuming the host's current major");
                    }
                    found.retain(|(f, _)| f.name != m.name);
                    found.push((m, bytes));
                }
                (Err(e), _) => tracing::warn!(dir = %dir.display(), error = %e, "plugin manifest unreadable"),
                (_, Err(e)) => tracing::warn!(dir = %dir.display(), error = %e, "plugin wasm unreadable"),
            }
        };
        if let Ok(rd) = std::fs::read_dir(builtin_dir) {
            let mut names: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "wasm")).collect();
            names.sort();
            for w in names {
                add(std::fs::read_to_string(w.with_extension("json")), std::fs::read(&w), true, builtin_dir);
            }
        }
        if let Ok(rd) = std::fs::read_dir(user_dir) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.join("plugin.wasm").is_file()).collect();
            dirs.sort();
            for d in dirs {
                add(std::fs::read_to_string(d.join("plugin.json")), std::fs::read(d.join("plugin.wasm")), false, &d);
            }
        }
        tracing::info!(count = found.len(), builtin = %builtin_dir.display(), user = %user_dir.display(), "plugins found");
        for (m, _) in &mut found {
            m.enabled = m.error.is_none() && resolve_enabled(m, overrides.get(&m.name).copied(), approved.get(&m.name));
        }
        shared.lock().unwrap().plugins = found.iter().map(|(m, _)| m.clone()).collect();
        let (tx, rx) = mpsc::channel::<Msg>();
        let sh = shared.clone();
        let spawned = std::thread::Builder::new().name("moe-plugins".into()).spawn(move || {
            let engine = match engine() {
                Ok(e) => e,
                Err(e) => {
                    tracing::error!(error = %e, "wasm engine failed");
                    let mut s = sh.lock().unwrap();
                    for m in &mut s.plugins {
                        m.error = Some(e.to_string());
                    }
                    s.ready = true;
                    return;
                }
            };
            // Epoch clock for the per-event budget; stops when this thread ends (host dropped).
            let ticker = engine.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let _guard = StopOnDrop(stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                    ticker.increment_epoch();
                }
            });
            let enabled: Vec<(Manifest, Vec<u8>)> = found.into_iter().filter(|(m, _)| m.enabled).collect();
            let remaining = Arc::new(AtomicUsize::new(enabled.len()));
            let mut workers: Vec<(String, mpsc::Sender<PluginMsg>)> = Vec::with_capacity(enabled.len());

            if enabled.is_empty() {
                let mut s = sh.lock().unwrap();
                s.loading = None;
                s.ready = true;
                s.version += 1;
            } else {
                {
                    let mut s = sh.lock().unwrap();
                    s.loading = enabled.first().map(|(m, _)| m.name.clone());
                    for (m, _) in &enabled {
                        s.busy.insert(m.name.clone());
                    }
                    s.version += 1;
                }
                for (m, wasm) in enabled {
                    let (ptx, prx) = mpsc::channel::<PluginMsg>();
                    let name = m.name.clone();
                    let engine_c = engine.clone();
                    let sh_c = sh.clone();
                    let rem_c = remaining.clone();
                    let spawned_worker = std::thread::Builder::new().name(format!("moe-plugin-{name}")).spawn(move || {
                        let started = Instant::now();
                        let r = instantiate(&engine_c, &m, &wasm, &sh_c);
                        tracing::info!(plugin = %m.name, ms = started.elapsed().as_millis() as u64, "plugin compile+instantiate");
                        let mut live = match r {
                            Ok(l) => {
                                tracing::info!(plugin = %m.name, version = %m.version, builtin = m.builtin, perms = ?m.permissions, "plugin loaded");
                                Some(l)
                            }
                            Err(e) => {
                                tracing::error!(plugin = %m.name, error = %e, "plugin failed to load");
                                let mut s = sh_c.lock().unwrap();
                                if let Some(x) = s.plugins.iter_mut().find(|x| x.name == m.name) {
                                    x.error = Some(format!("{e:#}"));
                                }
                                s.busy.remove(&m.name);
                                s.version += 1;
                                None
                            }
                        };
                        // Mark host ready as soon as all plugins finish instantiating;
                        // slow `load` work (e.g. CLI exec) runs asynchronously per plugin.
                        if rem_c.fetch_sub(1, Ordering::AcqRel) == 1 {
                            let mut s = sh_c.lock().unwrap();
                            s.loading = None;
                            s.ready = true;
                            s.version += 1;
                        }
                        let Some(ref mut l) = live else { return };
                        dispatch(l, &wit::Event::Load, &sh_c);
                        if !l.dead {
                            run_plugin(l, &prx, &sh_c);
                        }
                    });
                    match spawned_worker {
                        Ok(_) => workers.push((name, ptx)),
                        Err(e) => {
                            tracing::error!(plugin = %name, error = %e, "plugin worker thread not started");
                            let mut s = sh.lock().unwrap();
                            if let Some(x) = s.plugins.iter_mut().find(|x| x.name == name) {
                                x.error = Some(format!("worker thread: {e}"));
                            }
                            s.busy.remove(&name);
                            if remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
                                s.loading = None;
                                s.ready = true;
                            }
                            s.version += 1;
                        }
                    }
                }
            }
            route(&workers, &rx);
        });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "plugin thread not started");
            shared.lock().unwrap().ready = true;
        }
        Host { tx, shared }
    }

    /// Delivers an event to every plugin.
    pub fn emit(&self, event: wit::Event) {
        let _ = self.tx.send(Msg::Emit { event: Arc::new(event), only: None });
    }

    /// A card changed lane (`from` is the lane it left; `card` holds the new one): tells the
    /// plugins with the `board` permission. The app calls it after every `move_card`.
    pub fn card_moved(&self, card: &moe_db::Card, from: &str) {
        tracing::debug!(id = card.id, from, to = %card.lane, "card moved: telling plugins");
        let event = wit::Event::CardMoved(wit::CardMoved {
            id: card.id,
            project: card.project.clone(),
            title: card.title.clone(),
            from_lane: from.into(),
            to_lane: card.lane.clone(),
            external_id: card.external_id.clone(),
        });
        let _ = self.tx.send(Msg::Emit { event: Arc::new(event), only: None });
    }

    /// A click on something a plugin drew.
    pub fn action(&self, plugin: &str, action: String, session: Option<wit::Session>) {
        let _ = self.tx.send(Msg::Emit { event: Arc::new(wit::Event::Action(wit::ActionEvent { action, session })), only: Some(plugin.into()) });
    }

    pub fn take_notes(&self) -> Vec<NoteOp> {
        std::mem::take(&mut self.shared.lock().unwrap().notes)
    }

    pub fn take_commands(&self) -> Vec<Command> {
        std::mem::take(&mut self.shared.lock().unwrap().outbox)
    }

    /// Plugin MCP servers as ACP `McpServer` entries.
    pub fn mcp_servers(&self) -> Vec<serde_json::Value> {
        self.shared
            .lock()
            .unwrap()
            .mcp
            .iter()
            .map(|(_, s)| serde_json::json!({"name": s.name, "command": s.command, "args": s.args, "env": s.env.iter().map(|(k, v)| serde_json::json!({"name": k, "value": v})).collect::<Vec<_>>()}))
            .collect()
    }

    pub fn set_lang(&self, lang: &str) {
        self.shared.lock().unwrap().lang = lang.into();
        self.emit(wit::Event::LangChanged(lang.into()));
    }

    pub fn plugins(&self) -> Vec<Manifest> {
        self.shared.lock().unwrap().plugins.clone()
    }

    pub fn ready(&self) -> bool {
        self.shared.lock().unwrap().ready
    }

    pub fn is_busy(&self, plugin: &str) -> bool {
        self.shared.lock().unwrap().busy.contains(plugin)
    }

    pub fn any_busy(&self) -> bool {
        !self.shared.lock().unwrap().busy.is_empty()
    }

    pub fn busy_plugins(&self) -> HashSet<String> {
        self.shared.lock().unwrap().busy.clone()
    }

    /// Blocks until loading finished (tests, CLI).
    pub fn wait_ready(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        while !self.ready() {
            if start.elapsed() > timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
    }
}

fn route(workers: &[(String, mpsc::Sender<PluginMsg>)], rx: &mpsc::Receiver<Msg>) {
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Emit { event, only } => {
                for (name, tx) in workers {
                    if only.as_ref().is_none_or(|o| o == name) {
                        let _ = tx.send(PluginMsg::Emit(event.clone()));
                    }
                }
            }
            Msg::Stop => break,
        }
    }
    for (_, tx) in workers {
        let _ = tx.send(PluginMsg::Stop);
    }
    tracing::info!("plugin router stopped");
}

fn run_plugin(l: &mut Live, rx: &mpsc::Receiver<PluginMsg>, shared: &Mutex<Shared>) {
    let start = Instant::now();
    // First tick runs after `every` seconds (plugins that want work at startup use `load`).
    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(PluginMsg::Emit(event)) => dispatch(l, &event, shared),
            Ok(PluginMsg::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if l.dead {
            break;
        }
        let now = start.elapsed().as_secs();
        if l.m.every > 0 && now >= l.next {
            l.next = now + l.m.every;
            dispatch(l, &wit::Event::Tick(now), shared);
            if l.dead {
                break;
            }
        }
    }
    tracing::info!(plugin = %l.m.name, "plugin worker stopped");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(perms: &[&str]) -> State {
        State { name: "t".into(), perms: perms.iter().map(|s| (*s).to_string()).collect(), shared: Arc::default(), wasi: WasiCtxBuilder::new().build(), table: ResourceTable::new(), db_path: PathBuf::new(), db: None, exec_ticks: 0, refund_left: REFUND_CAP, limits: limits(), toasts: HashSet::new(), i18n: i18n::PluginI18n::default() }
    }

    #[test]
    fn api_requirement_against_host_versions() {
        assert!(api_compatible("^0.1", "0.1.0").is_ok());
        assert!(api_compatible("^0.1", "0.1.7").is_ok());
        assert!(api_compatible("^0.1", "0.2.0").is_ok(), "an additive host still serves older plugins");
        assert!(api_compatible("^0.2", "0.1.0").unwrap_err().contains("update Moe"), "a higher minor than the host's");
        assert!(api_compatible("^0.1", "1.0.0").unwrap_err().contains("major"));
        assert!(api_compatible("^1", "0.1.0").is_err());
        assert!(api_compatible("1.0", "1.0.3").is_ok());
        assert!(api_compatible("latest", "0.1.0").is_err());
        assert!(api_compatible("^0.1.2.3", "0.1.0").is_err());
    }

    #[test]
    fn host_api_matches_the_wit_package() {
        let wit = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../wit/moe-plugin.wit")).unwrap();
        assert!(wit.contains(&format!("package moe:plugin@{HOST_API};")), "bump HOST_API with the WIT package");
    }

    #[test]
    fn bundled_manifests_declare_a_compatible_api() {
        let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        for name in ["backboard", "scm", "stats-band", "sdk/templates/basic"] {
            let m = parse_manifest(&std::fs::read_to_string(plugins.join(name).join("plugin.json")).unwrap(), true, None).unwrap();
            api_compatible(m.api.as_deref().unwrap_or_else(|| panic!("{name} has no api")), HOST_API).unwrap();
        }
    }

    #[test]
    fn permissions_gate_every_host_call() {
        let dir = std::env::temp_dir().join(format!("moe-plugins-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let read_dir = dir.join("Backboard");
        let mcp_dir = dir.join("Backboard.app/Contents/MacOS");
        std::fs::create_dir_all(&read_dir).unwrap();
        std::fs::create_dir_all(&mcp_dir).unwrap();
        let mut s = state(&[&format!("read:{}", read_dir.display()), &format!("mcp:{}", dir.join("Backboard.app").display())]);
        assert!(s.grants("read", &read_dir.join("board.json").display().to_string()));
        assert!(!s.grants("read", &read_dir.join("../../Keychains/x").display().to_string()));
        assert!(fs::Host::read_text(&mut s, "~/.ssh/id_rsa".into()).is_err());
        assert!(s.grants("mcp", &mcp_dir.join("Backboard").display().to_string()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(app::Host::send(&mut s, 1, "x".into()).is_err());
        assert!(app::Host::copy(&mut s, "x".into()).is_err());
        assert!(ui::Host::set_band(&mut s, "b".into(), None).is_err());
        assert!(ui::Host::set_view(&mut s, "v".into(), None).is_err());
        assert!(ui::Host::open_view(&mut s, "v".into()).is_err());
        let note = || wit_ui::Notification { title: "T".into(), body: None, color: wit_ui::Color::Green, progress: wit_ui::Progress::Fraction(0.5), sticky: false, buttons: vec![] };
        assert!(ui::Host::notify(&mut s, "n".into(), note()).is_err());
        assert!(ui::Host::dismiss(&mut s, "n".into()).is_err());
        assert!(s.shared.lock().unwrap().notes.is_empty());
        let mut u = state(&["ui"]);
        let band = wit_ui::Band { chips: vec![], buttons: vec![], metrics: vec![wit_ui::Metric { label: "a".into(), value: "1".into(), sub: None }], notice: None };
        assert!(ui::Host::set_band(&mut u, "b".into(), Some(band)).is_ok());
        assert_eq!(u.shared.lock().unwrap().bands.len(), 1);
        let view = wit_ui::View { title: "Deployments".into(), subtitle: None, icon: Some("globe-simple".into()), badge: None, header_actions: vec![], sections: vec![] };
        assert!(ui::Host::set_view(&mut u, "v".into(), Some(view)).is_ok());
        assert_eq!(u.shared.lock().unwrap().views.len(), 1);
        assert!(ui::Host::open_view(&mut u, "v".into()).is_ok());
        assert_eq!(u.shared.lock().unwrap().outbox, vec![Command::OpenView { plugin: "t".into(), id: "v".into() }]);
        assert!(ui::Host::notify(&mut u, "n".into(), note()).is_ok());
        assert!(ui::Host::dismiss(&mut u, "n".into()).is_ok());
        assert!(matches!(&u.shared.lock().unwrap().notes[..], [NoteOp::Set { plugin, id, .. }, NoteOp::Dismiss { .. }] if plugin == "t" && id == "n"));
        assert!(ui::Host::set_view(&mut u, "v".into(), None).is_ok());
        assert!(u.shared.lock().unwrap().views.is_empty());
    }

    #[test]
    fn user_plugins_start_off_and_need_their_permissions_approved() {
        let json = r#"{"name":"x","permissions":["exec:/bin/sh","read:/"],"enabled_by_default":true}"#;
        let user = parse_manifest(json, false, None).unwrap();
        assert!(!user.enabled, "a dropped-in folder must not run");
        assert!(parse_manifest(json, true, None).unwrap().enabled, "built-ins keep their default");
        let perms = vec!["read:/".to_string(), "exec:/bin/sh".to_string()];
        assert!(!resolve_enabled(&user, None, None));
        assert!(!resolve_enabled(&user, Some(true), None), "on without approval");
        assert!(resolve_enabled(&user, Some(true), Some(&perms)), "order does not matter");
        assert!(!resolve_enabled(&user, Some(false), Some(&perms)));
        let mut more = user.clone();
        more.permissions.push("exec:/bin/rm".into());
        assert!(!resolve_enabled(&more, Some(true), Some(&perms)), "changed permissions need re-approval");
    }

    #[test]
    fn only_a_leading_scheme_makes_a_url() {
        assert!(is_url("https://github.com/a") && is_url("vscode://file/x"));
        assert!(!is_url("/Applications/Backboard.app/x://y") && !is_url("://x") && !is_url("~/git/a://b"));
    }

    #[test]
    fn grants_compare_components_urls_and_real_paths() {
        let dir = std::env::temp_dir().join(format!("moe-grants-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (ok, sibling, outside) = (dir.join("x"), dir.join("x-secrets"), dir.join("out"));
        for d in [&ok, &sibling, &outside] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(sibling.join(".env"), "k").unwrap();
        std::fs::write(outside.join("s"), "k").unwrap();
        platform::link_dir(&outside, &ok.join("link")).unwrap();
        std::fs::write(ok.join("a"), "k").unwrap();
        let s = state(&[&format!("read:{}", ok.display())]);
        assert!(s.grants("read", &ok.join("a").display().to_string()));
        assert!(s.grants("read", &ok.join("new-file").display().to_string()), "a missing file under the prefix");
        assert!(!s.grants("read", &sibling.join(".env").display().to_string()), "x-secrets is not under x");
        assert!(!s.grants("read", &ok.join("link").join("s").display().to_string()), "a symlink must not escape");
        assert!(!s.grants("read", &ok.join("nope/deeper").display().to_string()), "no canonical path, no read");
        let u = state(&["open:https://github.com", "open:https://gitlab.com/"]);
        assert!(u.grants("open", "https://github.com"));
        assert!(u.grants("open", "https://github.com/a/b"));
        assert!(!u.grants("open", "https://github.com.evil.com/x"));
        assert!(!u.grants("open", "https://github.com@evil.com/x"));
        assert!(u.grants("open", "https://gitlab.com/a"));
        assert!(!u.grants("open", "https://gitlab.company/a"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exec_and_mcp_time_refund_is_capped_per_event() {
        let mut s = state(&[]);
        s.refund(Duration::from_millis(50));
        assert_eq!(s.exec_ticks, 0, "no free tick per call");
        s.refund(Duration::from_secs(100));
        s.refund(Duration::from_secs(100));
        assert_eq!(s.exec_ticks, REFUND_CAP, "the refund stops at 120 s per event");
    }

    #[test]
    fn stores_have_a_memory_limit() {
        use wasmtime::ResourceLimiter;
        let mut l = limits();
        assert!(l.memory_growing(0, 64 << 20, None).unwrap());
        assert!(!l.memory_growing(0, 600 << 20, None).unwrap());
        assert!(!l.table_growing(0, 1_000_000, None).unwrap());
    }

    #[test]
    fn host_maps_are_capped_per_plugin() {
        let mut u = state(&["ui"]);
        let band = || wit_ui::Band { chips: vec![], buttons: vec![], metrics: vec![], notice: None };
        let note = || wit_ui::Notification { title: "T".into(), body: None, color: wit_ui::Color::Green, progress: wit_ui::Progress::Fraction(0.5), sticky: false, buttons: vec![] };
        for i in 0..MAX_KEYS {
            ui::Host::set_band(&mut u, format!("b{i}"), Some(band())).unwrap();
            ui::Host::notify(&mut u, format!("n{i}"), note()).unwrap();
        }
        assert!(ui::Host::set_band(&mut u, "one-more".into(), Some(band())).is_err());
        assert!(ui::Host::set_band(&mut u, "b0".into(), Some(band())).is_ok(), "an existing key still updates");
        assert!(ui::Host::notify(&mut u, "one-more".into(), note()).is_err());
        ui::Host::dismiss(&mut u, "n0".into()).unwrap();
        assert!(ui::Host::notify(&mut u, "one-more".into(), note()).is_ok(), "dismiss frees a slot");
        ui::Host::set_band(&mut u, "b0".into(), None).unwrap();
        assert!(ui::Host::set_band(&mut u, "one-more".into(), Some(band())).is_ok());
    }

    #[test]
    fn a_trapped_plugin_is_marked_and_dropped() {
        let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/plugins"));
        let Ok(wasm) = std::fs::read(dir.join("stats-band.wasm")) else { return };
        let m = parse_manifest(&std::fs::read_to_string(dir.join("stats-band.json")).unwrap(), true, Some(dir.to_path_buf())).unwrap();
        let shared = Arc::new(Mutex::new(Shared { plugins: vec![m.clone()], ..Shared::default() }));
        let mut live = instantiate(&engine().unwrap(), &m, &wasm, &shared).unwrap();
        live.budget = 0; // the epoch deadline is already due: the first event traps
        let (tx, rx) = mpsc::channel();
        tx.send(PluginMsg::Emit(Arc::new(wit::Event::Load))).unwrap();
        tx.send(PluginMsg::Stop).unwrap();
        run_plugin(&mut live, &rx, &shared);
        assert!(live.dead, "the poisoned plugin is marked dead");
        assert!(shared.lock().unwrap().plugins[0].error.is_some(), "Settings can show why");
        assert!(shared.lock().unwrap().busy.is_empty(), "trapped plugin is no longer busy");
    }

    #[test]
    fn exec_needs_an_exact_path_grant() {
        #[cfg(unix)]
        {
            let mut denied = state(&["ui", "mcp:/bin/echo"]);
            assert!(exec_if::Host::run(&mut denied, "/bin/echo".into(), vec![], None).unwrap_err().contains("exec:/bin/echo"));
            let mut s = state(&["exec:/bin/echo"]);
            for bad in ["/bin/echoes", "echo", "/bin/echo/../sh", "/bin/sh"] {
                assert!(exec_if::Host::run(&mut s, bad.into(), vec![], None).is_err(), "{bad}");
            }
            let out = exec_if::Host::run(&mut s, "/bin/echo".into(), vec!["a b".into(), "$HOME".into()], Some("/tmp".into())).unwrap();
            assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (0, "a b $HOME\n", ""), "argv, no shell");
            let mut f = state(&["exec:/usr/bin/false"]);
            assert_eq!(exec_if::Host::run(&mut f, "/usr/bin/false".into(), vec![], None).unwrap().code, 1);
        }
        #[cfg(windows)]
        {
            let cmd = std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
            let mut denied = state(&["ui", &format!("mcp:{cmd}")]);
            assert!(exec_if::Host::run(&mut denied, cmd.clone(), vec![], None).unwrap_err().contains(&format!("exec:{cmd}")));
            let mut s = state(&[&format!("exec:{cmd}")]);
            let bad_sibling = format!("{cmd}2");
            let bad_traversal = format!(r"{}\..\cmd.exe", Path::new(&cmd).parent().unwrap().display());
            let bad_other = Path::new(&cmd).parent().unwrap().join("where.exe").display().to_string();
            for bad in [bad_sibling.as_str(), "cmd.exe", bad_traversal.as_str(), bad_other.as_str()] {
                assert!(exec_if::Host::run(&mut s, bad.into(), vec![], None).is_err(), "{bad}");
            }
            let cwd = std::env::temp_dir().display().to_string();
            let out = exec_if::Host::run(&mut s, cmd.clone(), vec!["/C".into(), "echo".into(), "hi".into()], Some(cwd.clone())).unwrap();
            assert_eq!((out.code, out.stdout.trim()), (0, "hi"));
            let fail = exec_if::Host::run(&mut s, cmd, vec!["/C".into(), "exit".into(), "1".into()], Some(cwd)).unwrap();
            assert_eq!(fail.code, 1);
        }
    }

    #[test]
    fn board_calls_need_the_permission_and_round_trip() {
        let mut denied = state(&["ui"]);
        assert!(board_if::Host::list_cards(&mut denied, None).unwrap_err().contains("board"));
        let path = std::env::temp_dir().join(format!("moe-plugins-board-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut s = state(&["board"]);
        s.db_path = path.clone();
        let new = |ext: Option<&str>| board_if::NewCard { project: "p".into(), title: "t".into(), spec: String::new(), lane: None, urgent: true, external_id: ext.map(Into::into), note: None };
        let a = board_if::Host::upsert(&mut s, new(None)).unwrap();
        board_if::Host::link(&mut s, a, "backboard:1".into()).unwrap();
        assert!(board_if::Host::link(&mut s, a, "backboard:2".into()).is_err());
        assert_eq!(board_if::Host::upsert(&mut s, new(Some("backboard:1"))).unwrap(), a, "same external id updates in place");
        let moved = board_if::Host::move_to(&mut s, a, "needs_you".into(), Some("why".into())).unwrap();
        assert_eq!((moved.lane.as_str(), moved.external_id.as_deref()), ("needs_you", Some("backboard:1")));
        assert!(board_if::Host::move_to(&mut s, a, "nope".into(), None).is_err());
        assert_eq!(board_if::Host::list_cards(&mut s, Some("p".into())).unwrap().len(), 1);
        assert!(board_if::Host::list_cards(&mut s, Some("other".into())).unwrap().is_empty());
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
        }
    }

    #[test]
    fn builtin_plugins_load_when_present() {
        // The bundled components are built by plugins/build.sh; skip if not built yet.
        let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/plugins"));
        if !dir.join("stats-band.wasm").is_file() {
            return;
        }
        let on = BTreeMap::from([("stats-band".to_string(), true), ("backboard".to_string(), false)]);
        let host = Host::start(dir, Path::new("/nonexistent"), &on, &BTreeMap::new(), "en");
        assert!(host.wait_ready(Duration::from_secs(60)));
        let plugins = host.plugins();
        let sb = plugins.iter().find(|p| p.name == "stats-band").expect("bundled");
        assert!(sb.error.is_none(), "{:?}", sb.error);
        assert!(sb.builtin);
        let usage = wit::Usage { cost_usd: Some(0.5), tokens: 1200, turns: 2, agent_secs: 61, context: 0.25 };
        let session = wit::Session { id: 1, title: "t".into(), project: "p".into(), cwd: "/".into(), agent: "claude".into(), branch: None, acp_id: None, usage, last_message: Some("hi".into()) };
        host.emit(wit::Event::Focus(session));
        let mut drew_en = false;
        for _ in 0..200 {
            if let Some(b) = host.shared.lock().unwrap().bands.get(&("stats-band".into(), "stats".into())) {
                assert_eq!(b.metrics[0].label, "cost");
                assert_eq!(b.metrics[1].sub.as_deref(), Some("2 turns"));
                drew_en = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(drew_en, "the plugin never drew its band");
        // Live language switch via FTL (`lang-changed` event).
        host.set_lang("pt-BR");
        for _ in 0..200 {
            if let Some(b) = host.shared.lock().unwrap().bands.get(&("stats-band".into(), "stats".into()))
                && b.metrics[0].label == "custo"
            {
                assert_eq!(b.metrics[1].sub.as_deref(), Some("2 turnos"));
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the plugin never re-rendered in pt-BR after set_lang");
    }

    #[test]
    fn busy_guard_tracks_loading_and_bumps_version() {
        let shared = Mutex::new(Shared::default());
        assert_eq!(shared.lock().unwrap().version, 0);
        assert!(shared.lock().unwrap().busy.is_empty());
        {
            let _g = BusyGuard::enter("demo", &shared);
            let s = shared.lock().unwrap();
            assert!(s.busy.contains("demo"));
            assert_eq!(s.version, 1);
        }
        let s = shared.lock().unwrap();
        assert!(!s.busy.contains("demo"));
        assert_eq!(s.version, 2);
    }

    #[test]
    fn empty_host_is_immediately_ready_and_not_busy() {
        let host = Host::start(Path::new("/nonexistent"), Path::new("/nonexistent"), &BTreeMap::new(), &BTreeMap::new(), "en");
        assert!(host.wait_ready(Duration::from_secs(5)));
        assert!(!host.any_busy());
        assert!(!host.is_busy("any"));
    }
}

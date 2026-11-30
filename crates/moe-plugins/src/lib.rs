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

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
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
    #[error("plugin {name}: {message}")]
    Wasm { name: String, message: String },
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
    /// All plugins are loaded (or failed).
    pub ready: bool,
}

enum Msg {
    Emit { event: wit::Event, only: Option<String> },
    Stop,
}

pub struct Host {
    tx: mpsc::Sender<Msg>,
    pub shared: Arc<Mutex<Shared>>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn expand(p: &str) -> String {
    p.strip_prefix("~/").map_or_else(|| p.to_string(), |rest| home().join(rest).display().to_string())
}

/// Where user plugins live.
pub fn plugins_dir() -> PathBuf {
    home().join("Library/Application Support/Moe/plugins")
}

fn parse_manifest(text: &str, builtin: bool, dir: Option<PathBuf>) -> serde_json::Result<Manifest> {
    let v: serde_json::Value = serde_json::from_str(text)?;
    Ok(Manifest {
        name: v["name"].as_str().unwrap_or("unnamed").to_string(),
        version: v["version"].as_str().unwrap_or("0.0.0").to_string(),
        description: v["description"].as_str().unwrap_or_default().to_string(),
        permissions: v["permissions"].as_array().map(|a| a.iter().filter_map(serde_json::Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
        every: v["every"].as_u64().unwrap_or(0),
        builtin,
        dir,
        enabled: v["enabled_by_default"].as_bool().unwrap_or(true),
        error: None,
    })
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

    /// \`kind:<prefix>\` grants any path (after ~ expansion) under that prefix.
    fn grants(&self, kind: &str, path: &str) -> bool {
        let path = expand(path);
        // A prefix grant must not be escapable with "..".
        if path.split('/').any(|c| c == "..") {
            return false;
        }
        self.perms.iter().filter_map(|p| p.strip_prefix(kind).and_then(|r| r.strip_prefix(':'))).any(|prefix| path.starts_with(&expand(prefix)))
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

    fn ui(&self, call: &str, f: impl FnOnce(&mut Shared)) -> std::result::Result<(), String> {
        if !self.has("ui") {
            return Err(self.deny(call, "ui"));
        }
        let mut sh = self.shared.lock().unwrap();
        f(&mut sh);
        sh.version += 1;
        Ok(())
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
        let key = (self.name.clone(), id);
        self.ui("ui.set-band", |sh| match band {
            Some(b) => drop(sh.bands.insert(key, b)),
            None => drop(sh.bands.remove(&key)),
        })
    }

    fn notify(&mut self, id: String, n: ui::Notification) -> std::result::Result<(), String> {
        let plugin = self.name.clone();
        self.ui("ui.notify", |sh| sh.notes.push(NoteOp::Set { plugin, id, n }))
    }

    fn dismiss(&mut self, id: String) -> std::result::Result<(), String> {
        let plugin = self.name.clone();
        self.ui("ui.dismiss", |sh| sh.notes.push(NoteOp::Dismiss { plugin, id }))
    }

    fn set_panel(&mut self, id: String, panel: Option<ui::Panel>) -> std::result::Result<(), String> {
        let key = (self.name.clone(), id);
        self.ui("ui.set-panel", |sh| match panel {
            Some(p) => drop(sh.panels.insert(key, p)),
            None => drop(sh.panels.remove(&key)),
        })
    }

    fn set_view(&mut self, id: String, view: Option<ui::View>) -> std::result::Result<(), String> {
        let key = (self.name.clone(), id);
        self.ui("ui.set-view", |sh| match view {
            Some(v) => drop(sh.views.insert(key, v)),
            None => drop(sh.views.remove(&key)),
        })
    }

    fn open_view(&mut self, id: String) -> std::result::Result<(), String> {
        let plugin = self.name.clone();
        self.ui("ui.open-view", |sh| {
            sh.outbox.push(Command::OpenView { plugin, id });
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
        mcp::call(&command, &args, &tool, &arguments)
    }
}

impl exec_if::Host for State {
    fn run(&mut self, command: String, args: Vec<String>, cwd: Option<String>) -> std::result::Result<exec_if::Output, String> {
        let command = expand(&command);
        // Exact paths only: "exec:~/.cargo/bin/deploy" must not grant ".../deploy-other" or a PATH lookup.
        let granted = Path::new(&command).is_absolute()
            && !command.split('/').any(|c| c == "..")
            && self.perms.iter().filter_map(|p| p.strip_prefix("exec:")).map(expand).any(|pre| command == pre || command.strip_prefix(pre.trim_end_matches('/')).is_some_and(|r| r.starts_with('/')));
        if !granted {
            return Err(self.deny("exec.run", &format!("exec:{command}")));
        }
        let cwd = cwd.map_or_else(home, |c| PathBuf::from(expand(&c)));
        let start = Instant::now();
        let out = exec::run(&command, &args, &cwd);
        let took = start.elapsed();
        self.exec_ticks += u64::try_from(took.as_millis() / 100).unwrap_or(u64::MAX) + 1;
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
}

fn engine() -> wasmtime::Result<Engine> {
    let mut c = Config::new();
    c.wasm_component_model(true);
    // TypeScript plugins carry a JS engine (~12 MB); compiling it takes seconds, so the
    // machine code is cached on disk and later launches load it in milliseconds.
    let mut cache = CacheConfig::new();
    cache.with_directory(home().join("Library/Caches/Moe/wasmtime"));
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
    let state = State { name: m.name.clone(), perms: m.permissions.clone(), shared: shared.clone(), wasi, table: ResourceTable::new(), db_path: moe_db::default_path(), db: None, exec_ticks: 0, i18n };
    let mut store = Store::new(engine, state);
    store.set_epoch_deadline(EPOCH_BUDGET);
    // Time blocked in exec.run (up to 120 s) does not count against the event's budget.
    store.epoch_deadline_callback(|mut cx| match std::mem::take(&mut cx.data_mut().exec_ticks) {
        0 => Err(wasmtime::Trap::Interrupt.into()),
        ticks => Ok(UpdateDeadline::Continue(ticks)),
    });
    let plugin = bindings::Plugin::instantiate(&mut store, &component, &linker)?;
    Ok(Live { m: m.clone(), store, plugin })
}

/// Epoch ticks (100 ms each) one event may run: 30 s, enough for an MCP call.
const EPOCH_BUDGET: u64 = 300;

fn dispatch(l: &mut Live, event: &wit::Event) {
    // Card events carry board data: only plugins that may read the board see them.
    if matches!(event, wit::Event::CardMoved(_)) && !l.store.data().has("board") {
        return;
    }
    l.store.set_epoch_deadline(EPOCH_BUDGET);
    l.store.data_mut().exec_ticks = 0;
    if let Err(e) = l.plugin.moe_plugin_handler().call_on_event(&mut l.store, event) {
        tracing::error!(plugin = %l.m.name, error = %e, "plugin event failed");
    }
}

impl Host {
    /// Loads plugins on the plugin thread. `builtin_dir` holds the bundled ones as
    /// `<name>.json` + `<name>.wasm`; `user_dir` holds one folder per plugin
    /// (`plugin.json` + `plugin.wasm`). A user plugin with a built-in's name replaces it.
    /// `overrides` turns plugins on/off by name over their defaults.
    pub fn start(builtin_dir: &Path, user_dir: &Path, overrides: &BTreeMap<String, bool>, lang: &str) -> Host {
        let shared = Arc::new(Mutex::new(Shared { lang: lang.to_string(), ..Shared::default() }));
        let mut found: Vec<(Manifest, Vec<u8>)> = vec![];
        let mut add = |manifest: std::io::Result<String>, wasm: std::io::Result<Vec<u8>>, builtin: bool, dir: &Path| {
            let m = manifest.map_err(PluginError::from).and_then(|t| Ok(parse_manifest(&t, builtin, Some(dir.to_path_buf()))?));
            match (m, wasm) {
                (Ok(m), Ok(bytes)) => {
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
            if let Some(on) = overrides.get(&m.name) {
                m.enabled = *on;
            }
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
            // Epoch clock for the per-event budget.
            let ticker = engine.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_millis(100));
                ticker.increment_epoch();
            });
            let mut live: Vec<Live> = vec![];
            for (m, wasm) in found {
                if m.enabled {
                    sh.lock().unwrap().loading = Some(m.name.clone());
                    let started = Instant::now();
                    let r = instantiate(&engine, &m, &wasm, &sh);
                    tracing::info!(plugin = %m.name, ms = started.elapsed().as_millis() as u64, "plugin compile+instantiate");
                    match r {
                        Ok(l) => {
                            tracing::info!(plugin = %m.name, version = %m.version, builtin = m.builtin, perms = ?m.permissions, "plugin loaded");
                            live.push(l);
                        }
                        Err(e) => {
                            tracing::error!(plugin = %m.name, error = %e, "plugin failed to load");
                            if let Some(x) = sh.lock().unwrap().plugins.iter_mut().find(|x| x.name == m.name) {
                                x.error = Some(format!("{e:#}"));
                            }
                        }
                    }
                }
            }
            for l in &mut live {
                dispatch(l, &wit::Event::Load);
            }
            {
                let mut s = sh.lock().unwrap();
                s.loading = None;
                s.ready = true;
                s.version += 1;
            }
            run(&mut live, &rx);
        });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "plugin thread not started");
            shared.lock().unwrap().ready = true;
        }
        Host { tx, shared }
    }

    /// Delivers an event to every plugin.
    pub fn emit(&self, event: wit::Event) {
        let _ = self.tx.send(Msg::Emit { event, only: None });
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
        let _ = self.tx.send(Msg::Emit { event, only: None });
    }

    /// A click on something a plugin drew.
    pub fn action(&self, plugin: &str, action: String, session: Option<wit::Session>) {
        let _ = self.tx.send(Msg::Emit { event: wit::Event::Action(wit::ActionEvent { action, session }), only: Some(plugin.into()) });
    }

    pub fn take_notes(&self) -> Vec<NoteOp> {
        std::mem::take(&mut self.shared.lock().unwrap().notes)
    }

    pub fn take_commands(&self) -> Vec<Command> {
        std::mem::take(&mut self.shared.lock().unwrap().outbox)
    }

    /// Plugin MCP servers as ACP \`McpServer\` entries.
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

    pub fn enabled_names(&self) -> HashSet<String> {
        self.shared.lock().unwrap().plugins.iter().filter(|p| p.enabled && p.error.is_none()).map(|p| p.name.clone()).collect()
    }

    pub fn plugins(&self) -> Vec<Manifest> {
        self.shared.lock().unwrap().plugins.clone()
    }

    pub fn ready(&self) -> bool {
        self.shared.lock().unwrap().ready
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

fn run(live: &mut [Live], rx: &mpsc::Receiver<Msg>) {
    let start = Instant::now();
    // First tick runs after `every` seconds (plugins that want work at startup use `load`).
    let mut next: Vec<u64> = live.iter().map(|l| l.m.every).collect();
    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Msg::Emit { event, only }) => {
                for l in live.iter_mut().filter(|l| only.as_ref().is_none_or(|o| o == &l.m.name)) {
                    dispatch(l, &event);
                }
            }
            Ok(Msg::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let now = start.elapsed().as_secs();
        for (i, l) in live.iter_mut().enumerate() {
            if l.m.every > 0 && now >= next[i] {
                next[i] = now + l.m.every;
                dispatch(l, &wit::Event::Tick(now));
            }
        }
    }
    tracing::info!("plugin thread stopped");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(perms: &[&str]) -> State {
        State { name: "t".into(), perms: perms.iter().map(|s| (*s).to_string()).collect(), shared: Arc::default(), wasi: WasiCtxBuilder::new().build(), table: ResourceTable::new(), db_path: PathBuf::new(), db: None, exec_ticks: 0, i18n: i18n::PluginI18n::default() }
    }

    #[test]
    fn permissions_gate_every_host_call() {
        let mut s = state(&["read:~/Library/Application Support/Backboard", "mcp:/Applications/Backboard.app"]);
        assert!(s.grants("read", "~/Library/Application Support/Backboard/board.json"));
        assert!(!s.grants("read", "~/Library/Application Support/Backboard/../../Keychains/x"));
        assert!(fs::Host::read_text(&mut s, "~/.ssh/id_rsa".into()).is_err());
        assert!(s.grants("mcp", "/Applications/Backboard.app/Contents/MacOS/Backboard"));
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
    fn exec_needs_an_exact_path_grant() {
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
        assert!(s.exec_ticks > 0);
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
        let host = Host::start(dir, Path::new("/nonexistent"), &on, "en");
        assert!(host.wait_ready(Duration::from_secs(60)));
        let plugins = host.plugins();
        let sb = plugins.iter().find(|p| p.name == "stats-band").expect("bundled");
        assert!(sb.error.is_none(), "{:?}", sb.error);
        assert!(sb.builtin);
        if let Some(deploy) = plugins.iter().find(|p| p.name == "deploy") {
            assert!(deploy.error.is_none(), "{:?}", deploy.error);
            assert!(host.shared.lock().unwrap().views.contains_key(&("deploy".into(), "deployments".into())), "deploy registers its UI view on load");
        }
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
}

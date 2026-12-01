//! Moe's SQLite store, the single source of truth ("banco = verdade"): what the agents
//! say is only trusted once it is written here.
//!
//! - `sessions`: one row per chat/coordinator/worker session, transcript as JSON.
//! - `settings`: key → JSON value.
//! - `cards`: the kanban. A card is a demand; a worker holds it through a lease
//!   (`lease_epoch` + `lease_until`), renewed by heartbeats. A write that carries an old
//!   epoch is refused (fencing), so a zombie worker cannot move a card it lost.
//! - `card_events`: the decision log and history of every card.
//!
//! Every process (the app, the plugin host, the sessions MCP) opens its own connection;
//! WAL mode and a busy timeout let them share the file.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("card {0} not found")]
    NoCard(i64),
    #[error("card {card} lease is at epoch {current}, not {given}: this worker lost it")]
    Fenced { card: i64, given: i64, current: i64 },
    #[error("{lane} is not a kanban lane")]
    BadLane { lane: String },
    #[error("card #{card} cannot depend on #{depends_on}: {reason}")]
    BadDep { card: i64, depends_on: i64, reason: &'static str },
}

pub type Result<T, E = DbError> = std::result::Result<T, E>;

/// Kanban lanes, in board order. Moe's flow after Orchestrator.inc's board: a demand
/// waits in `inbox`, is worked in `building`, checked in `validating`, waits on a person
/// in `needs_you`, is `ready` to integrate, then `done`.
pub const LANES: [&str; 6] = ["inbox", "building", "validating", "needs_you", "ready", "done"];

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Current user's home directory, falling back to `HOME` or `USERPROFILE`.
pub fn home_dir() -> PathBuf {
    dirs::home_dir()
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
        .unwrap_or_default()
}

pub fn data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home_dir().join("Library/Application Support/Moe")
    }
    #[cfg(windows)]
    {
        dirs::data_local_dir().unwrap_or_else(home_dir).join("Moe")
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        dirs::data_dir().unwrap_or_else(|| home_dir().join(".local/share")).join("moe")
    }
}

pub fn cache_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home_dir().join("Library/Caches/Moe")
    }
    #[cfg(windows)]
    {
        data_dir().join("cache")
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        dirs::cache_dir().unwrap_or_else(|| home_dir().join(".cache")).join("moe")
    }
}

pub fn logs_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home_dir().join("Library/Logs/Moe")
    }
    #[cfg(windows)]
    {
        data_dir().join("logs")
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        dirs::state_dir().or_else(dirs::data_dir).unwrap_or_else(|| home_dir().join(".local/state")).join("moe/logs")
    }
}

pub fn default_path() -> PathBuf {
    data_dir().join("moe.db")
}

/// A saved session. `transcript` is the serialized transcript (JSON), kept opaque here.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionRow {
    pub key: String,
    pub agent: String,
    pub cwd: String,
    pub title: String,
    pub level: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub branch: Option<String>,
    pub parent: Option<String>,
    pub archived: bool,
    pub perm_mode: String,
    pub last_activity: i64,
    /// chat | coordinator | worker
    pub role: String,
    pub card_id: Option<i64>,
    pub worktree: Option<String>,
    /// The agent's ACP session id, to reattach to a held agent after a restart.
    pub acp_id: Option<String>,
    /// Last agent output line applied to `transcript` (holder journal sequence).
    pub last_seq: i64,
    /// Optional agent account profile id (ADR 0018); `None` = default CLI directory.
    pub profile_id: Option<String>,
    pub transcript: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: i64,
    pub project: String,
    pub title: String,
    pub spec: String,
    pub lane: String,
    pub urgent: bool,
    pub session_key: Option<String>,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub lease_epoch: i64,
    pub lease_until: Option<i64>,
    pub heartbeat_at: Option<i64>,
    pub attempts: i64,
    pub budget_tokens: Option<i64>,
    pub spent_tokens: i64,
    /// Id in an outside tracker (e.g. `backboard:42`), unique.
    pub external_id: Option<String>,
    pub note: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Card {
    /// Held by a worker (active lease) in `building`, `validating` or `needs_you`: the WIP
    /// the limit and the board count. A worker blocked on the user keeps its session.
    pub fn in_wip(&self) -> bool {
        self.session_key.is_some() && matches!(self.lane.as_str(), "building" | "validating" | "needs_you")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NewCard {
    pub project: String,
    pub title: String,
    pub spec: String,
    pub lane: Option<String>,
    pub urgent: bool,
    pub external_id: Option<String>,
    pub note: Option<String>,
    pub budget_tokens: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CardEvent {
    pub id: i64,
    pub card_id: i64,
    pub at: i64,
    /// decision | move | lease | gate | note
    pub kind: String,
    pub text: String,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions(
  key TEXT PRIMARY KEY, agent TEXT NOT NULL, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
  level TEXT, model TEXT, effort TEXT, branch TEXT, parent TEXT,
  archived INTEGER NOT NULL DEFAULT 0, perm_mode TEXT NOT NULL DEFAULT 'default',
  last_activity INTEGER NOT NULL DEFAULT 0, ord INTEGER NOT NULL DEFAULT 0,
  role TEXT NOT NULL DEFAULT 'chat', card_id INTEGER, worktree TEXT, acp_id TEXT,
  last_seq INTEGER NOT NULL DEFAULT 0, profile_id TEXT, transcript TEXT NOT NULL DEFAULT '{}');
CREATE TABLE IF NOT EXISTS settings(k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS cards(
  id INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL, title TEXT NOT NULL,
  spec TEXT NOT NULL DEFAULT '', lane TEXT NOT NULL DEFAULT 'inbox', urgent INTEGER NOT NULL DEFAULT 0,
  session_key TEXT, branch TEXT, worktree TEXT,
  lease_epoch INTEGER NOT NULL DEFAULT 0, lease_until INTEGER, heartbeat_at INTEGER,
  attempts INTEGER NOT NULL DEFAULT 0, budget_tokens INTEGER, spent_tokens INTEGER NOT NULL DEFAULT 0,
  external_id TEXT UNIQUE, note TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS cards_project ON cards(project, lane);
CREATE TABLE IF NOT EXISTS card_events(
  id INTEGER PRIMARY KEY AUTOINCREMENT, card_id INTEGER NOT NULL, at INTEGER NOT NULL,
  kind TEXT NOT NULL, text TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS card_events_card ON card_events(card_id);
CREATE TABLE IF NOT EXISTS card_deps(
  card_id INTEGER NOT NULL,
  depends_on INTEGER NOT NULL,
  PRIMARY KEY (card_id, depends_on)
);
CREATE INDEX IF NOT EXISTS card_deps_dep ON card_deps(depends_on);
CREATE TABLE IF NOT EXISTS bench_runs(
  id INTEGER PRIMARY KEY AUTOINCREMENT, suite_run TEXT NOT NULL, at INTEGER NOT NULL, task TEXT NOT NULL, agent TEXT NOT NULL,
  passed INTEGER NOT NULL, secs REAL NOT NULL, tokens INTEGER NOT NULL, cost REAL, turns INTEGER NOT NULL,
  moe_commit TEXT, note TEXT);
CREATE INDEX IF NOT EXISTS bench_task ON bench_runs(task, agent, at);
CREATE TABLE IF NOT EXISTS night_shifts(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project TEXT NOT NULL,
  staging_branch TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'running',
  max_budget_usd REAL NOT NULL,
  max_minutes INTEGER NOT NULL,
  max_failures INTEGER NOT NULL,
  protected_paths TEXT NOT NULL DEFAULT '[]',
  cards_completed INTEGER NOT NULL DEFAULT 0,
  cards_failed INTEGER NOT NULL DEFAULT 0,
  spent_usd REAL NOT NULL DEFAULT 0.0,
  summary TEXT,
  started_at INTEGER NOT NULL,
  ended_at INTEGER
);
CREATE INDEX IF NOT EXISTS night_shifts_proj ON night_shifts(project, started_at);
";

const CARD_COLS: &str = "id, project, title, spec, lane, urgent, session_key, branch, worktree, lease_epoch, lease_until, heartbeat_at, attempts, budget_tokens, spent_tokens, external_id, note, created_at, updated_at";

fn card_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Card> {
    Ok(Card {
        id: r.get(0)?,
        project: r.get(1)?,
        title: r.get(2)?,
        spec: r.get(3)?,
        lane: r.get(4)?,
        urgent: r.get(5)?,
        session_key: r.get(6)?,
        branch: r.get(7)?,
        worktree: r.get(8)?,
        lease_epoch: r.get(9)?,
        lease_until: r.get(10)?,
        heartbeat_at: r.get(11)?,
        attempts: r.get(12)?,
        budget_tokens: r.get(13)?,
        spent_tokens: r.get(14)?,
        external_id: r.get(15)?,
        note: r.get(16)?,
        created_at: r.get(17)?,
        updated_at: r.get(18)?,
    })
}

fn check_lane(lane: &str) -> Result<()> {
    if LANES.contains(&lane) { Ok(()) } else { Err(DbError::BadLane { lane: lane.into() }) }
}

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        let _ = conn.execute("ALTER TABLE sessions ADD COLUMN profile_id TEXT", []);
        tracing::debug!(path = %path.display(), "db open");
        Ok(Db { conn })
    }

    pub fn open_default() -> Result<Self> {
        Self::open(&default_path())
    }

    /// An in-memory store, for tests.
    pub fn memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Db { conn })
    }

    // ---- settings -------------------------------------------------------------

    pub fn setting(&self, k: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT v FROM settings WHERE k = ?1", [k], |r| r.get(0)).optional()?)
    }

    pub fn set_setting(&self, k: &str, v: &str) -> Result<()> {
        self.conn.execute("INSERT INTO settings(k, v) VALUES(?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v", params![k, v])?;
        Ok(())
    }

    // ---- sessions -------------------------------------------------------------

    pub fn save_session(&self, s: &SessionRow) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sessions(key, agent, cwd, title, level, model, effort, branch, parent, archived, perm_mode, last_activity, role, card_id, worktree, acp_id, last_seq, profile_id, transcript)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
             ON CONFLICT(key) DO UPDATE SET agent = excluded.agent, cwd = excluded.cwd, title = excluded.title, level = excluded.level,
               model = excluded.model, effort = excluded.effort, branch = excluded.branch, parent = excluded.parent, archived = excluded.archived,
               perm_mode = excluded.perm_mode, last_activity = excluded.last_activity, role = excluded.role, card_id = excluded.card_id,
               worktree = excluded.worktree, acp_id = excluded.acp_id, last_seq = excluded.last_seq, profile_id = excluded.profile_id, transcript = excluded.transcript",
            params![
                s.key, s.agent, s.cwd, s.title, s.level, s.model, s.effort, s.branch, s.parent, s.archived, s.perm_mode, s.last_activity, s.role, s.card_id,
                s.worktree, s.acp_id, s.last_seq, s.profile_id, s.transcript
            ],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, key: &str) -> Result<()> {
        self.conn.execute("DELETE FROM sessions WHERE key = ?1", [key])?;
        Ok(())
    }

    /// Sessions in the user's order (`ord`), then newest first.
    pub fn sessions(&self) -> Result<Vec<SessionRow>> {
        let mut st = self.conn.prepare(
            "SELECT key, agent, cwd, title, level, model, effort, branch, parent, archived, perm_mode, last_activity, role, card_id, worktree, acp_id, last_seq, profile_id, transcript
             FROM sessions ORDER BY ord ASC, last_activity DESC",
        )?;
        let rows = st.query_map([], |r| {
            Ok(SessionRow {
                key: r.get(0)?,
                agent: r.get(1)?,
                cwd: r.get(2)?,
                title: r.get(3)?,
                level: r.get(4)?,
                model: r.get(5)?,
                effort: r.get(6)?,
                branch: r.get(7)?,
                parent: r.get(8)?,
                archived: r.get(9)?,
                perm_mode: r.get(10)?,
                last_activity: r.get(11)?,
                role: r.get(12)?,
                card_id: r.get(13)?,
                worktree: r.get(14)?,
                acp_id: r.get(15)?,
                last_seq: r.get(16)?,
                profile_id: r.get(17)?,
                transcript: r.get(18)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Saves the sidebar order: `keys` first to last.
    pub fn set_order(&mut self, keys: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for (n, k) in keys.iter().enumerate() {
            tx.execute("UPDATE sessions SET ord = ?1 WHERE key = ?2", params![n as i64, k])?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---- kanban ---------------------------------------------------------------

    pub fn add_card(&self, c: &NewCard) -> Result<i64> {
        let lane = c.lane.as_deref().unwrap_or("inbox");
        check_lane(lane)?;
        let t = now();
        self.conn.execute(
            "INSERT INTO cards(project, title, spec, lane, urgent, external_id, note, budget_tokens, created_at, updated_at) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            params![c.project, c.title, c.spec, lane, c.urgent, c.external_id, c.note, c.budget_tokens, t],
        )?;
        let id = self.conn.last_insert_rowid();
        self.log(id, "move", &format!("created in {lane}"))?;
        tracing::info!(id, project = %c.project, title = %c.title, lane, urgent = c.urgent, "card added");
        Ok(id)
    }

    /// Creates the card, or updates title/spec/urgent/note of the one with the same
    /// `external_id` (outside trackers sync through this). Returns the card id.
    pub fn upsert_external(&self, c: &NewCard) -> Result<i64> {
        let Some(ext) = &c.external_id else { return self.add_card(c) };
        let found: Option<i64> = self.conn.query_row("SELECT id FROM cards WHERE external_id = ?1", [ext], |r| r.get(0)).optional()?;
        match found {
            Some(id) => {
                self.conn.execute(
                    "UPDATE cards SET title = ?2, spec = ?3, urgent = ?4, note = COALESCE(?5, note), updated_at = ?6 WHERE id = ?1",
                    params![id, c.title, c.spec, c.urgent, c.note, now()],
                )?;
                Ok(id)
            }
            None => self.add_card(c),
        }
    }

    pub fn card(&self, id: i64) -> Result<Card> {
        self.conn.query_row(&format!("SELECT {CARD_COLS} FROM cards WHERE id = ?1"), [id], card_row).optional()?.ok_or(DbError::NoCard(id))
    }

    /// Cards of a project (all projects when `None`), urgent first, then oldest first.
    pub fn cards(&self, project: Option<&str>) -> Result<Vec<Card>> {
        let mut st = self.conn.prepare(&format!("SELECT {CARD_COLS} FROM cards WHERE ?1 IS NULL OR project = ?1 ORDER BY urgent DESC, created_at ASC, id ASC"))?;
        let rows = st.query_map([project], card_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Moves a card. A worker passes its lease epoch: an old epoch is refused.
    pub fn move_card(&self, id: i64, lane: &str, epoch: Option<i64>, note: Option<&str>) -> Result<Card> {
        check_lane(lane)?;
        let card = self.card(id)?;
        if let Some(e) = epoch
            && e != card.lease_epoch
        {
            return Err(DbError::Fenced { card: id, given: e, current: card.lease_epoch });
        }
        self.conn.execute("UPDATE cards SET lane = ?2, note = COALESCE(?3, note), updated_at = ?4 WHERE id = ?1", params![id, lane, note, now()])?;
        self.log(id, "move", &match note {
            Some(n) => format!("{} → {lane}: {n}", card.lane),
            None => format!("{} → {lane}", card.lane),
        })?;
        tracing::info!(id, from = %card.lane, to = lane, "card moved");
        self.card(id)
    }

    /// Gives the card to a worker session for `ttl`; bumps the epoch (fencing token).
    pub fn lease(&self, id: i64, session_key: &str, branch: Option<&str>, worktree: Option<&str>, ttl: Duration) -> Result<i64> {
        let t = now();
        self.conn.execute(
            "UPDATE cards SET session_key = ?2, branch = COALESCE(?3, branch), worktree = COALESCE(?4, worktree), lease_epoch = lease_epoch + 1,
               lease_until = ?5, heartbeat_at = ?6, attempts = attempts + 1, lane = CASE WHEN lane = 'inbox' THEN 'building' ELSE lane END, updated_at = ?6
             WHERE id = ?1",
            params![id, session_key, branch, worktree, t + ttl.as_secs() as i64, t],
        )?;
        let card = self.card(id)?;
        self.log(id, "lease", &format!("leased to {session_key} (epoch {}, attempt {})", card.lease_epoch, card.attempts))?;
        Ok(card.lease_epoch)
    }

    /// Renews a lease; false when the epoch is stale (the worker lost the card).
    pub fn heartbeat(&self, id: i64, epoch: i64, ttl: Duration) -> Result<bool> {
        let t = now();
        let n = self.conn.execute(
            "UPDATE cards SET heartbeat_at = ?3, lease_until = ?4 WHERE id = ?1 AND lease_epoch = ?2 AND session_key IS NOT NULL",
            params![id, epoch, t, t + ttl.as_secs() as i64],
        )?;
        Ok(n == 1)
    }

    /// Ends a lease (worker done or gone): the card keeps its lane.
    pub fn release(&self, id: i64) -> Result<()> {
        self.conn.execute("UPDATE cards SET session_key = NULL, lease_until = NULL, updated_at = ?2 WHERE id = ?1", params![id, now()])?;
        Ok(())
    }

    /// Cards whose lease ran out: back to `inbox` without a holder, epoch bumped so the
    /// old worker is fenced off. Returns their ids.
    pub fn expire_leases(&self, at: i64) -> Result<Vec<i64>> {
        let ids: Vec<i64> = {
            let mut st = self.conn.prepare("SELECT id FROM cards WHERE lease_until IS NOT NULL AND lease_until < ?1 AND lane IN ('building', 'validating')")?;
            st.query_map([at], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        for id in &ids {
            self.conn.execute(
                "UPDATE cards SET lane = 'inbox', session_key = NULL, lease_until = NULL, lease_epoch = lease_epoch + 1, updated_at = ?2 WHERE id = ?1",
                params![id, at],
            )?;
            self.log(*id, "lease", "lease expired: back to inbox")?;
            tracing::warn!(id, "card lease expired");
        }
        Ok(ids)
    }

    /// Cards in `needs_you` (which never expire) whose holder session is archived or gone:
    /// the lease ends so they stop holding a WIP slot; the card keeps its lane. Returns their ids.
    pub fn release_orphaned_leases(&self) -> Result<Vec<i64>> {
        let ids: Vec<i64> = {
            let mut st = self.conn.prepare(
                "SELECT id FROM cards WHERE lane = 'needs_you' AND session_key IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.key = cards.session_key AND s.archived = 0)",
            )?;
            st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        for id in &ids {
            self.release(*id)?;
            self.log(*id, "lease", "its worker was archived or removed: lease released")?;
            tracing::info!(id, "orphaned lease released");
        }
        Ok(ids)
    }

    pub fn add_spent(&self, id: i64, tokens: i64) -> Result<()> {
        self.conn.execute("UPDATE cards SET spent_tokens = spent_tokens + ?2 WHERE id = ?1", params![id, tokens])?;
        Ok(())
    }

    /// Appends to the card's history; `kind` "decision" is the decision log.
    pub fn log(&self, card_id: i64, kind: &str, text: &str) -> Result<()> {
        self.conn.execute("INSERT INTO card_events(card_id, at, kind, text) VALUES(?1, ?2, ?3, ?4)", params![card_id, now(), kind, text])?;
        Ok(())
    }

    pub fn events(&self, card_id: i64) -> Result<Vec<CardEvent>> {
        let mut st = self.conn.prepare("SELECT id, card_id, at, kind, text FROM card_events WHERE card_id = ?1 ORDER BY id")?;
        let rows = st.query_map([card_id], |r| Ok(CardEvent { id: r.get(0)?, card_id: r.get(1)?, at: r.get(2)?, kind: r.get(3)?, text: r.get(4)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The project's cards that count as WIP ([`Card::in_wip`]).
    pub fn wip(&self, project: &str) -> Result<i64> {
        Ok(i64::try_from(self.cards(Some(project))?.iter().filter(|c| c.in_wip()).count()).unwrap_or(i64::MAX))
    }

    // ---- card dependencies (ADR 0019) ----------------------------------------

    /// Direct dependencies of `card_id`, sorted ascending.
    pub fn card_deps(&self, card_id: i64) -> Result<Vec<i64>> {
        let mut st = self.conn.prepare("SELECT depends_on FROM card_deps WHERE card_id = ?1 ORDER BY depends_on ASC")?;
        let rows = st.query_map([card_id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Cards that directly depend on `card_id`, sorted ascending.
    pub fn card_dependents(&self, card_id: i64) -> Result<Vec<i64>> {
        let mut st = self.conn.prepare("SELECT card_id FROM card_deps WHERE depends_on = ?1 ORDER BY card_id ASC")?;
        let rows = st.query_map([card_id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Dependencies of `card_id` whose lane is not `"done"`: `(dep_id, lane)`.
    pub fn open_blockers(&self, card_id: i64) -> Result<Vec<(i64, String)>> {
        let mut st = self.conn.prepare(
            "SELECT c.id, c.lane FROM card_deps d JOIN cards c ON c.id = d.depends_on
             WHERE d.card_id = ?1 AND c.lane != 'done' ORDER BY c.id ASC",
        )?;
        let rows = st.query_map([card_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Replaces the dependencies of `card_id`, rejecting self-dependencies and cycles.
    pub fn set_card_deps(&mut self, card_id: i64, deps: &[i64]) -> Result<()> {
        let mut unique: Vec<i64> = deps.to_vec();
        unique.sort_unstable();
        unique.dedup();
        for &dep in &unique {
            if dep == card_id {
                return Err(DbError::BadDep { card: card_id, depends_on: dep, reason: "a card cannot depend on itself" });
            }
            if self.card(dep).is_err() {
                return Err(DbError::NoCard(dep));
            }
            // BFS from `dep` through existing edges to ensure `card_id` is not reachable.
            let mut visited = std::collections::HashSet::new();
            let mut queue = std::collections::VecDeque::from([dep]);
            while let Some(cur) = queue.pop_front() {
                if !visited.insert(cur) {
                    continue;
                }
                for next in self.card_deps(cur)? {
                    if next == card_id {
                        return Err(DbError::BadDep { card: card_id, depends_on: dep, reason: "would create a dependency cycle" });
                    }
                    queue.push_back(next);
                }
            }
        }
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM card_deps WHERE card_id = ?1", [card_id])?;
        for &dep in &unique {
            tx.execute("INSERT INTO card_deps(card_id, depends_on) VALUES(?1, ?2)", params![card_id, dep])?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---- night shift ----------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn create_night_shift(
        &self,
        project: &str,
        staging_branch: &str,
        max_budget_usd: f64,
        max_minutes: i64,
        max_failures: i64,
        protected_paths: &[String],
    ) -> Result<i64> {
        let prot = protected_paths.join("\n");
        self.conn.execute(
            "INSERT INTO night_shifts(project, staging_branch, status, max_budget_usd, max_minutes, max_failures, protected_paths, started_at)
             VALUES(?1, ?2, 'running', ?3, ?4, ?5, ?6, ?7)",
            params![project, staging_branch, max_budget_usd, max_minutes, max_failures, prot, now()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_night_shift(
        &self,
        id: i64,
        status: &str,
        cards_completed: i64,
        cards_failed: i64,
        spent_usd: f64,
        summary: Option<&str>,
    ) -> Result<()> {
        let ended_at = if status == "running" { None } else { Some(now()) };
        self.conn.execute(
            "UPDATE night_shifts SET status = ?2, cards_completed = ?3, cards_failed = ?4, spent_usd = ?5, summary = COALESCE(?6, summary), ended_at = COALESCE(?7, ended_at) WHERE id = ?1",
            params![id, status, cards_completed, cards_failed, spent_usd, summary, ended_at],
        )?;
        Ok(())
    }

    pub fn latest_night_shift(&self, project: &str) -> Result<Option<NightShiftRun>> {
        let mut list = self.night_shifts(project)?;
        Ok(if list.is_empty() { None } else { Some(list.remove(0)) })
    }

    pub fn night_shifts(&self, project: &str) -> Result<Vec<NightShiftRun>> {
        let mut st = self.conn.prepare(
            "SELECT id, project, staging_branch, status, max_budget_usd, max_minutes, max_failures, protected_paths, cards_completed, cards_failed, spent_usd, summary, started_at, ended_at
             FROM night_shifts WHERE project = ?1 ORDER BY id DESC LIMIT 20",
        )?;
        let rows = st.query_map([project], |r| {
            let prot_raw: String = r.get(7)?;
            let protected_paths = prot_raw
                .lines()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            Ok(NightShiftRun {
                id: r.get(0)?,
                project: r.get(1)?,
                staging_branch: r.get(2)?,
                status: r.get(3)?,
                max_budget_usd: r.get(4)?,
                max_minutes: r.get(5)?,
                max_failures: r.get(6)?,
                protected_paths,
                cards_completed: r.get(8)?,
                cards_failed: r.get(9)?,
                spent_usd: r.get(10)?,
                summary: r.get(11)?,
                started_at: r.get(12)?,
                ended_at: r.get(13)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

/// An autonomous Night Shift execution record with guardrails and Morning Briefing summary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NightShiftRun {
    pub id: i64,
    pub project: String,
    pub staging_branch: String,
    pub status: String,
    pub max_budget_usd: f64,
    pub max_minutes: i64,
    pub max_failures: i64,
    pub protected_paths: Vec<String>,
    pub cards_completed: i64,
    pub cards_failed: i64,
    pub spent_usd: f64,
    pub summary: Option<String>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
}

/// One benchmark run of one task by one agent setup.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BenchRun {
    pub suite_run: String,
    pub at: i64,
    pub task: String,
    pub agent: String,
    pub passed: bool,
    pub secs: f64,
    pub tokens: i64,
    pub cost: Option<f64>,
    pub turns: i64,
    pub moe_commit: Option<String>,
    pub note: Option<String>,
}

impl Db {
    pub fn add_bench_run(&self, r: &BenchRun) -> Result<()> {
        self.conn.execute(
            "INSERT INTO bench_runs(suite_run, at, task, agent, passed, secs, tokens, cost, turns, moe_commit, note) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![r.suite_run, r.at, r.task, r.agent, r.passed, r.secs, r.tokens, r.cost, r.turns, r.moe_commit, r.note],
        )?;
        Ok(())
    }

    /// Runs of `task` by `agent` from earlier suite runs, newest first.
    pub fn previous_bench(&self, task: &str, agent: &str, not_suite: &str, limit: usize) -> Result<Vec<BenchRun>> {
        let mut st = self.conn.prepare(
            "SELECT suite_run, at, task, agent, passed, secs, tokens, cost, turns, moe_commit, note FROM bench_runs
             WHERE task = ?1 AND agent = ?2 AND suite_run != ?3 ORDER BY at DESC, id DESC LIMIT ?4",
        )?;
        let rows = st.query_map(params![task, agent, not_suite, limit as i64], |r| {
            Ok(BenchRun {
                suite_run: r.get(0)?,
                at: r.get(1)?,
                task: r.get(2)?,
                agent: r.get(3)?,
                passed: r.get(4)?,
                secs: r.get(5)?,
                tokens: r.get(6)?,
                cost: r.get(7)?,
                turns: r.get(8)?,
                moe_commit: r.get(9)?,
                note: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(db: &Db, title: &str, urgent: bool) -> i64 {
        db.add_card(&NewCard { project: "p".into(), title: title.into(), urgent, ..Default::default() }).unwrap()
    }

    #[test]
    fn sessions_round_trip_and_order() {
        let mut db = Db::memory().unwrap();
        for k in ["a", "b"] {
            db.save_session(&SessionRow { key: k.into(), agent: "claude".into(), cwd: "/x".into(), perm_mode: "default".into(), role: "chat".into(), transcript: "{}".into(), ..Default::default() }).unwrap();
        }
        db.set_order(&["b".into(), "a".into()]).unwrap();
        let keys: Vec<String> = db.sessions().unwrap().into_iter().map(|s| s.key).collect();
        assert_eq!(keys, ["b", "a"]);
        db.delete_session("b").unwrap();
        assert_eq!(db.sessions().unwrap().len(), 1);
    }

    #[test]
    fn urgent_cards_first_and_bad_lane_refused() {
        let db = Db::memory().unwrap();
        card(&db, "slow", false);
        let hot = card(&db, "prod down", true);
        assert_eq!(db.cards(Some("p")).unwrap()[0].id, hot);
        assert!(matches!(db.move_card(hot, "nope", None, None), Err(DbError::BadLane { .. })));
    }

    #[test]
    fn lease_fences_old_epoch_and_expires() {
        let db = Db::memory().unwrap();
        let id = card(&db, "x", false);
        let e1 = db.lease(id, "w1", Some("moe/x"), None, Duration::from_secs(60)).unwrap();
        assert_eq!(db.card(id).unwrap().lane, "building");
        assert_eq!(db.wip("p").unwrap(), 1);
        assert!(db.heartbeat(id, e1, Duration::from_secs(60)).unwrap());
        // The lease runs out: the card goes back and the old epoch can no longer write.
        assert_eq!(db.expire_leases(now() + 3600).unwrap(), vec![id]);
        assert_eq!(db.card(id).unwrap().lane, "inbox");
        assert!(!db.heartbeat(id, e1, Duration::from_secs(60)).unwrap());
        assert!(matches!(db.move_card(id, "ready", Some(e1), None), Err(DbError::Fenced { .. })));
        let e2 = db.lease(id, "w2", None, None, Duration::from_secs(60)).unwrap();
        assert!(e2 > e1);
        assert_eq!(db.move_card(id, "validating", Some(e2), Some("tests pass")).unwrap().lane, "validating");
        assert!(db.events(id).unwrap().iter().any(|e| e.kind == "lease"));
    }

    #[test]
    fn wip_counts_leased_cards_waiting_on_the_user() {
        let db = Db::memory().unwrap();
        let ttl = Duration::from_secs(60);
        let blocked = card(&db, "blocked", false);
        db.lease(blocked, "w1", None, None, ttl).unwrap();
        db.move_card(blocked, "needs_you", None, Some("disk full")).unwrap();
        assert_eq!(db.wip("p").unwrap(), 1, "needs_you with a lease counts");
        let shipped = card(&db, "shipped", false);
        db.lease(shipped, "w2", None, None, ttl).unwrap();
        db.move_card(shipped, "done", None, None).unwrap();
        assert_eq!(db.wip("p").unwrap(), 1, "done does not count");
        let asked = card(&db, "asked", false);
        db.move_card(asked, "needs_you", None, None).unwrap();
        assert_eq!(db.wip("p").unwrap(), 1, "needs_you without a lease does not count");
        db.release(blocked).unwrap();
        assert_eq!(db.wip("p").unwrap(), 0);
    }

    #[test]
    fn archived_or_removed_workers_free_their_needs_you_cards() {
        let db = Db::memory().unwrap();
        let ttl = Duration::from_secs(60);
        let worker = |k: &str, archived: bool| SessionRow { key: k.into(), agent: "claude".into(), cwd: "/x".into(), perm_mode: "default".into(), role: "worker".into(), transcript: "{}".into(), archived, ..Default::default() };
        let held = |title: &str, key: &str, lane: &str| {
            let id = card(&db, title, false);
            db.lease(id, key, None, None, ttl).unwrap();
            db.move_card(id, lane, None, None).unwrap();
            id
        };
        db.save_session(&worker("live", false)).unwrap();
        db.save_session(&worker("arch", false)).unwrap();
        let waiting = held("waiting", "live", "needs_you");
        let archived = held("archived", "arch", "needs_you");
        let removed = held("removed", "gone", "needs_you");
        let building = held("building", "gone", "building");
        assert_eq!(db.release_orphaned_leases().unwrap(), vec![removed]);
        db.save_session(&worker("arch", true)).unwrap();
        assert_eq!(db.release_orphaned_leases().unwrap(), vec![archived]);
        assert_eq!(db.card(archived).unwrap().lane, "needs_you", "the card keeps its lane");
        assert!(db.card(waiting).unwrap().session_key.is_some(), "a live worker keeps its card");
        assert!(db.card(building).unwrap().session_key.is_some(), "building leases expire on their own");
        assert_eq!(db.wip("p").unwrap(), 2);
    }

    #[test]
    fn bench_runs_compare_with_earlier_suites_only() {
        let db = Db::memory().unwrap();
        let run = |suite: &str, at: i64, passed: bool| BenchRun { suite_run: suite.into(), at, task: "t".into(), agent: "claude".into(), passed, secs: 1.0, ..Default::default() };
        db.add_bench_run(&run("a", 1, false)).unwrap();
        db.add_bench_run(&run("b", 2, true)).unwrap();
        let prev = db.previous_bench("t", "claude", "b", 5).unwrap();
        assert_eq!(prev.len(), 1);
        assert!(!prev[0].passed);
    }

    #[test]
    fn external_upsert_updates_in_place() {
        let db = Db::memory().unwrap();
        let mut c = NewCard { project: "p".into(), title: "a".into(), external_id: Some("backboard:1".into()), ..Default::default() };
        let id = db.upsert_external(&c).unwrap();
        c.title = "b".into();
        assert_eq!(db.upsert_external(&c).unwrap(), id);
        assert_eq!(db.card(id).unwrap().title, "b");
    }

    #[test]
    fn platform_dirs_are_non_empty_and_distinct() {
        let home = home_dir();
        let data = data_dir();
        let cache = cache_dir();
        let logs = logs_dir();
        assert!(!home.as_os_str().is_empty());
        assert!(!data.as_os_str().is_empty());
        assert_ne!(data, cache);
        assert_ne!(data, logs);
        assert_ne!(cache, logs);
        assert!(default_path().starts_with(&data));
    }

    #[test]
    fn card_dependencies_block_until_done_and_reject_cycles() {
        let mut db = Db::memory().unwrap();
        let a = db.add_card(&NewCard { project: "p".into(), title: "a".into(), ..Default::default() }).unwrap();
        let b = db.add_card(&NewCard { project: "p".into(), title: "b".into(), ..Default::default() }).unwrap();
        let c = db.add_card(&NewCard { project: "p".into(), title: "c".into(), ..Default::default() }).unwrap();
        assert!(db.set_card_deps(a, &[a]).is_err(), "self-dependency rejected");
        db.set_card_deps(b, &[a]).unwrap();
        db.set_card_deps(c, &[b]).unwrap();
        assert!(db.set_card_deps(a, &[c]).is_err(), "cycle a->c->b->a rejected");
        assert_eq!(db.card_deps(b).unwrap(), vec![a]);
        assert_eq!(db.card_dependents(a).unwrap(), vec![b]);
        assert_eq!(db.open_blockers(b).unwrap(), vec![(a, "inbox".into())]);
        db.move_card(a, "done", None, None).unwrap();
        assert!(db.open_blockers(b).unwrap().is_empty(), "done dependency unblocks");
    }

    #[test]
    fn night_shifts_round_trip() {
        let db = Db::memory().unwrap();
        let prot = vec![".env".into(), "migrations/".into()];
        let id = db.create_night_shift("/proj", "moe/night-shift-1", 12.5, 240, 2, &prot).unwrap();
        let run = db.latest_night_shift("/proj").unwrap().expect("run inserted");
        assert_eq!(run.id, id);
        assert_eq!(run.status, "running");
        assert_eq!(run.protected_paths, prot);

        db.update_night_shift(id, "paused", 3, 1, 4.25, Some("Briefing ready")).unwrap();
        let updated = db.latest_night_shift("/proj").unwrap().unwrap();
        assert_eq!(updated.status, "paused");
        assert_eq!(updated.cards_completed, 3);
        assert_eq!(updated.cards_failed, 1);
        assert!((updated.spent_usd - 4.25).abs() < 1e-6);
        assert_eq!(updated.summary.as_deref(), Some("Briefing ready"));
        assert!(updated.ended_at.is_some());
    }
}

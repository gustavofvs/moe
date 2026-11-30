//! Moe's state and behaviour: sessions, sending prompts, folding agent events, the
//! orchestrator's follow-ups, Backboard sync and the sessions MCP.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui::{AppContext as _, ClipboardEntry, ClipboardItem, Context, Entity, FocusHandle, ScrollHandle, Subscription, Window, actions};
use gpui_component::input::{InputEvent, TextareaState};
use gpui_component::WindowExt as _;
use moe_acp::{AgentKind, Client, Event};
use moe_core::orchestrator::{self, Decision, StopWhy};
use moe_plugins::wit;
use moe_core::{Img, Item, Level, Next};
use moe_i18n::{I18n, Lang};
use serde_json::{Value, json};

use crate::session::{PendingMessage, Session, git_branch, parse_models};
use crate::settings::Settings;

actions!(moe, [NewSession, Stop, ToggleSidebar, ToggleInspector, ToggleLang, OpenFolder, AttachImage, CopyLast, OpenSettings, Quit, Hide, HideOthers, ShowAll, FocusComposer, GoBack, GoForward, RenameSession, ForkSession, ArchiveSession, DeleteSession, Minimize, Zoom, OpenLogs, OpenPluginsDir, OpenBoard, RestartMoe, ShowTerminal, ShowBrowser, ShowSide, ShowChanges, ToggleSideArea, AskUp, AskDown, AskEnter, AskSubmit, ClearSelection]);

/// Picks option N (0-based) of the question card on screen; N = option count is "Other".
#[derive(Clone, gpui::Action, PartialEq, Eq)]
#[action(namespace = moe, no_json)]
pub struct AskPick(pub usize);

/// How much of the work the chat shows (Claude's "transcript view").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranscriptView {
    Normal,
    /// Thinking stays open.
    Thinking,
    /// Thinking and every step group stay open.
    Verbose,
}

/// A git worktree of a project: its folder and branch.
#[derive(Clone, Debug, PartialEq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
}

pub struct Moe {
    pub i18n: I18n,
    pub sessions: Vec<Session>,
    pub current: Option<u64>,
    next_id: u64,
    pub composer: Entity<TextareaState>,
    pub attachments: Vec<Img>,
    pub agent: AgentKind,
    pub cwd: PathBuf,
    pub level: Level,
    pub sidebar_open: bool,
    pub sidebar_anim: u64,
    /// Project folders, like Claude Desktop's projects; sessions group under them by cwd.
    pub projects: Vec<PathBuf>,
    pub collapsed: HashSet<PathBuf>,
    /// Worktrees found per project (`git worktree list`), main checkout excluded.
    pub worktrees: HashMap<PathBuf, Vec<Worktree>>,
    /// Projects whose discovered worktrees are expanded.
    pub show_worktrees: HashSet<PathBuf>,
    pub inspector_open: bool,
    pub inspector_anim: u64,
    /// Show thinking expanded (Claude's "thinking" transcript view), not just while streaming.
    pub thinking_expanded: bool,
    /// Claude's --thinking-display: summarized, highlights or omitted.
    pub thinking_display: String,
    /// Permission mode for the next new session.
    pub new_perm_mode: String,
    /// Model/effort picked before the next session exists.
    pub new_model: Option<String>,
    pub new_effort: Option<String>,
    /// Startup screen until plugins are ready.
    pub booting: bool,
    pub boot_started: Instant,
    /// Back/forward through visited sessions.
    nav: Vec<u64>,
    nav_pos: usize,
    pub view_mode: TranscriptView,
    /// Session whose title is being edited, and its input.
    pub renaming: Option<u64>,
    pub rename_input: Entity<gpui_component::input::InputState>,
    /// `AskUserQuestion`'s "Other" field (one question card waits at a time); its text lives per question in the item.
    pub ask_other: Entity<gpui_component::input::InputState>,
    /// The question card's focus, for its keys (1-9, ↑/↓, Enter, ⌘Enter).
    pub ask_focus: FocusHandle,
    /// Session whose new question card takes focus on the next render, if the composer is empty.
    pub ask_autofocus: Option<u64>,
    /// `caffeinate` keeping the Mac awake while sessions run.
    pub keep_awake: Option<std::process::Child>,
    pub show_archived: bool,
    /// git changes per folder: (added, removed, files).
    pub git_changes: HashMap<PathBuf, (u64, u64, usize)>,
    pub scroll: ScrollHandle,
    /// The chat follows new output. Scrolling up drops it (so a running turn never pulls the
    /// user back down); reaching the bottom again, sending or switching session brings it back.
    pub follow: bool,
    /// True after an explicit jump/session-switch/send until the next render scrolls to bottom.
    pub force_bottom: bool,
    /// Expanded cards: (session id, item index).
    pub open: HashSet<(u64, usize)>,
    pub plugins: moe_plugins::Host,
    pub plugin_overrides: BTreeMap<String, bool>,
    plugin_version: u64,
    pub(crate) toasts: crate::toast::Toasts,
    textures: HashMap<usize, Arc<gpui::Image>>,
    segments_cache: HashMap<(u64, usize), (usize, Arc<Vec<moe_core::Segment>>)>,
    composer_empty: bool,
    notify_scheduled: bool,
    pub selected_sessions: HashSet<u64>,
    pub last_selected_session: Option<u64>,
    ticking: bool,
    pub focus: FocusHandle,
    _subs: Vec<Subscription>,
    /// The project whose kanban board fills the main area (orchestrator mode).
    pub board: Option<PathBuf>,
    pub board_version: u64,
    /// Cached board cards by id (refreshed on startup and board changes) for `#<id>` hover previews.
    pub cards_by_id: Arc<HashMap<i64, moe_db::Card>>,
    /// Claude plan rate limits (5h session, 7d weekly) from `/api/oauth/usage` and `rate_limit_event`.
    pub claude_limits: Option<crate::limits::PlanLimits>,
    limits_fetched: Option<Instant>,
    limits_in_flight: bool,
    /// [moe] notes waiting for a busy coordinator, per coordinator session.
    pub coord_queue: HashMap<u64, Vec<String>>,
    /// A card is being merged (merges are serial).
    pub integrating: bool,
    /// The composer starts with "/": the command list is showing.
    pub slash_open: bool,
    /// Each session's tile layout (chat + panes), and the side column's last size.
    pub layouts: HashMap<u64, crate::tiles::Layout>,
    pub pane_flex: f32,
    pub panels: crate::panels::Panels,
    /// Each project's icon file (discovered like Orca, remote ones cached on disk).
    pub project_icons: HashMap<PathBuf, Option<PathBuf>>,
    /// The user's display names and icons for projects (Editar projeto).
    pub project_names: BTreeMap<String, String>,
    pub custom_icons: BTreeMap<String, String>,
    /// Cached from `~/.claude/settings.json` (`idleCompaction` / `autoCompactEnabled`, defaults true).
    pub idle_compaction_enabled: bool,
}

/// What a sessions-MCP call wants from the UI thread.
pub struct McpCall {
    pub req: moe_mcp::Request,
    pub reply: moe_mcp::Reply,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QueueAction {
    Edit,
    TakeBack,
    SendNow,
    Remove,
}

impl Moe {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let s = Settings::load();
        let lang = s.lang.as_deref().and_then(Lang::from_code).unwrap_or_else(Lang::detect);
        let i18n = I18n::new(lang);
        let composer = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 12).submit_on_enter(true).placeholder(i18n.t("composer-placeholder")));
        let subs = vec![
            cx.subscribe_in(&composer, window, |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { shift: false, secondary } => this.submit_message(window, *secondary, cx),
                // The "/" command list follows what is typed; avoid full-window repaints on every keystroke.
                InputEvent::Change => {
                    let val = input.read(cx).value();
                    let empty = val.trim().is_empty();
                    let slash = val.starts_with('/');
                    let empty_changed = empty != this.composer_empty;
                    this.composer_empty = empty;
                    let slash_changed = slash || this.slash_open;
                    if slash_changed {
                        this.slash_open = slash;
                    }
                    if empty_changed || slash_changed {
                        cx.notify();
                    }
                }
                _ => {}
            }),
        ];
        let side_placeholder = i18n.t("side-placeholder");
        let ask_placeholder = i18n.t("ask-other-placeholder");
        let plugins = moe_plugins::Host::start(&builtin_plugins_dir(), &moe_plugins::plugins_dir(), &s.plugins, lang.code());
        let cwd = s.cwd.clone().filter(|p| p.is_dir()).unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default());
        let mut me = Moe {
            i18n,
            sessions: vec![],
            current: None,
            next_id: 1,
            composer,
            attachments: vec![],
            agent: s.agent.as_deref().and_then(AgentKind::from_code).unwrap_or(AgentKind::Claude),
            cwd,
            level: s.level.as_deref().and_then(|l| Level::ALL.into_iter().find(|x| x.code() == l)).unwrap_or_default(),
            sidebar_open: s.sidebar.unwrap_or(true),
            sidebar_anim: 0,
            projects: s.projects.clone(),
            collapsed: HashSet::new(),
            worktrees: HashMap::new(),
            show_worktrees: HashSet::new(),
            inspector_open: s.inspector.unwrap_or(true),
            inspector_anim: 0,
            thinking_expanded: s.thinking.unwrap_or(false),
            thinking_display: s.thinking_display.clone().unwrap_or_else(|| "summarized".into()),
            new_model: None,
            new_perm_mode: s.perm_mode.clone().unwrap_or_else(|| "default".into()),
            new_effort: None,
            booting: true,
            boot_started: Instant::now(),
            nav: vec![],
            nav_pos: 0,
            view_mode: TranscriptView::Normal,
            renaming: None,
            rename_input: cx.new(|cx| gpui_component::input::InputState::new(window, cx)),
            ask_other: cx.new(|cx| gpui_component::input::InputState::new(window, cx).placeholder(ask_placeholder)),
            ask_focus: cx.focus_handle(),
            ask_autofocus: None,
            keep_awake: None,
            show_archived: false,
            git_changes: HashMap::new(),
            scroll: ScrollHandle::new(),
            follow: true,
            force_bottom: true,
            open: HashSet::new(),
            plugins,
            plugin_overrides: s.plugins.clone(),
            plugin_version: 0,
            toasts: Default::default(),
            textures: HashMap::new(),
            segments_cache: HashMap::new(),
            composer_empty: true,
            notify_scheduled: false,
            selected_sessions: HashSet::new(),
            last_selected_session: None,
            ticking: false,
            focus: cx.focus_handle(),
            _subs: subs,
            board: None,
            board_version: 0,
            cards_by_id: Arc::new(load_cards_map()),
            claude_limits: None,
            limits_fetched: None,
            limits_in_flight: false,
            coord_queue: HashMap::new(),
            integrating: false,
            slash_open: false,
            layouts: HashMap::new(),
            pane_flex: crate::store::with("pane flex", |db| db.setting("pane_flex")).flatten().and_then(|v| v.parse().ok()).unwrap_or(0.8),
            panels: crate::panels::Panels::new(window, cx, side_placeholder),
            project_icons: HashMap::new(),
            project_names: s.names.clone(),
            custom_icons: s.icons.clone(),
            idle_compaction_enabled: crate::session::idle_compaction_enabled(),
        };
        me.add_project(me.cwd.clone());
        // Sessions from earlier launches, newest first; they reconnect (and resume) on the next message.
        let mut n = me.next_id;
        let saved = crate::store::load_all(|| {
            n += 1;
            n - 1
        });
        me.next_id = n;
        // Already in the user's drag order, newest first among the rest.
        me.sessions = saved;
        // Agents that kept running under their holders while Moe was closed.
        for id in me.sessions.iter().map(|s| s.id).collect::<Vec<_>>() {
            me.reattach(id, cx);
        }
        let subs2 = cx.subscribe_in(&me.rename_input, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } => this.finish_rename(cx),
            InputEvent::Blur => this.finish_rename(cx),
            _ => {}
        });
        me._subs.push(subs2);
        let subs3 = cx.subscribe_in(&me.ask_other, window, |this, input, ev: &InputEvent, window, cx| {
            let Some((sid, idx)) = this.pending_ask() else { return };
            match ev {
                InputEvent::PressEnter { .. } => this.ask(sid, idx, window, cx, moe_core::Permission::next),
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    this.ask(sid, idx, window, cx, |p| {
                        p.set_other(p.page, &text);
                        false
                    });
                }
                _ => {}
            }
        });
        me._subs.push(subs3);
        for p in me.projects.clone() {
            me.discover_worktrees(p, cx);
        }
        me.start_mcp_listener(cx);
        // Plugins run on their own thread: pick up what they asked for and repaint when they drew.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                if this.update(cx, |this, cx| this.pump_plugins(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // Side chat and browser address bar: Enter sends / loads.
        let (side_in, web_in) = (me.panels.side_input.clone(), me.panels.web_url.clone());
        me._subs.push(cx.subscribe_in(&side_in, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = ev {
                this.side_send(window, cx);
            }
        }));
        me._subs.push(cx.subscribe_in(&web_in, window, |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.web_go(cx);
            }
        }));
        // Orchestrator rails: renew active workers' leases, expire silent ones.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(60)).await;
                if this.update(cx, |this, cx| this.leases_tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let composer = me.composer.clone();
        cx.defer_in(window, move |_, window, cx| composer.update(cx, |s, cx| s.focus(window, cx)));
        me
    }

    pub fn save_settings(&self) {
        Settings {
            lang: Some(self.i18n.lang.code().into()),
            agent: Some(self.agent.code().into()),
            cwd: Some(self.cwd.clone()),
            level: Some(self.level.code().into()),
            projects: self.projects.clone(),
            plugins: self.plugin_overrides.clone(),
            thinking: Some(self.thinking_expanded),
            thinking_display: Some(self.thinking_display.clone()),
            perm_mode: Some(self.new_perm_mode.clone()),
            inspector: Some(self.inspector_open),
            sidebar: Some(self.sidebar_open),
            names: self.project_names.clone(),
            icons: self.custom_icons.clone(),
        }
        .save();
    }

    /// Adds a project folder (no-op when known, or a worker's worktree) and remembers it.
    pub fn add_project(&mut self, p: PathBuf) {
        if !self.projects.contains(&p) && !crate::orchestra::is_worker_worktree(&p) {
            tracing::info!(project = %p.display(), "project added");
            self.projects.push(p);
            self.save_settings();
        }
    }

    /// Finds the project's icon in the background (files first, then the GitHub owner's
    /// avatar, downloaded once into ~/Library/Caches/Moe/icons).
    pub fn discover_icon(&mut self, project: PathBuf, cx: &mut Context<Self>) {
        if self.project_icons.contains_key(&project) {
            return;
        }
        self.project_icons.insert(project.clone(), None);
        let p = project.clone();
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { resolve_icon(&p) }).await;
            this.update(cx, |this, cx| {
                tracing::debug!(project = %project.display(), icon = ?found, "project icon");
                this.project_icons.insert(project, found);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Finds the project's git worktrees in the background.
    pub fn discover_worktrees(&mut self, project: PathBuf, cx: &mut Context<Self>) {
        self.discover_icon(project.clone(), cx);
        let p = project.clone();
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { list_worktrees(&p) }).await;
            this.update(cx, |this, cx| {
                tracing::debug!(project = %project.display(), count = found.len(), "worktrees discovered");
                this.worktrees.insert(project, found);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn can_go(&self, back: bool) -> bool {
        if back { self.nav_pos > 0 } else { self.nav_pos + 1 < self.nav.len() }
    }

    pub fn go(&mut self, back: bool, cx: &mut Context<Self>) {
        if !self.can_go(back) {
            return;
        }
        self.nav_pos = if back { self.nav_pos - 1 } else { self.nav_pos + 1 };
        let id = self.nav[self.nav_pos];
        if self.sessions.iter().any(|s| s.id == id) {
            self.show(id, cx);
        }
    }

    /// Every session to the database (before a restart).
    pub fn save_all(&self) {
        for s in &self.sessions {
            self.save(s.id);
        }
    }

    pub fn save(&self, sid: u64) {
        if let Some(s) = self.sessions.iter().find(|s| s.id == sid) {
            let parent = s.parent.and_then(|p| self.sessions.iter().find(|x| x.id == p)).map(|p| p.key.clone());
            crate::store::save(s, parent.as_deref());
        }
    }

    pub fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.cur() else { return };
        let (id, title) = (s.id, s.display_title().to_string());
        self.renaming = Some(id);
        self.rename_input.update(cx, |st, cx| {
            st.set_value(title, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    fn finish_rename(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.renaming.take() else { return };
        let v = self.rename_input.read(cx).value().trim().to_string();
        if let Some(s) = self.session_mut(id)
            && !v.is_empty()
        {
            tracing::info!(id, title = %v, "session renamed");
            s.title = v;
            s.t.title = None;
        }
        self.save(id);
        cx.notify();
    }

    /// A new session in the same place with the conversation so far as its context.
    pub fn fork(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.cur() else { return };
        let (agent, cwd, items, title) = (s.agent, s.cwd.clone(), s.t.items.clone(), s.display_title().to_string());
        let id = self.create_session(agent, cwd, None, cx);
        if let Some(n) = self.session_mut(id) {
            n.title = format!("{title} (fork)");
            n.t.items = items;
            n.fork_context = true;
        }
        self.select(id, cx);
    }

    /// A new session with the conversation up to (and including) message `idx`.
    pub fn fork_at(&mut self, sid: u64, idx: usize, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter().find(|s| s.id == sid) else { return };
        let (agent, cwd, title) = (s.agent, s.cwd.clone(), s.display_title().to_string());
        let items: Vec<Item> = s.t.items[..=idx.min(s.t.items.len().saturating_sub(1))].to_vec();
        let id = self.create_session(agent, cwd, None, cx);
        if let Some(n) = self.session_mut(id) {
            n.title = format!("{title} (fork)");
            n.t.items = items;
            n.fork_context = true;
        }
        tracing::info!(from = sid, idx, to = id, "forked at message");
        self.select(id, cx);
    }

    /// Sends user message `idx` again as a new turn.
    pub fn retry(&mut self, sid: u64, idx: usize, cx: &mut Context<Self>) {
        let Some(Item::User { text, images, .. }) = self.sessions.iter().find(|s| s.id == sid).and_then(|s| s.t.items.get(idx)).cloned() else { return };
        if self.sessions.iter().any(|s| s.id == sid && s.running) {
            return;
        }
        self.send_user(sid, text, images, cx);
    }

    /// Puts user message `idx` back in the composer to edit and resend.
    pub fn edit_message(&mut self, sid: u64, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Item::User { text, images, .. }) = self.sessions.iter().find(|s| s.id == sid).and_then(|s| s.t.items.get(idx)).cloned() else { return };
        self.attachments = images;
        self.composer.update(cx, |st, cx| {
            st.set_value(text, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    /// The conversation as Markdown on the clipboard.
    pub fn share(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.cur() else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(transcript_markdown(s)));
    }

    pub fn archive(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current else { return };
        if let Some(s) = self.session_mut(id) {
            s.archived = !s.archived;
            // An archived session needs no running agent; unarchiving resumes it on demand.
            if s.archived {
                stop_agent(s);
                s.client = None;
                s.acp_id = None;
                s.running = false;
            }
        }
        self.save(id);
        self.release_orphaned_leases(cx);
        self.current = None;
        cx.notify();
    }

    pub fn delete_current(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current else { return };
        if let Some(s) = self.sessions.iter().find(|s| s.id == id) {
            if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
                c.cancel(a);
            }
            stop_agent(s);
            crate::store::delete(&s.key);
        }
        tracing::info!(id, "session deleted");
        self.sessions.retain(|s| s.id != id);
        self.nav.retain(|n| *n != id);
        self.nav_pos = self.nav.len().saturating_sub(1);
        self.current = None;
        cx.notify();
    }

    /// Keeps the Mac awake while Moe runs (`caffeinate -i -w <pid>`), like Claude's toggle.
    pub fn toggle_keep_awake(&mut self, cx: &mut Context<Self>) {
        match self.keep_awake.take() {
            Some(mut c) => {
                let _ = c.kill();
                tracing::info!("keep awake off");
            }
            None => match std::process::Command::new("caffeinate").args(["-i", "-w", &std::process::id().to_string()]).spawn() {
                Ok(c) => {
                    tracing::info!("keep awake on");
                    self.keep_awake = Some(c);
                }
                Err(e) => tracing::warn!(error = %e, "caffeinate failed"),
            },
        }
        cx.notify();
    }

    /// Opens the session folder in Finder, Terminal or an editor.
    pub fn open_in(&self, app: Option<&str>) {
        let Some(s) = self.cur() else { return };
        let mut c = std::process::Command::new("open");
        if let Some(a) = app {
            c.args(["-a", a]);
        }
        if let Err(e) = c.arg(&s.cwd).spawn() {
            tracing::warn!(?app, error = %e, "open in failed");
        }
    }

    /// Uncommitted changes of a folder, for the inspector (background).
    pub fn refresh_git(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let d = dir.clone();
            let stats = cx.background_executor().spawn(async move { git_changes(&d) }).await;
            this.update(cx, |this, cx| {
                match stats {
                    Some(st) => drop(this.git_changes.insert(dir, st)),
                    None => drop(this.git_changes.remove(&dir)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set_perm_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        tracing::info!(%mode, "permission mode");
        match self.current.and_then(|id| self.sessions.iter_mut().find(|s| s.id == id)) {
            Some(s) => {
                s.perm_mode.clone_from(&mode);
                s.choice_dirty = true;
                // Takes effect now, not on the next message: answer what is already waiting.
                let pending: Vec<usize> = s.t.items.iter().enumerate().filter_map(|(i, it)| matches!(it, Item::Permission(p) if p.answer.is_none()).then_some(i)).collect();
                for i in pending {
                    auto_answer(s, i);
                }
            }
            None => {}
        }
        self.new_perm_mode = mode;
        self.save_settings();
        cx.notify();
    }

    pub fn commit_changes(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current else { return };
        self.send_user(id, "Commit the current changes: review the diff, group them sensibly, write clear commit messages, and commit. Do not push.".into(), vec![], cx);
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
        match self.current.and_then(|id| self.sessions.iter_mut().find(|s| s.id == id)) {
            Some(s) => {
                // Efforts depend on the model: drop one the new model does not offer.
                let keep = effort.filter(|e| model.as_ref().or(s.model.as_ref()).and_then(|m| s.models.iter().find(|x| &x.id == m)).is_none_or(|m| m.efforts.contains(e)));
                s.model = model;
                s.effort = keep;
                s.choice_dirty = true;
            }
            None => {
                self.new_model = model;
                self.new_effort = effort;
            }
        }
        cx.notify();
    }

    /// Starts a session in a worktree folder (it becomes a project row's child).
    pub fn new_in(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.cwd = dir;
        self.current = None;
        self.board = None;
        self.composer.update(cx, |s, cx| s.focus(window, cx));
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
        let title: gpui::SharedString = self.i18n.t("settings").into();
        tracing::info!("settings opened");
        let bg = crate::theme::Pal::of(cx).content;
        // Solid: the theme background is transparent so the window blur shows behind the sidebar.
        window.open_dialog(cx, move |d, _, _| d.bg(bg).title(title.clone()).w(crate::theme::z(820.)).child(gpui::div().h(crate::theme::z(540.)).child(view.clone())));
    }

    /// Picks a project: new sessions start there; the chat shows the empty state for it.
    pub fn select_project(&mut self, p: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.collapsed.remove(&p);
        self.cwd = p;
        self.save_settings();
        self.new_session(window, cx);
    }

    /// Checks out `branch` in the project's main checkout (refused by git when local
    /// changes would be lost; the error shows in a notification).
    pub fn switch_branch(&mut self, project: PathBuf, branch: String, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::WindowExt as _;
        let out = std::process::Command::new("git").arg("-C").arg(&project).args(["switch", &branch]).output();
        match out {
            Ok(o) if o.status.success() => {
                tracing::info!(project = %project.display(), %branch, "branch switched");
                window.push_notification(self.i18n.ta("branch-switched", &[("branch", branch.into())]), cx);
                self.refresh_git(project.clone(), cx);
                self.discover_worktrees(project, cx);
            }
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                tracing::warn!(project = %project.display(), %branch, %err, "branch switch refused");
                window.push_notification(gpui_component::notification::Notification::error(err), cx);
            }
            Err(e) => tracing::error!(error = %e, "git not runnable"),
        }
        cx.notify();
    }

    /// The project's name in the sidebar: the user's, else its folder's.
    pub fn project_name(&self, project: &std::path::Path) -> String {
        self.project_names.get(&project.display().to_string()).cloned().unwrap_or_else(|| project.file_name().map_or_else(|| project.display().to_string(), |n| n.to_string_lossy().into_owned()))
    }

    /// The project's icon: the user's pick, else the discovered one.
    pub fn project_icon_file(&self, project: &std::path::Path) -> Option<PathBuf> {
        self.custom_icons.get(&project.display().to_string()).map(PathBuf::from).filter(|p| p.is_file()).or_else(|| self.project_icons.get(project).cloned().flatten())
    }

    /// Editar projeto: display name (saved on Salvar or Enter) and icon (applied at once).
    pub fn edit_project(&mut self, project: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::{IntoElement as _, ParentElement as _, Styled as _};
        use gpui_component::button::{Button, ButtonVariants as _};
        use gpui_component::{Sizable as _, WindowExt as _};
        let name = self.project_name(&project);
        let input = cx.new(|cx| {
            let mut s = gpui_component::input::InputState::new(window, cx);
            s.set_value(name, window, cx);
            s
        });
        let entity = cx.entity();
        let p = crate::theme::Pal::of(cx);
        let (t_title, t_name, t_icon, t_pick, t_auto, t_save, t_cancel) =
            (self.i18n.t("proj-edit"), self.i18n.t("proj-name"), self.i18n.t("proj-icon"), self.i18n.t("proj-icon-pick"), self.i18n.t("proj-icon-auto"), self.i18n.t("proj-save"), self.i18n.t("proj-cancel"));
        let save = {
            let (entity, input, project) = (entity.clone(), input.clone(), project.clone());
            move |window: &mut Window, cx: &mut gpui::App| {
                let v = input.read(cx).value().trim().to_string();
                let project = project.clone();
                entity.update(cx, |m, cx| m.rename_project(&project, &v, cx));
                window.close_dialog(cx);
            }
        };
        tracing::info!(project = %project.display(), "edit project");
        window.open_dialog(cx, move |d, _, cx| {
            let m = entity.read(cx);
            let icon = m.project_icon_file(&project);
            let (e1, e2, p1, p2) = (entity.clone(), entity.clone(), project.clone(), project.clone());
            let (s1, s2) = (save.clone(), save.clone());
            d.bg(p.content)
                .title(t_title.clone())
                .w(crate::theme::z(460.))
                .child(
                    gpui_component::v_flex()
                        .gap(crate::theme::z(14.))
                        .child(gpui_component::v_flex().gap(crate::theme::z(6.)).child(gpui::div().text_size(crate::theme::z(13.)).text_color(p.muted).child(t_name.clone())).child(gpui_component::input::Input::new(&input)))
                        .child(
                            gpui_component::v_flex().gap(crate::theme::z(6.)).child(gpui::div().text_size(crate::theme::z(13.)).text_color(p.muted).child(t_icon.clone())).child(
                                gpui_component::h_flex()
                                    .gap(crate::theme::z(10.))
                                    .child(match icon {
                                        Some(f) => gpui::img(f).size(crate::theme::z(36.)).rounded(crate::theme::z(8.)).into_any_element(),
                                        None => gpui::div().size(crate::theme::z(36.)).rounded(crate::theme::z(8.)).bg(p.fill).into_any_element(),
                                    })
                                    .child(Button::new("proj-icon-pick").small().label(t_pick.clone()).on_click(move |_, _, cx| e1.update(cx, |m, cx| m.pick_project_icon(p1.clone(), cx))))
                                    .child(Button::new("proj-icon-auto").small().ghost().label(t_auto.clone()).on_click(move |_, _, cx| e2.update(cx, |m, cx| m.set_project_icon(&p2, None, cx)))),
                            ),
                        ),
                )
                .footer(
                    gpui_component::h_flex()
                        .w_full()
                        .justify_end()
                        .gap(crate::theme::z(8.))
                        .child(Button::new("proj-cancel").ghost().label(t_cancel.clone()).on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("proj-save").primary().label(t_save.clone()).on_click(move |_, window, cx| s1(window, cx))),
                )
                .on_ok(move |_, window, cx| {
                    s2(window, cx);
                    true
                })
        });
    }

    pub fn rename_project(&mut self, project: &std::path::Path, name: &str, cx: &mut Context<Self>) {
        let key = project.display().to_string();
        let folder = project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.is_empty() || name == folder {
            self.project_names.remove(&key);
        } else {
            self.project_names.insert(key, name.to_string());
        }
        tracing::info!(project = %project.display(), name, "project renamed");
        self.save_settings();
        cx.notify();
    }

    fn pick_project_icon(&mut self, project: PathBuf, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(self.i18n.t("proj-icon-pick").into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(f) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.set_project_icon(&project, Some(f), cx)).ok();
            }
        })
        .detach();
    }

    pub fn set_project_icon(&mut self, project: &std::path::Path, icon: Option<PathBuf>, cx: &mut Context<Self>) {
        let key = project.display().to_string();
        match icon {
            Some(f) => self.custom_icons.insert(key, f.display().to_string()),
            None => self.custom_icons.remove(&key),
        };
        self.save_settings();
        cx.notify();
    }

    /// Takes the project out of the sidebar (its folder and sessions stay on disk).
    pub fn remove_project(&mut self, project: &std::path::Path, cx: &mut Context<Self>) {
        self.projects.retain(|p| p != project);
        self.save_settings();
        tracing::info!(project = %project.display(), "project removed from the sidebar");
        cx.notify();
    }

    pub fn toggle_project(&mut self, p: PathBuf, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&p) {
            self.collapsed.insert(p);
        }
        cx.notify();
    }


    pub fn cur(&self) -> Option<&Session> {
        self.current.and_then(|id| self.sessions.iter().find(|s| s.id == id))
    }

    pub fn session_mut(&mut self, id: u64) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    pub fn toggle_open(&mut self, sid: u64, idx: usize, cx: &mut Context<Self>) {
        if !self.open.remove(&(sid, idx)) {
            self.open.insert((sid, idx));
        }
        cx.notify();
    }

    pub fn texture_cached(&self, img: &Img) -> Option<Arc<gpui::Image>> {
        self.textures.get(&(Arc::as_ptr(&img.bytes).cast::<u8>() as usize)).cloned()
    }

    /// Cached GPU texture source for a chat image.
    pub fn texture(&mut self, img: &Img) -> Arc<gpui::Image> {
        let key = Arc::as_ptr(&img.bytes).cast::<u8>() as usize;
        self.textures
            .entry(key)
            .or_insert_with(|| {
                let fmt = gpui::ImageFormat::from_mime_type(&img.mime).unwrap_or(gpui::ImageFormat::Png);
                Arc::new(gpui::Image::from_bytes(fmt, img.bytes.to_vec()))
            })
            .clone()
    }

    pub fn has_cached_segments(&self, sid: u64, idx: usize, len: usize) -> bool {
        self.segments_cache.get(&(sid, idx)).is_some_and(|(l, _)| *l == len)
    }

    pub fn get_cached_segments(&self, sid: u64, idx: usize) -> Option<Arc<Vec<moe_core::Segment>>> {
        self.segments_cache.get(&(sid, idx)).map(|(_, s)| s.clone())
    }

    /// Cached `moe_core::segments(text)` per `(session_id, item_idx)`, invalidated only when `text.len()` changes.
    pub fn cached_segments(&mut self, sid: u64, idx: usize, text: &str) -> Arc<Vec<moe_core::Segment>> {
        if let Some((len, segs)) = self.segments_cache.get(&(sid, idx))
            && *len == text.len()
        {
            return segs.clone();
        }
        let segs = Arc::new(moe_core::segments(text));
        self.segments_cache.insert((sid, idx), (text.len(), segs.clone()));
        segs
    }

    /// Coalesces rapid streaming updates to at most one UI repaint per 16 ms frame (60 fps).
    pub fn schedule_notify(&mut self, cx: &mut Context<Self>) {
        if self.notify_scheduled {
            return;
        }
        self.notify_scheduled = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(16)).await;
            let _ = this.update(cx, |this, cx| {
                this.notify_scheduled = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Sidebar click with multi-select: Cmd/Ctrl+Click toggles, Shift+Click selects a range, plain click opens.
    pub fn click_session(&mut self, id: u64, modifiers: gpui::Modifiers, visible: &[u64], cx: &mut Context<Self>) {
        if modifiers.platform || modifiers.control {
            if self.selected_sessions.is_empty()
                && let Some(cur) = self.current
                && cur != id
                && visible.contains(&cur)
            {
                self.selected_sessions.insert(cur);
            }
            if !self.selected_sessions.remove(&id) {
                self.selected_sessions.insert(id);
                self.last_selected_session = Some(id);
            }
            cx.notify();
            return;
        }
        if modifiers.shift {
            let anchor = self.last_selected_session.or(self.current).unwrap_or(id);
            if let (Some(a), Some(b)) = (visible.iter().position(|&x| x == anchor), visible.iter().position(|&x| x == id)) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                for &sid in &visible[lo..=hi] {
                    self.selected_sessions.insert(sid);
                }
            } else {
                self.selected_sessions.insert(id);
            }
            self.last_selected_session = Some(id);
            cx.notify();
            return;
        }
        self.selected_sessions.clear();
        self.last_selected_session = Some(id);
        self.select(id, cx);
    }

    pub fn clear_session_selection(&mut self, cx: &mut Context<Self>) {
        if !self.selected_sessions.is_empty() {
            self.selected_sessions.clear();
            cx.notify();
        }
    }

    pub fn archive_sessions(&mut self, ids: Vec<u64>, cx: &mut Context<Self>) {
        for id in &ids {
            if let Some(s) = self.session_mut(*id) {
                s.archived = !s.archived;
                if s.archived {
                    stop_agent(s);
                    s.client = None;
                    s.acp_id = None;
                    s.running = false;
                }
            }
            self.save(*id);
            if self.current == Some(*id) {
                self.current = None;
            }
        }
        self.selected_sessions.clear();
        self.release_orphaned_leases(cx);
        cx.notify();
    }

    pub fn delete_sessions(&mut self, ids: Vec<u64>, cx: &mut Context<Self>) {
        for id in &ids {
            if let Some(s) = self.sessions.iter().find(|s| s.id == *id) {
                if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
                    c.cancel(a);
                }
                stop_agent(s);
                crate::store::delete(&s.key);
            }
            tracing::info!(id, "session deleted");
        }
        let drop_set: HashSet<u64> = ids.into_iter().collect();
        self.sessions.retain(|s| !drop_set.contains(&s.id));
        self.nav.retain(|n| !drop_set.contains(n));
        self.nav_pos = self.nav.len().saturating_sub(1);
        self.segments_cache.retain(|(sid, _), _| !drop_set.contains(sid));
        if self.current.is_some_and(|c| drop_set.contains(&c)) {
            self.current = None;
        }
        self.selected_sessions.clear();
        cx.notify();
    }

    // ---- user actions -------------------------------------------------------

    pub fn new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.current = None;
        self.board = None;
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub fn select(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.current != Some(id) {
            self.nav.truncate(self.nav_pos + usize::from(!self.nav.is_empty()));
            self.nav.push(id);
            self.nav_pos = self.nav.len() - 1;
        }
        self.show(id, cx);
    }

    /// Opens a session without touching the back/forward history.
    fn show(&mut self, id: u64, cx: &mut Context<Self>) {
        self.board = None;
        self.current = Some(id);
        if let Some(cwd) = self.sessions.iter().find(|s| s.id == id).map(|s| s.cwd.clone()) {
            self.refresh_git(cwd, cx);
        }
        if let Some(s) = self.sessions.iter().find(|s| s.id == id) {
            self.plugins.emit(wit::Event::Focus(wit_session(s)));
        }
        self.jump_to_latest(cx);
    }

    pub fn toggle_lang(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_lang(self.i18n.lang.toggle(), window, cx);
    }

    pub fn set_lang(&mut self, lang: Lang, window: &mut Window, cx: &mut Context<Self>) {
        self.i18n = I18n::new(lang);
        self.plugins.set_lang(lang.code());
        let ph = self.i18n.t("composer-placeholder");
        self.composer.update(cx, |s, cx| s.set_placeholder(ph, window, cx));
        cx.set_menus(crate::menus(&self.i18n));
        self.save_settings();
        cx.notify();
    }

    /// Drag-reorder in the sidebar: puts `moved` right before `before`, and remembers it.
    pub fn move_session(&mut self, moved: u64, before: u64, cx: &mut Context<Self>) {
        if moved == before {
            return;
        }
        let Some(from) = self.sessions.iter().position(|s| s.id == moved) else { return };
        let s = self.sessions.remove(from);
        let to = self.sessions.iter().position(|s| s.id == before).unwrap_or(self.sessions.len());
        self.sessions.insert(to, s);
        tracing::info!(moved, before, "session reordered");
        crate::store::set_order(&self.sessions.iter().map(|s| s.key.clone()).collect::<Vec<_>>());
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
        // Also switch an unstarted current session so picking an engine before turn 1 works live.
        if let Some(id) = self.current
            && let Some(s) = self.session_mut(id)
            && s.client.is_none()
            && s.acp_id.is_none()
            && !s.running
            && s.t.usage.turns == 0
        {
            s.agent = agent;
            s.models = crate::session::default_models(agent);
            s.model = None;
            s.effort = None;
            self.save(id);
        }
        self.save_settings();
        cx.notify();
    }

    pub fn pick_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(self.i18n.t("pick-folder").into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    tracing::info!(cwd = %p.display(), "folder picked");
                    this.add_project(p.clone());
                    this.cwd = p;
                    this.current = None;
                    this.save_settings();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn pick_images(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some(self.i18n.t("attach").into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                this.update(cx, |this, cx| this.attach_paths(&paths, cx)).ok();
            }
        })
        .detach();
    }

    /// Images become attachments; other files are mentioned by path in the composer.
    pub fn attach_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        for p in paths {
            match Img::mime_for(p) {
                Some(mime) => match std::fs::read(p) {
                    Ok(b) => self.attachments.push(Img::new(mime, b)),
                    Err(e) => tracing::warn!(path = %p.display(), error = %e, "could not read image"),
                },
                None => tracing::info!(path = %p.display(), "dropped non-image file ignored"),
            }
        }
        cx.notify();
    }

    /// ⌘V with an image on the clipboard attaches it. Returns false to let the input paste text.
    pub fn paste_image(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else { return false };
        let mut any = false;
        for e in item.entries() {
            if let ClipboardEntry::Image(img) = e {
                let mime = img.format.mime_type();
                tracing::info!(mime, bytes = img.bytes.len(), "image pasted");
                self.attachments.push(Img::new(mime, img.bytes.clone()));
                any = true;
            }
        }
        if any {
            cx.notify();
        }
        any
    }

    pub fn copy_last(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.cur().and_then(|s| s.t.last_agent_text()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        }
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submit_message(window, false, cx);
    }

    fn submit_message(&mut self, window: &mut Window, defer: bool, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_string();
        if text.is_empty() && self.attachments.is_empty() {
            return;
        }
        self.composer.update(cx, |s, cx| s.set_value("", window, cx));
        // Busy: like Claude Desktop, the message joins the running turn (steer, ADR 0012); agy
        // can't steer, so it queues and goes out when the turn ends.
        if text != "/clear"
            && let Some(id) = self.current
            && let Some(s) = self.session_mut(id)
            && (s.running || s.connecting)
        {
            let steers = s.running && s.agent != AgentKind::Agy && !defer;
            let images = std::mem::take(&mut self.attachments);
            let message = PendingMessage::new(text, images, None);
            let mid = message.id;
            if let Some(s) = self.session_mut(id) {
                s.queued.push(message);
            }
            if steers {
                self.steer(id, mid, false, cx);
            }
            self.jump_to_latest(cx);
            return;
        }
        // Moe's own command: a fresh conversation (the agent is stopped; nothing is sent).
        if text == "/clear" {
            if let Some(id) = self.current {
                self.clear_session(id, cx);
            }
            return;
        }
        let images = std::mem::take(&mut self.attachments);
        let sid = match self.current {
            Some(id) => id,
            None => self.create_session(self.agent, self.cwd.clone(), None, cx),
        };
        self.jump_to_latest(cx);
        self.send_user(sid, text, images, cx);
    }

    pub fn create_session(&mut self, agent: AgentKind, cwd: PathBuf, parent: Option<u64>, cx: &mut Context<Self>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        // The user's worktrees are listed under their project, not as projects of their own
        // (add_project already skips workers' worktrees, which `worktrees` may not know yet).
        let in_worktree = self.worktrees.values().flatten().any(|w| w.path == cwd);
        if !in_worktree {
            self.add_project(cwd.clone());
        }
        let mut s = Session::new(id, agent, cwd, self.level);
        s.parent = parent;
        s.branch_name = git_branch(&s.cwd);
        // Workers and reviewers too: an agent Moe starts works in the mode the user chose.
        s.perm_mode = self.new_perm_mode.clone();
        if parent.is_none() {
            s.model = self.new_model.take();
            s.effort = self.new_effort.take();
        }
        tracing::info!(id, agent = agent.code(), cwd = %s.cwd.display(), ?parent, "session created");
        self.sessions.insert(0, s);
        if parent.is_none() {
            self.current = Some(id);
        }
        cx.notify();
        id
    }

    /// A message from the user (or another session): resets the orchestrator's round count.
    pub fn send_user(&mut self, sid: u64, text: String, images: Vec<Img>, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        if s.title.is_empty() {
            s.title = text.lines().next().unwrap_or_default().chars().take(70).collect();
        }
        s.rounds = 0;
        let mut blocks: Vec<Value> = images.iter().map(Img::to_block).collect();
        // A fork's first message carries the conversation it came from.
        let sent = if std::mem::take(&mut s.fork_context) { format!("{}

---
{text}", fork_preamble(s)) } else { text.clone() };
        let sent = match s.preamble.take() {
            Some(pre) => format!("{pre}\n\n---\n\n{sent}"),
            None => sent,
        };
        if !sent.is_empty() {
            blocks.insert(0, json!({"type": "text", "text": sent}));
        }
        s.idle_compacted_at = None;
        s.t.push_user(text, images);
        self.send_blocks(sid, blocks, cx);
    }

    /// /clear: empties the conversation and stops the agent. An orchestrator starts over
    /// with fresh instructions and the current board, sent with the next message.
    pub fn clear_session(&mut self, id: u64, cx: &mut Context<Self>) {
        let coordinator = self.sessions.iter().find(|s| s.id == id).is_some_and(|s| s.role == "coordinator");
        let instructions = coordinator.then(|| {
            let cwd = self.sessions.iter().find(|s| s.id == id).map(|s| s.cwd.clone()).unwrap_or_default();
            crate::orchestra::coordinator_prompt(&cwd, &crate::orchestra::cards_json(&Self::board_cards(&cwd), &self.sessions))
        });
        let Some(s) = self.session_mut(id) else { return };
        stop_agent(s);
        s.client = None;
        s.acp_id = None;
        s.running = false;
        s.connecting = false;
        s.idle_compacting = false;
        s.idle_compacted_at = None;
        s.queue.clear();
        s.queued.clear();
        s.last_seq = 0;
        s.t = moe_core::Transcript::default();
        if let Some(text) = instructions {
            s.t.items.push(Item::User { text: text.clone(), images: vec![], at: moe_db::now() as u64, system: Some("orchestrator".into()) });
            s.preamble = Some(text);
        }
        self.coord_queue.remove(&id);
        self.open.retain(|(sid, _)| *sid != id);
        tracing::info!(id, coordinator, "session cleared");
        self.save(id);
        cx.notify();
    }

    /// A message Moe writes to an agent (instructions, briefs, [moe] notes): sent like a
    /// user message, shown as a compact row of kind `kind`.
    pub fn send_system(&mut self, sid: u64, text: String, kind: &str, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let n = s.t.items.len();
        self.send_user(sid, text, vec![], cx);
        if let Some(s) = self.session_mut(sid)
            && let Some(Item::User { system, .. }) = s.t.items.get_mut(n)
        {
            *system = Some(kind.to_string());
        }
    }

    fn send_blocks(&mut self, sid: u64, blocks: Vec<Value>, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let (Some(client), Some(acp)) = (s.client.clone(), s.acp_id.clone()) else {
            s.queue.push(blocks);
            if !s.connecting {
                self.connect(sid, cx);
            }
            cx.notify();
            return;
        };
        s.running = true;
        s.failed = false;
        s.turn_started = Some(Instant::now());
        s.last_activity = std::time::SystemTime::now();
        let meta = if s.choice_dirty { json!({"model": s.model, "effort": s.effort, "permission_mode": s.perm_mode}) } else { json!({}) };
        s.choice_dirty = false;
        let rx = client.prompt(&acp, blocks, meta);
        tracing::info!(sid, "prompt sent");
        cx.spawn(async move |this, cx| {
            let r = moe_acp::flat(rx.await);
            this.update(cx, |this, cx| this.turn_done(sid, r, cx)).ok();
        })
        .detach();
        self.worker_resumed(sid, cx);
        self.ensure_ticking(cx);
        cx.notify();
    }

    pub fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.cur() else { return };
        let id = s.id;
        let pending = s.queued.iter().rfind(|m| m.system.is_none());
        match pending {
            Some(m) if m.changing => {}
            Some(m) if !m.take_back_failed => self.queue_action(id, m.id, QueueAction::TakeBack, window, cx),
            _ if s.running => self.cancel_turn(id, cx),
            _ => {}
        }
    }

    /// Cancels session `sid`'s turn (■ and `stop_session`). If the agent hasn't ended it within
    /// 5 s (dead or idle holder, a reply lost across a restart), the turn is closed locally so
    /// the session never stays "running" for good.
    pub fn cancel_turn(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        tracing::info!(sid, "cancel requested");
        if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
            c.cancel(a);
        }
        let started = s.turn_started;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                if this.sessions.iter().any(|s| s.id == sid && s.running && s.turn_started == started) {
                    tracing::warn!(sid, "agent did not end the cancelled turn; closing it locally");
                    this.turn_done(sid, Ok(json!({"stopReason": "cancelled"})), cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn answer_permission(&mut self, sid: u64, idx: usize, option: usize, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let client = s.client.clone();
        if let Some(Item::Permission(p)) = s.t.items.get_mut(idx)
            && p.answer.is_none()
            && let Some(o) = p.options.get(option)
        {
            tracing::info!(sid, option = %o.kind, "permission answered");
            if let Some(c) = client {
                c.respond(p.rpc_id.clone(), moe_acp::permission_selected(&o.id));
            }
            p.answer = Some(o.name.clone());
        }
        cx.notify();
    }

    /// The current session's open `AskUserQuestion` item.
    pub fn pending_ask(&self) -> Option<(u64, usize)> {
        self.cur().and_then(|s| s.t.items.iter().rposition(|it| matches!(it, Item::Permission(p) if p.answer.is_none() && !p.questions.is_empty())).map(|i| (s.id, i)))
    }

    /// Changes open `AskUserQuestion` item `idx` with `f`; sends the answers when `f` says so.
    /// A page change loads that question's own "Other" text into the field.
    pub fn ask(&mut self, sid: u64, idx: usize, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut moe_core::Permission) -> bool) {
        let Some(s) = self.session_mut(sid) else { return };
        let Some(Item::Permission(p)) = s.t.items.get_mut(idx).filter(|it| matches!(it, Item::Permission(p) if p.answer.is_none())) else { return };
        let page = p.page;
        let send = f(p);
        let other = (p.page != page).then(|| p.other_of(p.page).to_string());
        if let Some(text) = other {
            self.ask_other.update(cx, |st, cx| st.set_value(text, window, cx));
        }
        if send {
            self.submit_answers(sid, idx, window, cx);
        }
        cx.notify();
    }

    /// [`Self::ask`] from a button: the card keeps the keyboard afterwards.
    pub fn ask_focused(&mut self, sid: u64, idx: usize, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut moe_core::Permission) -> bool) {
        self.ask(sid, idx, window, cx, f);
        window.focus(&self.ask_focus, cx);
    }

    /// Picks option `o` of the question on screen; "Other" takes the keyboard to its field.
    pub fn pick_answer(&mut self, sid: u64, idx: usize, o: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut other = false;
        self.ask(sid, idx, window, cx, |p| {
            other = p.questions.get(p.page).is_some_and(|x| x.options.len() == o) && !(p.questions[p.page].multi && p.is_picked(p.page, o));
            p.pick(p.page, o);
            false
        });
        if other {
            self.ask_other.update(cx, |st, cx| st.focus(window, cx));
        } else {
            window.focus(&self.ask_focus, cx);
        }
    }

    /// Sends `AskUserQuestion` item `idx`'s answers back to the agent once every question has one.
    pub fn submit_answers(&mut self, sid: u64, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let skipped = self.i18n.t("ask-skipped");
        let Some(s) = self.session_mut(sid) else { return };
        let client = s.client.clone();
        let Some(Item::Permission(p)) = s.t.items.get_mut(idx) else { return };
        let Some(answers) = p.answers().filter(|_| p.answer.is_none()) else { return };
        tracing::info!(sid, questions = answers.len(), "questions answered");
        p.answer = Some(answers.values().filter_map(|v| v.as_str()).map(|a| if a == moe_core::NO_PREFERENCE { skipped.as_str() } else { a }).collect::<Vec<_>>().join(" · "));
        if let Some(c) = client {
            c.respond(p.rpc_id.clone(), moe_acp::permission_answered(&serde_json::Value::Object(answers)));
        }
        self.ask_other.update(cx, |st, cx| st.set_value("", window, cx));
        // The card turns into a line; the keyboard goes back to the composer.
        if self.ask_focus.contains_focused(window, cx) {
            self.composer.update(cx, |st, cx| st.focus(window, cx));
        }
        cx.notify();
    }

    /// Sends the orchestrator's pending suggestion (Lite mode, or after the round limit).
    pub fn send_suggestion(&mut self, sid: u64, idx: usize, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let prompt = match s.t.items.get_mut(idx) {
            Some(Item::Orchestrator { decision: Decision::Continue(next), sent }) if !*sent => {
                *sent = true;
                next.prompt()
            }
            _ => return,
        };
        s.rounds = 0;
        self.send_blocks(sid, vec![json!({"type": "text", "text": prompt})], cx);
    }

    // ---- agent side ---------------------------------------------------------

    fn mcp_servers(&self, sid: u64) -> Vec<Value> {
        let mut v = self.plugins.mcp_servers();
        match std::env::current_exe() {
            Ok(exe) => v.push(moe_mcp::server_entry(&exe, &self.sessions.iter().find(|s| s.id == sid).map(|s| s.key.clone()).unwrap_or_default())),
            Err(e) => tracing::warn!(error = %e, "no current exe; sessions MCP not offered"),
        }
        v
    }

    fn connect(&mut self, sid: u64, cx: &mut Context<Self>) {
        let mcp = self.mcp_servers(sid);
        let thinking = self.thinking_display.clone();
        let Some(s) = self.session_mut(sid) else { return };
        s.connecting = true;
        let (agent, cwd) = (s.agent, s.cwd.clone());
        let meta = json!({"model": s.model, "effort": s.effort, "thinking": thinking, "resume": s.t.resume, "permission_mode": s.perm_mode});
        // Antigravity resumes with session/load and replays its history: drop the replay.
        s.replaying = s.agent == AgentKind::Agy && s.t.resume.is_some();
        let key = s.key.clone();
        let (tx, mut rx) = mpsc::unbounded::<Event>();
        let loaded = tx.clone();
        cx.spawn(async move |this, cx| {
            // The agent runs under its own detached `moe hold`, so it outlives this app
            // (restart, update, crash); events reach us through the holder's socket.
            let k = key.clone();
            let c2 = cwd.clone();
            let held = cx.background_executor().spawn(async move { moe_acp::hold::spawn(&k, agent, &c2).and_then(|sock| Client::attach(&sock, 0)) }).await;
            let client = match held {
                Ok((c, mut events)) => {
                    let fwd = tx.clone();
                    cx.background_executor()
                        .spawn(async move {
                            while let Some(e) = events.next().await {
                                if fwd.unbounded_send(e).is_err() {
                                    break;
                                }
                            }
                        })
                        .detach();
                    Ok(c)
                }
                Err(e) => {
                    tracing::warn!(sid, error = %e, "agent holder unavailable; running the agent inside Moe (it stops when Moe quits)");
                    Client::spawn(agent, &cwd, tx)
                }
            };
            let opened = cx
                .background_executor()
                .spawn(async move {
                    let c = client?;
                    let (id, result) = c.open_session(&cwd, mcp, meta).await?;
                    let _ = loaded.unbounded_send(Event::Loaded);
                    Ok::<_, moe_acp::AcpError>((c, id, result))
                })
                .await;
            if this.update(cx, |this, cx| this.connected(sid, opened, cx)).is_err() {
                return;
            }
            while let Some(ev) = rx.next().await {
                if this.update(cx, |this, cx| this.on_event(sid, ev, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// After a restart: picks up an agent still running under its holder, replaying what
    /// it said since the transcript was last saved. No new ACP session is opened.
    pub fn reattach(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        if s.client.is_some() || s.acp_id.is_none() || !moe_acp::hold::alive(&s.key) {
            return;
        }
        let (sock, from) = (moe_acp::hold::sock_path(&s.key), s.last_seq);
        tracing::info!(sid, key = %s.key, from, "reattaching to held agent");
        // A prompt unanswered when saved: its end comes in the replay. Output saved after a turn
        // end (the agent woke on its own) is not a turn Moe sent, and nothing would ever end it.
        s.running = s.t.awaiting_turn_end();
        if s.running {
            s.turn_started = Some(Instant::now());
        }
        cx.spawn(async move |this, cx| {
            let attached = cx.background_executor().spawn(async move { Client::attach(&sock, from) }).await;
            let mut rx = match attached {
                Ok((c, rx)) => {
                    let ok = this.update(cx, |this, cx| {
                        if let Some(s) = this.session_mut(sid) {
                            s.client = Some(c);
                        }
                        cx.notify();
                    });
                    if ok.is_err() {
                        return;
                    }
                    rx
                }
                Err(e) => {
                    tracing::warn!(sid, error = %e, "reattach failed");
                    this.update(cx, |this, cx| {
                        if let Some(s) = this.session_mut(sid) {
                            s.running = false;
                            s.acp_id = None;
                        }
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            while let Some(ev) = rx.next().await {
                if this.update(cx, |this, cx| this.on_event(sid, ev, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn connected(&mut self, sid: u64, opened: Result<(Arc<Client>, String, Value), moe_acp::AcpError>, cx: &mut Context<Self>) {
        let hint = self.i18n.t("connect-hint");
        let Some(s) = self.session_mut(sid) else { return };
        s.connecting = false;
        match opened {
            Ok((c, id, result)) => {
                tracing::info!(sid, acp = %id, "session open");
                let (models, current) = parse_models(&result);
                if !models.is_empty() {
                    s.models = models;
                }
                if s.model.is_none() {
                    s.model = current;
                }
                s.client = Some(c);
                s.acp_id = Some(id.clone());
                // Antigravity's own session id is its resume token.
                if s.agent == AgentKind::Agy {
                    s.t.resume = Some(id.clone());
                }
                // Plugins (e.g. Backboard) hear about it; they never block the chat.
                let ev = wit::Event::SessionStart(wit_session(s));
                self.plugins.emit(ev);
                let Some(s) = self.session_mut(sid) else { return };
                for blocks in std::mem::take(&mut s.queue) {
                    self.send_blocks(sid, blocks, cx);
                }
            }
            Err(e) => {
                tracing::error!(sid, error = %e, "could not open session");
                s.failed = true;
                s.queue.clear();
                s.t.items.push(Item::Error { text: format!("{e}\n{hint}") });
            }
        }
        cx.notify();
    }

    fn on_event(&mut self, sid: u64, ev: Event, cx: &mut Context<Self>) {
        // A question card takes the keyboard when it shows (see `render`).
        if let Event::Permission { params, .. } = &ev
            && params["toolCall"]["_meta"]["moe"]["questions"].is_array()
        {
            self.ask_autofocus = Some(sid);
        }
        // Live rate-limit updates from Claude Code stream.
        if let Event::Update(params) = &ev
            && params["update"]["sessionUpdate"] == "session_info_update"
            && let Some(rl) = params["update"]["_meta"]["moe"]["rateLimit"].as_object()
        {
            let val = serde_json::Value::Object(rl.clone());
            self.claude_limits.get_or_insert_default().apply_event(&val);
        }
        let is_current = self.current == Some(sid);
        let is_stream_chunk = matches!(
            &ev,
            Event::Update(p) if matches!(p["update"]["sessionUpdate"].as_str(), Some("agent_message_chunk" | "agent_thought_chunk"))
        );
        let Some(s) = self.session_mut(sid) else { return };
        if s.replaying && !matches!(ev, Event::Loaded | Event::Exited(_)) {
            return;
        }
        match ev {
            Event::Loaded => s.replaying = false,
            Event::Update(params) => {
                let update = &params["update"];
                if update["sessionUpdate"] == "_moe_steer_taken"
                    && let Some(mid) = update["messageId"].as_u64()
                {
                    s.accept_steer(mid);
                } else {
                    s.t.apply(&params);
                }
            }
            // A prompt sent before a restart finished while Moe was away.
            Event::Orphan(v) => {
                if s.running
                    && let Some(r) = v.get("result").filter(|r| r.get("stopReason").is_some()).cloned()
                {
                    tracing::info!(sid, "turn that ended while Moe was away");
                    self.turn_done(sid, Ok(r), cx);
                    return;
                }
                tracing::debug!(sid, ?v, "orphan response ignored");
            }
            Event::Permission { id, params } => {
                s.t.push_permission(id.clone(), &params);
                let last = s.t.items.len() - 1;
                if auto_answer(s, last) {
                    // answered by the session's permission mode
                } else if s.level.auto_approve()
                    && let Some(Item::Permission(p)) = s.t.items.last_mut()
                    && p.questions.is_empty()
                    && let Some(o) = p.options.iter().find(|o| o.kind == "allow_once")
                {
                    tracing::info!(sid, title = %p.title, "ultra: auto-approved once");
                    if let Some(c) = &s.client {
                        c.respond(id, moe_acp::permission_selected(&o.id));
                    }
                    p.answer = Some(o.name.clone());
                }
            }
            // Only the connection ended (a newer attach, or Moe is going away): the agent lives on.
            Event::Exited(_) if s.client.as_ref().is_some_and(|_| moe_acp::hold::alive(&s.key)) && !s.connecting => {
                tracing::info!(sid, "detached from held agent; it keeps running");
                s.client = None;
            }
            Event::Exited(tail) => {
                tracing::warn!(sid, "agent process exited");
                s.t.agent_exited();
                if s.running || s.connecting || !tail.is_empty() && s.client.is_some() {
                    let last = tail.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().to_string();
                    s.t.items.push(Item::Error { text: format!("agent exited. {last}") });
                }
                s.client = None;
                s.acp_id = None;
                s.running = false;
                s.connecting = false;
                s.idle_compacting = false;
                for message in &mut s.queued {
                    message.steering = false;
                    message.changing = false;
                }
            }
        }
        // Work the agent does on its own (a background task woke it) counts as activity.
        if let Some(s) = self.session_mut(sid)
            && s.t.awake.is_some()
        {
            s.last_activity = std::time::SystemTime::now();
        }
        self.ensure_ticking(cx);
        if is_stream_chunk {
            if is_current {
                self.schedule_notify(cx);
            }
        } else {
            cx.notify();
        }
    }

    /// Fires a silent `/compact` while a Claude session is idle (just before the 1h prompt cache expires).
    pub fn start_idle_compaction(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        if s.running || s.connecting || s.client.is_none() || s.acp_id.is_none() || s.idle_compacting {
            return;
        }
        tracing::info!(sid, key = %s.key, "starting idle compaction before prompt cache expires");
        s.idle_compacting = true;
        s.idle_compacted_at = Some(s.last_activity);
        if !s.t.items.iter().rev().take(3).any(|it| matches!(it, Item::Compact { done: false, .. })) {
            s.t.items.push(Item::Compact { done: false, from: 0, to: None, idle: true });
        }
        self.send_blocks(sid, vec![json!({"type": "text", "text": "/compact"})], cx);
        cx.notify();
    }

    fn turn_done(&mut self, sid: u64, r: Result<Value, moe_acp::AcpError>, cx: &mut Context<Self>) {
        // The agent's late reply to a turn cancel_turn already closed locally.
        if self.sessions.iter().any(|s| s.id == sid && !s.running && s.turn_started.is_none()) {
            tracing::debug!(sid, "late end of a turn already closed");
            return;
        }
        let was_idle_compact = self.sessions.iter().any(|s| s.id == sid && s.idle_compacting);
        // Coordinator/worker bookkeeping once this turn is fully recorded.
        let me = cx.entity();
        // The user's queued message first, then coordinator notes (they wait for an idle session).
        let me2 = me.clone();
        cx.defer(move |cx| me2.update(cx, |this, cx| this.send_queued(sid, cx)));
        if !was_idle_compact {
            cx.defer(move |cx| me.update(cx, |this, cx| this.orchestra_turn_end(sid, cx)));
        }
        let Some(s) = self.session_mut(sid) else { return };
        s.running = false;
        s.idle_compacting = false;
        if s.agent == AgentKind::Claude && r.as_ref().is_ok_and(|v| v["stopReason"] == "cancelled") {
            s.queued.retain(|m| !m.steering);
        }
        if !was_idle_compact {
            s.last_activity = std::time::SystemTime::now();
        }
        s.failed = !was_idle_compact && r.is_err();
        let secs = s.turn_started.take().map_or(0, |t| t.elapsed().as_secs());
        if was_idle_compact {
            // Drop any dangling in-progress idle compaction spinner if compact_boundary never came.
            s.t.items.retain(|it| !matches!(it, Item::Compact { done: false, idle: true, .. }));
            if let Err(e) = &r {
                tracing::warn!(sid, error = %e, "idle compaction failed");
            }
            self.save(sid);
            cx.notify();
            return;
        }
        let resp = match r {
            Ok(v) => v,
            Err(e) => {
                tracing::error!(sid, error = %e, "prompt failed");
                s.t.items.push(Item::Error { text: e.to_string() });
                cx.notify();
                return;
            }
        };
        let stop = s.t.end_turn(&resp, secs);
        let cwd = s.cwd.clone();
        self.save(sid);
        self.refresh_git(cwd, cx);
        let Some(s) = self.session_mut(sid) else { return };
        if s.level == Level::Off {
            let ev = wit::Event::TurnEnd(wit::TurnEnd { session: wit_session(s), decision: wit::Decision::Off, detail: None });
            self.plugins.emit(ev);
            cx.notify();
            return;
        }
        let decision = orchestrator::decide(&s.t, &stop, s.level, s.rounds);
        // A message the user queued takes the next turn instead of an automatic continue.
        let auto = matches!(decision, Decision::Continue(_)) && s.level.max_rounds() > s.rounds && s.queued.is_empty();
        let prompt = match &decision {
            Decision::Continue(n) if auto => Some(n.prompt()),
            _ => None,
        };
        let (kind, detail) = wit_decision(&decision);
        let ev = wit::Event::TurnEnd(wit::TurnEnd { session: wit_session(s), decision: kind, detail });
        self.plugins.emit(ev);
        let Some(s) = self.session_mut(sid) else { return };
        // "Done" adds nothing the agent's own last message doesn't already say.
        if decision != Decision::Done {
            s.t.items.push(Item::Orchestrator { decision, sent: prompt.is_some() });
        }
        if let Some(p) = prompt {
            s.rounds += 1;
            self.send_blocks(sid, vec![json!({"type": "text", "text": p})], cx);
        }
        cx.notify();
    }

    /// Sends the session's oldest local message once the agent is idle.
    pub fn send_queued(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        if s.running || s.connecting || s.queued.iter().any(|m| m.steering) || s.queued.is_empty() {
            return;
        }
        let message = s.queued.remove(0);
        match message.system {
            Some(kind) => self.send_system(sid, message.text, &kind, cx),
            None => self.send_user(sid, message.text, message.images, cx),
        }
    }

    fn steer(&mut self, sid: u64, mid: u64, now: bool, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let (Some(client), Some(acp)) = (s.client.clone(), s.acp_id.clone()) else { return };
        let Some(message) = s.queued.iter_mut().find(|m| m.id == mid) else { return };
        message.steering = true;
        let mut blocks = Vec::new();
        if !message.text.is_empty() {
            blocks.push(json!({"type": "text", "text": message.text}));
        }
        blocks.extend(message.images.iter().map(Img::to_block));
        let rx = client.steer(&acp, &blocks, mid, now);
        cx.spawn(async move |this, cx| {
            let reply = moe_acp::flat(rx.await);
            this.update(cx, |this, cx| {
                let Some(s) = this.session_mut(sid) else { return };
                match reply {
                    Ok(v) if v["pending"] == true => return,
                    Ok(_) => s.accept_steer(mid),
                    Err(e) => {
                        tracing::warn!(sid, error = %e, "steer refused; the message waits for the next turn");
                        if let Some(m) = s.queued.iter_mut().find(|m| m.id == mid) {
                            m.steering = false;
                            m.changing = false;
                        }
                    }
                }
                this.send_queued(sid, cx);
                cx.notify();
            })
            .ok();
        }).detach();
    }

    pub fn queue_action(&mut self, sid: u64, mid: u64, action: QueueAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let Some(idx) = s.queued.iter().position(|m| m.id == mid && !m.changing) else { return };
        let restore = matches!(action, QueueAction::Edit | QueueAction::TakeBack);
        if s.queued[idx].steering {
            let (Some(c), Some(acp)) = (&s.client, &s.acp_id) else { return };
            s.queued[idx].changing = true;
            let rx = c.change_steer(acp, mid, action == QueueAction::SendNow);
            cx.spawn_in(window, async move |this, cx| {
                let r = moe_acp::flat(rx.await);
                this.update_in(cx, |this, window, cx| {
                    let Some(s) = this.session_mut(sid) else { return };
                    let Some(idx) = s.queued.iter().position(|m| m.id == mid) else { return };
                    s.queued[idx].changing = false;
                    match r {
                        Ok(v) if v["resendFailed"].is_string() => {
                            s.queued[idx].steering = false;
                            this.send_queued(sid, cx);
                        }
                        Ok(v) if v["applied"] == true => {
                            if action != QueueAction::SendNow {
                                let message = s.queued.remove(idx);
                                if restore {
                                    this.restore_message(message, window, cx);
                                }
                                this.send_queued(sid, cx);
                            }
                        }
                        _ => {
                            let take_back = action == QueueAction::TakeBack;
                            s.queued[idx].take_back_failed = take_back;
                            window.push_notification(this.i18n.t(if take_back { "queue-take-back-failed" } else { "queue-change-failed" }), cx);
                        }
                    }
                    cx.notify();
                }).ok();
            }).detach();
        } else if action == QueueAction::SendNow {
            if s.running && s.agent == AgentKind::Claude {
                self.steer(sid, mid, true, cx);
            } else {
                let message = s.queued.remove(idx);
                s.queued.insert(0, message);
                if s.running {
                    self.cancel_turn(sid, cx);
                } else {
                    self.send_queued(sid, cx);
                }
            }
        } else {
            let message = s.queued.remove(idx);
            if restore {
                self.restore_message(message, window, cx);
            }
        }
        cx.notify();
    }

    fn restore_message(&mut self, message: PendingMessage, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.composer.read(cx).value().to_string();
        let text = [message.text, draft].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
        self.attachments.splice(..0, message.images);
        self.composer.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
        });
    }

    pub fn at_bottom_tol(&self, tol: gpui::Pixels) -> bool {
        -self.scroll.offset().y >= self.scroll.max_offset().y - tol
    }

    fn at_bottom(&self) -> bool {
        self.at_bottom_tol(gpui::px(1.))
    }

    pub fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.follow = true;
        self.force_bottom = true;
        cx.notify();
    }

    pub fn chat_scrolled(&mut self, dy: gpui::Pixels, cx: &mut Context<Self>) {
        if dy > gpui::px(0.) && self.scroll.max_offset().y > gpui::px(0.) {
            self.force_bottom = false;
            if self.follow {
                self.follow = false;
                cx.notify();
            }
        } else if dy < gpui::px(-2.) && !self.follow {
            // GPUI applies the wheel delta in its own listener for this same event.
            let entity = cx.entity();
            cx.defer(move |cx| entity.update(cx, |this, cx| {
                if !this.follow && this.at_bottom() {
                    this.follow = true;
                    this.force_bottom = false;
                    cx.notify();
                }
            }));
        }
    }

    /// Refresh elapsed times and expire stale background activity.
    fn ensure_ticking(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let more = this
                    .update(cx, |this, cx| {
                        let mut more = false;
                        for s in &mut this.sessions {
                            // A wake whose closing result never came: 10 min of silence ends it, so the
                            // tick and the idle-agent TTL don't wait on it forever.
                            if s.t.awake.is_some() && s.last_activity.elapsed().is_ok_and(|d| d > Duration::from_secs(600)) {
                                tracing::warn!(sid = s.id, "agent awake with no output for 10 min; treating its work as ended");
                                s.t.awake = None;
                            }
                            more |= s.running || s.connecting || s.t.awake.is_some();
                        }
                        cx.notify();
                        if !more {
                            this.ticking = false;
                        }
                        more
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        })
        .detach();
    }

    // ---- sessions MCP -------------------------------------------------------

    fn start_mcp_listener(&self, cx: &mut Context<Self>) {
        let (tx, mut rx) = mpsc::unbounded::<McpCall>();
        let path = moe_mcp::socket_path();
        if let Err(e) = moe_mcp::listen(&path, move |req, reply| {
            let _ = tx.unbounded_send(McpCall { req, reply });
        }) {
            tracing::error!(error = %e, path = %path.display(), "sessions MCP socket not available");
            return;
        }
        cx.spawn(async move |this, cx| {
            while let Some(call) = rx.next().await {
                // read_terminal can wait for new output: it waits on its own, so other calls go on.
                let wait = if call.req.tool == "read_terminal" { call.req.args["wait_for_output_ms"].as_u64().unwrap_or(0).min(30_000) } else { 0 };
                if wait > 0 {
                    cx.spawn({
                        let this = this.clone();
                        async move |cx| {
                            let tab = call.req.args["tab_id"].as_str().map(str::to_string);
                            let probe = |cx: &mut gpui::AsyncApp| this.update(cx, |this, _| this.term_probe(this.caller(&call.req), tab.as_deref())).ok().flatten();
                            let before = probe(cx);
                            let until = std::time::Instant::now() + Duration::from_millis(wait);
                            let mut waited = true;
                            while std::time::Instant::now() < until {
                                cx.background_executor().timer(Duration::from_millis(100)).await;
                                if probe(cx) != before {
                                    waited = false;
                                    break;
                                }
                            }
                            let r = this.update(cx, |this, cx| this.handle_mcp(&call.req, cx)).unwrap_or_else(|_| Err("moe is closing".into()));
                            let r = r.map(|t| if waited { format!("[waited {wait}ms: no new output]\n\n{t}") } else { t });
                            let _ = call.reply.send(r);
                        }
                    })
                    .detach();
                    continue;
                }
                let r = this.update(cx, |this, cx| this.handle_mcp(&call.req, cx));
                let _ = call.reply.send(r.unwrap_or_else(|_| Err("moe is closing".into())));
            }
        })
        .detach();
    }

    /// A session for the sessions MCP. `session_id` is its key: numeric ids are renumbered on
    /// every Moe launch, so an id held across a restart would name another session.
    fn session_json(&self, s: &Session) -> Value {
        let plan: Vec<Value> = s.t.plan().unwrap_or_default().iter().map(|p| json!({"content": p.content, "status": format!("{:?}", p.status).to_lowercase()})).collect();
        json!({
            "session_id": s.key, "title": s.display_title(), "agent": s.agent.code(), "cwd": s.cwd, "status": s.status(),
            "parent": s.parent.and_then(|p| self.sessions.iter().find(|x| x.id == p)).map(|p| p.key.clone()), "plan": plan, "last_message": s.t.last_agent_text(),
            "turns": s.t.usage.turns, "tokens": s.t.usage.tokens,
        })
    }

    /// The session that made an MCP call (by key, or the numeric id older agents send).
    pub fn caller(&self, req: &moe_mcp::Request) -> Option<u64> {
        let v = req.from.as_deref()?;
        self.sessions.iter().find(|s| s.key == v).map(|s| s.id).or_else(|| v.parse().ok())
    }

    fn handle_mcp(&mut self, req: &moe_mcp::Request, cx: &mut Context<Self>) -> Result<String, String> {
        tracing::info!(tool = %req.tool, from = ?req.from, "sessions MCP call");
        let a = &req.args;
        // A session is named by its key (stable) or, from older agents, its numeric id.
        let resolve = |v: &str| self.sessions.iter().find(|s| s.key == v).map(|s| s.id).or_else(|| v.parse().ok());
        // Targets by key only: a numeric id from before a restart would silently name another session.
        let target = |key: &str| -> Result<u64, String> {
            let v = a[key].as_str().ok_or_else(|| format!("{key} is required"))?;
            self.sessions.iter().find(|s| s.key == v).map(|s| s.id).ok_or_else(|| format!("no session {v}: use a session_id from list_sessions (numeric ids change when Moe restarts)"))
        };
        let from = req.from.as_deref().and_then(resolve);
        match req.tool.as_str() {
            "list_sessions" => Ok(serde_json::to_string_pretty(&self.sessions.iter().map(|s| self.session_json(s)).collect::<Vec<_>>()).unwrap_or_default()),
            "get_session" => {
                let id = target("session_id")?;
                let s = self.sessions.iter().find(|s| s.id == id).ok_or("no such session")?;
                Ok(serde_json::to_string_pretty(&self.session_json(s)).unwrap_or_default())
            }
            "send_message" => {
                let id = target("session_id")?;
                let msg = a["message"].as_str().ok_or("message is required")?;
                let priority = a["priority"].as_str().unwrap_or("next");
                let s = self.sessions.iter().find(|s| s.id == id).ok_or("no such session")?;
                // agy speaks plain ACP: no _moe/steer, so "next" waits for the turn's end.
                let how = delivery(s.running, priority, s.agent != AgentKind::Agy)?;
                let sender = from.and_then(|f| self.sessions.iter().find(|s| s.id == f)).map_or_else(|| "another session".to_string(), |f| format!("session {} ({})", f.id, f.display_title()));
                let text = format!("[moe] Message from {sender}:\n{msg}");
                tracing::info!(sid = id, priority, ?how, "send_message");
                match how {
                    Delivery::Send => self.send_system(id, text, "note", cx),
                    Delivery::Steer => {
                        let message = PendingMessage::new(text, vec![], Some("note"));
                        let mid = message.id;
                        self.session_mut(id).ok_or("no such session")?.queued.push(message);
                        self.steer(id, mid, false, cx);
                        cx.notify();
                    }
                    Delivery::Queue | Delivery::Interrupt => {
                        let s = self.session_mut(id).ok_or("no such session")?;
                        let message = PendingMessage::new(text, vec![], Some("note"));
                        if how == Delivery::Queue {
                            s.queued.push(message);
                        } else {
                            // Ahead of the queue: turn_done's send_queued runs it once the cancel lands.
                            s.queued.insert(0, message);
                            if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
                                c.cancel(a);
                            }
                        }
                        cx.notify();
                    }
                }
                Ok(match how {
                    Delivery::Send => format!("sent: session {id} starts a turn with it"),
                    Delivery::Steer => format!("steered: session {id} reads it in its current turn"),
                    Delivery::Queue => format!("queued: session {id} reads it when its turn ends"),
                    Delivery::Interrupt => format!("interrupted: session {id}'s turn was stopped; it reads this next"),
                })
            }
            "spawn_task" | "start_session" => {
                let prompt = a["prompt"].as_str().ok_or("prompt is required")?.to_string();
                let parent = from.and_then(|f| self.sessions.iter().find(|s| s.id == f));
                let agent = a["agent"].as_str().and_then(AgentKind::from_code).or(parent.map(|p| p.agent)).unwrap_or(self.agent);
                let cwd = a["cwd"].as_str().map(PathBuf::from).filter(|p| p.is_dir()).or(parent.map(|p| p.cwd.clone())).unwrap_or_else(|| self.cwd.clone());
                let id = self.create_session(agent, cwd, from, cx);
                if let Some(s) = self.session_mut(id) {
                    s.title = a["title"].as_str().map_or_else(|| prompt.chars().take(70).collect(), str::to_string);
                }
                self.send_user(id, prompt, vec![], cx);
                let key = self.sessions.iter().find(|s| s.id == id).map(|s| s.key.clone()).unwrap_or_default();
                Ok(json!({"session_id": key, "status": "started"}).to_string())
            }
            "stop_session" => {
                let id = target("session_id")?;
                let end = a["end"].as_bool().unwrap_or(false);
                let reason = a["reason"].as_str().unwrap_or("stopped by its orchestrator");
                let s = self.sessions.iter().find(|s| s.id == id).ok_or("no such session")?;
                if let Some(f) = from.and_then(|f| self.sessions.iter().find(|s| s.id == f)) {
                    may_stop(f.id, &f.role, id, s.parent)?;
                }
                let (running, card) = (s.running, s.card_id.filter(|_| s.role == "worker"));
                tracing::info!(sid = id, end, reason, from = ?from, "stop_session");
                if running {
                    self.cancel_turn(id, cx);
                }
                if !end {
                    return Ok(if running { format!("cancelled: session {id}'s turn stops (closed locally in 5 s if the agent doesn't answer)") } else { format!("session {id} was not running") });
                }
                if let Some(s) = self.session_mut(id) {
                    stop_agent(s);
                    s.client = None;
                    s.acp_id = None;
                    s.running = false;
                    s.turn_started = None;
                    s.archived = true;
                }
                self.save(id);
                if let Some(c) = card.and_then(|c| crate::store::with("card", |db| db.card(c))).filter(|c| !matches!(c.lane.as_str(), "ready" | "done")) {
                    crate::store::with("release", |db| db.release(c.id));
                    let _ = self.move_card(c.id, "inbox", None, Some(&format!("worker ended: {reason}")), cx);
                }
                cx.notify();
                Ok(format!("ended: session {id} stopped and archived{}", card.map_or(String::new(), |c| format!("; card #{c} back to the inbox"))))
            }
            "dismiss_task" => {
                let id = target("session_id")?;
                let s = self.sessions.iter().find(|s| s.id == id).ok_or("no such session")?;
                if let (Some(c), Some(acp)) = (&s.client, &s.acp_id) {
                    c.cancel(acp);
                }
                stop_agent(s);
                crate::store::delete(&s.key);
                self.sessions.retain(|s| s.id != id);
                if self.current == Some(id) {
                    self.current = None;
                }
                cx.notify();
                Ok(format!("session {id} dismissed"))
            }
            "artifact" => {
                let sid = from.ok_or("artifacts are published from inside a Moe session")?;
                let content = a["content"].as_str().ok_or("content is required")?.to_string();
                let kind = a["kind"].as_str().unwrap_or("");
                if !kind.is_empty() && !moe_core::artifact::KINDS.contains(&kind) {
                    return Err(format!("kind must be one of {:?}", moe_core::artifact::KINDS));
                }
                let s = self.session_mut(sid).ok_or("calling session is gone")?;
                let art = s.t.publish(a["id"].as_str(), kind, a["title"].as_str().unwrap_or(""), content);
                tracing::info!(sid, id = %art.id, version = art.version, kind = %art.kind, "artifact published");
                self.save(sid);
                cx.notify();
                Ok(format!("Artifact {} v{} ({}) is shown in Moe as a card; update it with id \"{}\".", art.title, art.version, art.kind, art.id))
            }
            "update_plan" | "mark_chapter" | "wrap_up" => {
                let sid = from.ok_or("this tool only works from inside a Moe session")?;
                let s = self.session_mut(sid).ok_or("calling session is gone")?;
                match req.tool.as_str() {
                    "update_plan" => {
                        let entries: Vec<Value> = a["items"].as_array().or(a["entries"].as_array()).cloned().unwrap_or_default();
                        let entries: Vec<Value> = entries.iter().map(|e| json!({"content": e["content"].as_str().or(e["title"].as_str()).unwrap_or_default(), "status": e["status"].as_str().unwrap_or("pending")})).collect();
                        s.t.apply(&json!({"update": {"sessionUpdate": "plan", "entries": entries}}));
                    }
                    "mark_chapter" => s.t.items.push(Item::Chapter { title: a["title"].as_str().unwrap_or_default().to_string() }),
                    _ => s.t.items.push(Item::Chapter { title: format!("✓ {}", a["recap"].as_str().or(a["summary"].as_str()).unwrap_or_default()) }),
                }
                cx.notify();
                Ok("ok".into())
            }
            "restart_app" => {
                tracing::info!(?from, "restart requested by an agent");
                self.save_all();
                cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    cx.update(|cx| crate::restart(cx));
                })
                .detach();
                Ok("Moe restarts in a moment; you keep running and it reattaches.".into())
            }
            "board_list" | "board_add" | "board_move" | "board_decide" | "spawn_worker" | "integrate" | "set_base_branch" | "adr" => self.board_tool(&req.tool, a, from, cx),
            "run_in_terminal" | "read_terminal" | "open_terminal_tab" | "list_terminal_tabs" | "stop_terminal_tab" => self.terminal_tool(&req.tool, a, from, cx),
            other => Err(format!("unknown tool {other}")),
        }
    }
}

impl Moe {
    /// Runs what plugins asked for and repaints when their UI changed.
    fn pump_plugins(&mut self, cx: &mut Context<Self>) {
        if self.pump_toasts() {
            cx.notify();
        }
        for c in self.plugins.take_commands() {
            tracing::info!(?c, "plugin command");
            match c {
                moe_plugins::Command::Send { session, text } => {
                    if self.sessions.iter().any(|s| s.id == session && !s.running) {
                        self.send_user(session, text, vec![], cx);
                    } else {
                        tracing::warn!(session, "plugin send dropped: no such idle session");
                    }
                }
                moe_plugins::Command::Copy(t) => cx.write_to_clipboard(ClipboardItem::new_string(t)),
                moe_plugins::Command::Open(p) => {
                    if let Err(e) = std::process::Command::new("open").arg(&p).spawn() {
                        tracing::warn!(path = %p, error = %e, "open failed");
                    }
                }
                moe_plugins::Command::OpenView { plugin, id } => {
                    if let Some(sid) = self.current {
                        self.show_plugin_view(sid, plugin, id, cx);
                    }
                }
            }
        }
        if self.booting && self.plugins.ready() && self.boot_started.elapsed() > Duration::from_millis(900) {
            tracing::info!(ms = self.boot_started.elapsed().as_millis() as u64, "startup screen done");
            self.booting = false;
            cx.notify();
        }
        let v = self.plugins.shared.lock().unwrap().version;
        if v != self.plugin_version {
            self.plugin_version = v;
            self.refresh_cards_cache();
            cx.notify();
        }
        // Poll Claude plan usage limits on startup and every 3 minutes in the background.
        if self.limits_fetched.is_none_or(|t| t.elapsed() >= Duration::from_secs(180)) {
            self.refresh_claude_limits(cx);
        }
    }

    pub fn refresh_claude_limits(&mut self, cx: &mut Context<Self>) {
        if self.limits_in_flight {
            return;
        }
        self.limits_in_flight = true;
        self.limits_fetched = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let (fetched, idle_on) = cx
                .background_executor()
                .spawn(async { (crate::limits::fetch_claude_limits(), crate::session::idle_compaction_enabled()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.limits_in_flight = false;
                let changed = this.idle_compaction_enabled != idle_on;
                this.idle_compaction_enabled = idle_on;
                if let Some(lim) = fetched {
                    this.claude_limits = Some(lim);
                    cx.notify();
                } else if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn refresh_cards_cache(&mut self) {
        self.cards_by_id = Arc::new(load_cards_map());
    }

    /// Opens the worker session for card `#id`, or its project board if no worker session exists.
    pub fn open_card_ref(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(card) = self.cards_by_id.get(&id).cloned() else { return };
        if let Some(wid) = card
            .session_key
            .as_ref()
            .and_then(|k| self.sessions.iter().find(|s| &s.key == k && !s.archived))
            .or_else(|| self.sessions.iter().find(|s| s.card_id == Some(id) && !s.archived))
            .map(|s| s.id)
        {
            self.board = None;
            self.select(wid, cx);
            return;
        }
        let proj = PathBuf::from(&card.project);
        if proj.is_dir() {
            self.open_board(proj, cx);
        }
    }

    /// A click on something a plugin drew.
    /// A press on the agent's own plugin band (Claude Code mods), sent back to its engine.
    pub fn agent_ui_press(&self, plugin: &str, handle: u64) {
        let Some(s) = self.cur() else { return };
        if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
            tracing::info!(plugin, handle, "agent band press");
            c.notify("_moe/ui_press", serde_json::json!({"sessionId": a, "plugin": plugin, "handle": handle}));
        }
    }

    pub fn plugin_action(&self, plugin: &str, action: String) {
        self.plugins.action(plugin, action, self.cur().map(wit_session));
    }

    /// Turns a plugin on/off and restarts the plugin host so it takes effect.
    pub fn set_plugin_enabled(&mut self, name: &str, on: bool, cx: &mut Context<Self>) {
        tracing::info!(plugin = name, on, "plugin toggled");
        self.plugin_overrides.insert(name.to_string(), on);
        self.save_settings();
        self.plugins = moe_plugins::Host::start(&builtin_plugins_dir(), &moe_plugins::plugins_dir(), &self.plugin_overrides, self.i18n.lang.code());
        self.toasts.retain_app();
        self.plugin_version = u64::MAX;
        cx.notify();
    }
}

fn load_cards_map() -> HashMap<i64, moe_db::Card> {
    crate::store::with("cards cache", |db| db.cards(None))
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.id, c))
        .collect()
}

/// Answers permission item `idx` when the session's mode allows it without asking:
/// bypass allows everything once, accept-edits allows file edits. Returns true if answered.
fn auto_answer(s: &mut Session, idx: usize) -> bool {
    let mode = s.perm_mode.clone();
    let client = s.client.clone();
    let Some(Item::Permission(p)) = s.t.items.get_mut(idx) else { return false };
    // Questions are for the user, whatever the mode.
    if p.answer.is_some() || !p.questions.is_empty() {
        return false;
    }
    let edit = p.command.is_none() && (p.title.starts_with("Edit") || p.title.starts_with("Write") || p.title.starts_with("MultiEdit"));
    let allowed = mode == "bypassPermissions" || (mode == "acceptEdits" && edit);
    // "auto": Claude already decided; a prompt that still arrives is one it judged risky, so the user answers it.
    if !allowed {
        return false;
    }
    let Some(o) = p.options.iter().find(|o| o.kind == "allow_once").or_else(|| p.options.iter().find(|o| o.kind.starts_with("allow"))) else { return false };
    tracing::info!(sid = s.id, %mode, title = %p.title, "permission auto-approved by mode");
    if let Some(c) = client {
        c.respond(p.rpc_id.clone(), moe_acp::permission_selected(&o.id));
    }
    p.answer = Some(o.name.clone());
    true
}

fn fork_preamble(s: &Session) -> String {
    format!("This conversation continues an earlier one (forked). Here is that conversation for context:

{}", transcript_markdown(s))
}

/// User and agent messages as Markdown (tools summarized by title).
pub fn transcript_markdown(s: &Session) -> String {
    let mut out = format!("# {}

", s.display_title());
    for it in &s.t.items {
        match it {
            Item::User { text, .. } => out.push_str(&format!("**You:** {text}

")),
            Item::Agent { text, .. } => out.push_str(&format!("{text}

")),
            Item::Tool(t) => out.push_str(&format!("- {}
", t.title)),
            _ => {}
        }
    }
    out
}

/// (added, removed, files) of uncommitted work, untracked files counted as added lines.
/// Ends a session's agent for good (it would otherwise outlive Moe under its holder).
/// `stop_session`'s rule: a session may stop itself or one it started; a worker only itself.
fn may_stop(caller: u64, role: &str, target: u64, target_parent: Option<u64>) -> Result<(), String> {
    if caller == target || (role != "worker" && target_parent == Some(caller)) {
        Ok(())
    } else {
        Err(format!("session {caller} may only stop itself{}", if role == "worker" { "" } else { " or sessions it started" }))
    }
}

pub fn stop_agent(s: &Session) {
    match &s.client {
        Some(c) => c.terminate(),
        None if moe_acp::hold::alive(&s.key) => {
            if let Ok((c, _)) = Client::attach(&moe_acp::hold::sock_path(&s.key), u64::MAX) {
                c.terminate();
            }
        }
        None => {}
    }
    tracing::info!(key = %s.key, "agent stopped");
}

/// A project's icon as a local file (blocking).
fn resolve_icon(project: &std::path::Path) -> Option<PathBuf> {
    match moe_core::discover_icon(project)? {
        moe_core::ProjectIcon::File(f) => Some(f),
        moe_core::ProjectIcon::Remote(url) => {
            let dir = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Library/Caches/Moe/icons");
            let name = format!("{:016x}.png", url.bytes().fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b))));
            let file = dir.join(name);
            if file.is_file() {
                return Some(file);
            }
            std::fs::create_dir_all(&dir).ok()?;
            let ok = std::process::Command::new("curl").args(["-fsSL", "--max-time", "10", "-o"]).arg(&file).arg(&url).status().is_ok_and(|s| s.success());
            if !ok {
                tracing::debug!(%url, "project avatar not downloaded");
                let _ = std::fs::remove_file(&file);
            }
            ok.then_some(file)
        }
    }
}

/// Local branches of a repo, current first.
pub fn local_branches(dir: &std::path::Path) -> Vec<(String, bool)> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["branch", "--format=%(HEAD)%(refname:short)", "--sort=-committerdate"]).output();
    let Ok(o) = out else { return vec![] };
    let mut v: Vec<(String, bool)> = String::from_utf8_lossy(&o.stdout).lines().map(|l| (l.trim_start_matches(['*', ' ']).to_string(), l.starts_with('*'))).filter(|(b, _)| !b.is_empty()).collect();
    v.sort_by_key(|(_, cur)| !cur);
    v
}

fn git_changes(dir: &std::path::Path) -> Option<(u64, u64, usize)> {
    let run = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(dir).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let numstat = run(&["diff", "--numstat", "HEAD"]).or_else(|| run(&["diff", "--numstat"]))?;
    let (mut add, mut del, mut files) = (0, 0, 0);
    for l in numstat.lines() {
        let mut it = l.split('\t');
        add += it.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        del += it.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        files += 1;
    }
    // New files: count their lines, capped so a huge untracked tree stays cheap.
    for f in run(&["ls-files", "--others", "--exclude-standard"]).unwrap_or_default().lines().take(2000) {
        files += 1;
        if let Ok(meta) = std::fs::metadata(dir.join(f))
            && meta.len() < 2_000_000
            && let Ok(text) = std::fs::read_to_string(dir.join(f))
        {
            add += text.lines().count() as u64;
        }
    }
    Some((add, del, files))
}

/// `git worktree list --porcelain`, minus the main checkout.
fn list_worktrees(project: &std::path::Path) -> Vec<Worktree> {
    let Ok(out) = std::process::Command::new("git").args(["worktree", "list", "--porcelain"]).current_dir(project).output() else { return vec![] };
    if !out.status.success() {
        return vec![];
    }
    parse_worktrees(&String::from_utf8_lossy(&out.stdout), project)
}

fn parse_worktrees(text: &str, project: &std::path::Path) -> Vec<Worktree> {
    let mut v = vec![];
    for block in text.split("\n\n") {
        let path = block.lines().find_map(|l| l.strip_prefix("worktree ")).map(PathBuf::from);
        let branch = block.lines().find_map(|l| l.strip_prefix("branch refs/heads/")).map(str::to_string).or_else(|| block.lines().any(|l| l == "detached").then(|| "detached".into()));
        if let (Some(path), Some(branch)) = (path, branch)
            && path != project
            // Same folder through a symlink (/tmp vs /private/tmp) is still the main checkout.
            && !matches!((std::fs::canonicalize(&path), std::fs::canonicalize(project)), (Ok(a), Ok(b)) if a == b)
        {
            v.push(Worktree { path, branch });
        }
    }
    v
}

/// How `send_message` delivers to a session.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Delivery {
    /// Idle: a turn of its own.
    Send,
    /// Joins the running turn.
    Steer,
    /// Waits in `Session::queued` for the turn's end.
    Queue,
    /// Stops the running turn and goes first in the queue.
    Interrupt,
}

/// `send_message`'s choice by the target's state and the caller's `priority` (Claude Code's
/// `now`/`next`/`later`); `steers` is whether the agent can join a running turn.
fn delivery(running: bool, priority: &str, steers: bool) -> Result<Delivery, String> {
    Ok(match priority {
        "now" | "next" | "later" if !running => Delivery::Send,
        "now" => Delivery::Interrupt,
        "next" if steers => Delivery::Steer,
        "next" | "later" => Delivery::Queue,
        p => return Err(format!("priority must be now, next or later, not {p:?}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_session_only_reaches_yourself_or_sessions_you_started() {
        assert!(may_stop(1, "coordinator", 1, None).is_ok(), "itself");
        assert!(may_stop(1, "coordinator", 5, Some(1)).is_ok(), "its worker");
        assert!(may_stop(1, "coordinator", 5, Some(2)).is_err(), "another project's worker");
        assert!(may_stop(5, "worker", 5, Some(1)).is_ok(), "a worker itself");
        assert!(may_stop(5, "worker", 6, Some(5)).is_err(), "a worker never stops others");
    }

    #[test]
    fn send_message_steers_queues_or_starts_a_turn() {
        use Delivery::*;
        for p in ["now", "next", "later"] {
            assert_eq!(delivery(false, p, true), Ok(Send), "idle, {p}");
            assert_eq!(delivery(false, p, false), Ok(Send), "idle agy, {p}");
        }
        assert_eq!(delivery(true, "next", true), Ok(Steer));
        assert_eq!(delivery(true, "next", false), Ok(Queue));
        assert_eq!(delivery(true, "later", true), Ok(Queue));
        assert_eq!(delivery(true, "now", true), Ok(Interrupt));
        assert_eq!(delivery(true, "now", false), Ok(Interrupt));
        assert!(delivery(true, "soon", true).is_err());
        assert!(delivery(false, "soon", true).is_err());
    }

    #[test]
    fn worktrees_skip_the_main_checkout() {
        let text = "worktree /r\nHEAD a\nbranch refs/heads/main\n\nworktree /r-wt\nHEAD b\nbranch refs/heads/fix/x\n\nworktree /r-d\nHEAD c\ndetached\n";
        let w = parse_worktrees(text, std::path::Path::new("/r"));
        assert_eq!(w, vec![Worktree { path: "/r-wt".into(), branch: "fix/x".into() }, Worktree { path: "/r-d".into(), branch: "detached".into() }]);
    }
}

/// Bundled plugins: in the .app's Resources, or the repo's assets when running from cargo.
pub fn builtin_plugins_dir() -> PathBuf {
    let bundled = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("../Resources/plugins")));
    bundled.filter(|d| d.is_dir()).unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/plugins")))
}

pub fn wit_session(s: &Session) -> wit::Session {
    let u = &s.t.usage;
    wit::Session {
        id: s.id,
        title: s.display_title().to_string(),
        project: s.folder(),
        cwd: s.cwd.display().to_string(),
        agent: s.agent.code().to_string(),
        branch: s.branch(),
        acp_id: s.acp_id.clone(),
        usage: wit::Usage {
            cost_usd: u.cost.as_ref().filter(|(_, c)| c == "USD").map(|(a, _)| *a),
            tokens: u.tokens,
            turns: u.turns,
            agent_secs: u.agent_secs,
            context: if u.ctx_size > 0 { u.ctx_used as f32 / u.ctx_size as f32 } else { 0. },
        },
        last_message: s.t.last_agent_text().map(str::to_string),
    }
}

fn wit_decision(d: &Decision) -> (wit::Decision, Option<String>) {
    match d {
        Decision::Done => (wit::Decision::Done, None),
        Decision::Continue(Next::FixNow { what }) => (wit::Decision::FixNow, Some(what.clone())),
        Decision::Continue(Next::Verify) => (wit::Decision::Verify, None),
        Decision::Continue(Next::NextStep { step, .. }) => (wit::Decision::NextStep, Some(step.clone())),
        Decision::Continue(Next::Resume) => (wit::Decision::Resume, None),
        Decision::Stop { reason: StopWhy::Loop { what, .. } } => (wit::Decision::Loop, Some(what.clone())),
        Decision::Stop { reason: StopWhy::RoundLimit } => (wit::Decision::RoundLimit, None),
        Decision::Stop { reason: StopWhy::Cancelled } => (wit::Decision::Cancelled, None),
        Decision::Stop { reason: StopWhy::Refused } => (wit::Decision::Refused, None),
    }
}

/// Labels for an orchestrator decision.
pub fn decision_text(i: &I18n, d: &Decision) -> String {
    let v = |s: &String| -> moe_i18n::Value<'static> { s.clone().into() };
    match d {
        Decision::Done => i.t("orch-done"),
        Decision::Continue(Next::FixNow { what }) => i.ta("orch-fix", &[("what", v(what))]),
        Decision::Continue(Next::Verify) => i.t("orch-verify"),
        Decision::Continue(Next::NextStep { step, done, total }) => i.ta("orch-next", &[("step", v(step)), ("done", (*done).into()), ("total", (*total).into())]),
        Decision::Continue(Next::Resume) => i.t("orch-resume"),
        Decision::Stop { reason: StopWhy::Loop { what, times } } => i.ta("orch-loop", &[("what", v(what)), ("n", (*times).into())]),
        Decision::Stop { reason: StopWhy::RoundLimit } => i.t("orch-limit"),
        Decision::Stop { reason: StopWhy::Cancelled } => i.t("orch-cancelled"),
        Decision::Stop { reason: StopWhy::Refused } => i.t("orch-refused"),
    }
}


//! Moe's state and behaviour: sessions, sending prompts, folding agent events, the
//! orchestrator's follow-ups, Backboard sync and the sessions MCP.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui::{AppContext as _, Context, Entity, FocusHandle, ListState, Subscription, Window, actions};
use gpui_component::input::{InputEvent, TextareaState};
use gpui_component::WindowExt as _;
use moe_acp::AgentKind;
use moe_core::{Img, Level};
use moe_i18n::{I18n, Lang};

use crate::session::Session;
use crate::settings::Settings;

mod cache;
mod checks;
mod connect;
mod mcp;
mod migrate;
mod perm;
mod plugins;
mod projects;
mod queue;
mod send;
mod sessions;
mod settings;

use send::auto_answer;

pub use plugins::*;
pub use projects::*;
pub use sessions::*;

actions!(moe, [NewSession, Stop, ToggleSidebar, ToggleInspector, ToggleLang, OpenFolder, AttachImage, CopyLast, OpenSettings, Quit, Hide, HideOthers, ShowAll, FocusComposer, GoBack, GoForward, RenameSession, ForkSession, ArchiveSession, DeleteSession, Minimize, Zoom, OpenLogs, OpenPluginsDir, OpenBoard, RestartMoe, ShowTerminal, ShowBrowser, ShowSide, ShowChanges, ToggleSideArea, AskUp, AskDown, AskEnter, AskSubmit, ClearSelection, FindInChat, FindNext, FindPrev, CloseFind]);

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
    check_watches: Vec<crate::checks::Watch>,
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
    /// macOS notifications and the Dock badge.
    pub notifications: bool,
    /// Claude's --thinking-display: summarized, highlights or omitted.
    pub thinking_display: String,
    /// Permission mode for the next new session.
    pub new_perm_mode: String,
    /// Model/effort picked before the next session exists.
    pub new_model: Option<String>,
    pub new_effort: Option<String>,
    /// Models discovered per agent (from local caches, `agy models`, or live ACP sessions).
    pub discovered_models: HashMap<AgentKind, Vec<crate::session::ModelOpt>>,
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
    /// Keeps the computer awake while sessions run (`caffeinate` on macOS, execution state on Windows).
    pub keep_awake: Option<crate::platform::KeepAwake>,
    pub show_archived: bool,
    /// git changes per folder: (added, removed, files).
    pub git_changes: HashMap<PathBuf, (u64, u64, usize)>,
    /// Virtualized transcript: one list row per item / tool run, plus a footer row.
    pub list: ListState,
    /// What the list was last reset for (session, thinking expanded, view mode).
    pub list_key: Option<(u64, bool, TranscriptView)>,
    /// The chat follows new output (mirrors the list's tail-follow). Scrolling up drops it (so a
    /// running turn never pulls the user back down); reaching the bottom again, sending or
    /// switching session brings it back.
    pub follow: bool,
    /// Expanded cards: (session id, item index).
    pub open: HashSet<(u64, usize)>,
    pub plugins: moe_plugins::Host,
    pub plugin_overrides: BTreeMap<String, bool>,
    plugin_approved: BTreeMap<String, Vec<String>>,
    plugin_version: u64,
    pub(crate) toasts: crate::toast::Toasts,
    /// Texture per image address. The `Arc<[u8]>` is kept so the address can't be reused while cached.
    textures: HashMap<usize, (Arc<[u8]>, Arc<gpui::Image>)>,
    /// Per-project orchestrator settings read from SQLite; see `cache::BoardPrefs`.
    board_prefs: std::cell::RefCell<HashMap<PathBuf, (u64, Instant, cache::BoardPrefs)>>,
    /// Inspector "Review" totals per session, keyed by a cheap transcript fingerprint.
    review_cache: std::cell::RefCell<HashMap<u64, (cache::ReviewKey, std::rc::Rc<Vec<(String, usize, usize)>>)>>,
    segments_cache: HashMap<(u64, usize), (usize, Arc<Vec<moe_core::Segment>>)>,
    /// Persistent permission rules, global and per project (card #66).
    pub perm_rules: Vec<moe_core::permrules::PermRule>,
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
    pub board_lanes_scroll: gpui::ScrollHandle,
    /// Cached board cards by id (refreshed on startup and board changes) for `#<id>` hover previews.
    pub cards_by_id: Arc<HashMap<i64, moe_db::Card>>,
    /// Per card, rebuilt with the cache: (sent back to building, a reviewer is open). Feeds the sidebar badges.
    pub card_flags: Arc<HashMap<i64, (bool, bool)>>,
    /// Claude plan rate limits (5h session, 7d weekly) from `/api/oauth/usage` and `rate_limit_event`.
    pub claude_limits: Option<crate::limits::PlanLimits>,
    /// Codex plan rate limits (5h primary, 7d secondary) from `~/.codex/sessions`.
    pub codex_limits: Option<crate::limits::PlanLimits>,
    /// Extra isolated agent account profiles (`CLAUDE_CONFIG_DIR` / `CODEX_HOME`, ADR 0018).
    pub agent_profiles: Vec<crate::accounts::AgentProfile>,
    /// Usage limits keyed by `(agent, profile_id)` (`None` = default CLI profile).
    pub profile_limits: HashMap<(AgentKind, Option<String>), crate::limits::PlanLimits>,
    limits_fetched: Option<Instant>,
    limits_in_flight: bool,
    /// [moe] notes waiting for a busy coordinator, per coordinator session.
    pub coord_queue: HashMap<u64, Vec<String>>,
    /// A card is being merged (merges are serial).
    pub integrating: Option<i64>,
    /// The composer starts with "/": the command list is showing.
    pub slash_open: bool,
    /// The highlighted row of that list.
    pub slash_sel: usize,
    /// Files of a folder for the "@" list, and when they were read (mention.rs); folders being read now.
    pub mention_cache: HashMap<PathBuf, (std::time::Instant, Arc<Vec<String>>)>,
    pub mention_loading: std::collections::HashSet<PathBuf>,
    /// The composer placeholder now applied (the suggestion or the default hint).
    pub placeholder: String,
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
    /// Sidebar conversation search input (filters active + archived sessions by title & content).
    pub sidebar_search: Entity<gpui_component::input::InputState>,
    /// In-chat ⌘F search bar state (#68).
    pub chat_find_open: bool,
    pub chat_find: Entity<gpui_component::input::InputState>,
    pub chat_find_matches: Vec<usize>,
    pub chat_find_idx: usize,
    /// Active streaming prompt enhancement state.
    pub enhancing: Option<EnhanceState>,
    enhance_seq: u64,
    /// Draft before the last Enhance Prompt replacement, so the user can restore it in one click.
    pub enhance_original: Option<String>,
    /// Stage-1 alignment popover state when a draft needs user decisions.
    pub enhance_clarify: Option<EnhanceClarify>,
    /// Mini-input for the "Other" option inside the Enhance Prompt clarification popover.
    pub enhance_other_input: Entity<gpui_component::input::InputState>,
    /// User-configured AI engine for Prompt Enhancer (`None` = Auto fastest available).
    pub enhance_agent: Option<AgentKind>,
    /// User-configured model id for Prompt Enhancer (`None` = Auto fast model).
    pub enhance_model: Option<String>,
    /// User-supplied custom instructions appended alongside the predefined Prompt Enhancer rules.
    pub enhance_instructions: String,
}

/// Live UI state of an active Enhance Prompt stream inside the composer.
#[derive(Clone)]
pub struct EnhanceState {
    pub seq: u64,
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
    pub streaming: bool,
}

/// Interactive Stage-1 alignment state displayed as a floating popover over the Enhance icon.
#[derive(Clone, Debug)]
pub struct EnhanceClarify {
    pub draft: String,
    pub questions: Vec<crate::enhance::TriageQuestion>,
    pub page: usize,
    pub picked: Vec<Vec<usize>>,
    pub others: Vec<String>,
}

impl EnhanceClarify {
    pub fn new(draft: String, questions: Vec<crate::enhance::TriageQuestion>) -> Self {
        let len = questions.len();
        Self {
            draft,
            questions,
            page: 0,
            picked: vec![vec![]; len],
            others: vec![String::new(); len],
        }
    }

    pub fn other_index(&self, page: usize) -> usize {
        self.questions.get(page).map_or(0, |q| q.options.len())
    }

    pub fn is_picked(&self, page: usize, opt: usize) -> bool {
        self.picked.get(page).is_some_and(|v| v.contains(&opt))
    }

    pub fn toggle(&mut self, page: usize, opt: usize) -> bool {
        let Some(q) = self.questions.get(page) else { return false };
        let Some(list) = self.picked.get_mut(page) else { return false };
        if q.multi {
            if let Some(pos) = list.iter().position(|&x| x == opt) {
                list.remove(pos);
                false
            } else {
                list.push(opt);
                true
            }
        } else {
            list.clear();
            list.push(opt);
            true
        }
    }

    pub fn collect_answers(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (i, q) in self.questions.iter().enumerate() {
            let other_idx = q.options.len();
            let mut parts: Vec<String> = Vec::new();
            if let Some(sel) = self.picked.get(i) {
                for &idx in sel {
                    if idx < q.options.len() {
                        parts.push(q.options[idx].clone());
                    } else if idx == other_idx {
                        let custom = self.others.get(i).map_or("", String::as_str).trim();
                        if !custom.is_empty() {
                            parts.push(custom.to_string());
                        }
                    }
                }
            }
            if !parts.is_empty() {
                out.push((q.question.clone(), parts.join(" · ")));
            }
        }
        out
    }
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

pub(super) fn load_cards_map() -> HashMap<i64, moe_db::Card> {
    crate::store::with("cards cache", |db| db.cards(None))
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.id, c))
        .collect()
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
                    let popup = crate::slash::popup(&val).map(|(m, _)| m);
                    let slash = popup.is_some();
                    if popup == Some('@') && !this.slash_open {
                        this.mention_refresh(cx);
                    }
                    let empty_changed = empty != this.composer_empty;
                    this.composer_empty = empty;
                    let slash_changed = slash || this.slash_open;
                    if slash_changed {
                        this.slash_open = slash;
                        this.slash_sel = 0;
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
        let sb_search_ph = i18n.t("search-sidebar-ph");
        let chat_find_ph = i18n.t("search-chat-ph");
        let enhance_other_ph = i18n.t("enhance-other-placeholder");
        let enhance_other_input = cx.new(|cx| gpui_component::input::InputState::new(window, cx).placeholder(enhance_other_ph));
        let mut subs = subs;
        subs.push(cx.subscribe_in(&enhance_other_input, window, |this, input, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => {
                if let Some(c) = &mut this.enhance_clarify
                    && let Some(slot) = c.others.get_mut(c.page)
                {
                    *slot = input.read(cx).value().to_string();
                }
            }
            InputEvent::PressEnter { shift: false, .. } => {
                if let Some(c) = &this.enhance_clarify {
                    if c.page + 1 < c.questions.len() {
                        this.enhance_clarify_page(c.page + 1, window, cx);
                    } else {
                        this.enhance_clarify_submit(window, cx);
                    }
                }
            }
            _ => {}
        }));
        let plugins = moe_plugins::Host::start(&builtin_plugins_dir(), &moe_plugins::plugins_dir(), &s.plugins, &s.plugin_approved, lang.code());
        let cwd = s.cwd.clone().filter(|p| p.is_dir()).unwrap_or_else(moe_db::home_dir);
        let mut me = Moe {
            i18n,
            sessions: vec![],
            current: None,
            check_watches: crate::checks::load(),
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
            notifications: s.notifications.unwrap_or(true),
            thinking_display: s.thinking_display.clone().unwrap_or_else(|| "summarized".into()),
            new_model: None,
            new_perm_mode: s.perm_mode.clone().unwrap_or_else(|| "default".into()),
            new_effort: None,
            discovered_models: HashMap::new(),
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
            list: ListState::new(0, gpui::ListAlignment::Top, gpui::px(600.)),
            list_key: None,
            follow: true,
            open: HashSet::new(),
            plugins,
            plugin_overrides: s.plugins.clone(),
            plugin_approved: s.plugin_approved.clone(),
            plugin_version: 0,
            toasts: crate::toast::Toasts::default(),
            textures: HashMap::new(),
            review_cache: std::cell::RefCell::default(),
            board_prefs: std::cell::RefCell::default(),
            segments_cache: HashMap::new(),
            perm_rules: perm::load_rules(),
            composer_empty: true,
            notify_scheduled: false,
            selected_sessions: HashSet::new(),
            last_selected_session: None,
            ticking: false,
            focus: cx.focus_handle(),
            _subs: subs,
            board: None,
            board_version: 0,
            board_lanes_scroll: gpui::ScrollHandle::new(),
            cards_by_id: Arc::new(load_cards_map()),
            card_flags: Arc::default(),
            claude_limits: None,
            codex_limits: None,
            agent_profiles: crate::accounts::load_profiles(),
            profile_limits: HashMap::new(),
            limits_fetched: None,
            limits_in_flight: false,
            coord_queue: HashMap::new(),
            integrating: None,
            slash_open: false,
            slash_sel: 0,
            mention_cache: HashMap::new(),
            mention_loading: std::collections::HashSet::new(),
            placeholder: String::new(),
            layouts: HashMap::new(),
            pane_flex: crate::store::with("pane flex", |db| db.setting("pane_flex")).flatten().and_then(|v| v.parse().ok()).unwrap_or(0.8),
            panels: crate::panels::Panels::new(window, cx, side_placeholder),
            project_icons: HashMap::new(),
            project_names: s.names.clone(),
            custom_icons: s.icons.clone(),
            idle_compaction_enabled: crate::session::idle_compaction_enabled(),
            sidebar_search: cx.new(|cx| gpui_component::input::InputState::new(window, cx).placeholder(sb_search_ph)),
            chat_find_open: false,
            chat_find: cx.new(|cx| gpui_component::input::InputState::new(window, cx).placeholder(chat_find_ph)),
            chat_find_matches: vec![],
            chat_find_idx: 0,
            enhancing: None,
            enhance_seq: 0,
            enhance_original: None,
            enhance_clarify: None,
            enhance_other_input,
            enhance_agent: s.enhance_agent.as_deref().and_then(AgentKind::from_code),
            enhance_model: s.enhance_model.clone().filter(|v| !v.trim().is_empty()),
            enhance_instructions: s.enhance_instructions.clone().unwrap_or_default(),
        };
        me.add_project(me.cwd.clone(), cx);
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
        me.start_check_monitor(cx);
        // Plugins run on their own thread: pick up what they asked for and repaint when they drew.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                if this.update(cx, Moe::pump_plugins).is_err() {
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
        let sb_search = me.sidebar_search.clone();
        me._subs.push(cx.subscribe_in(&sb_search, window, |_, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        }));
        let cf_in = me.chat_find.clone();
        me._subs.push(cx.subscribe_in(&cf_in, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::Change => this.recompute_chat_find(true, cx),
            InputEvent::PressEnter { shift, .. } => this.step_chat_find(!shift, cx),
            _ => {}
        }));
        // Orchestrator rails: renew active workers' leases, expire silent ones.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(60)).await;
                if this.update(cx, Moe::leases_tick).is_err() {
                    break;
                }
            }
        })
        .detach();
        // Discover real model lists for Codex (local cache) and Antigravity (`agy models`) off the UI thread.
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let mut map = HashMap::new();
                    let codex = crate::session::codex_cached_models();
                    if !codex.is_empty() {
                        map.insert(AgentKind::Codex, codex);
                    }
                    let agy = crate::session::discover_agy_models();
                    if !agy.is_empty() {
                        map.insert(AgentKind::Agy, agy);
                    }
                    map
                })
                .await;
            if !found.is_empty() {
                let _ = this.update(cx, |this, cx| {
                    for (agent, models) in found {
                        this.discovered_models.entry(agent).or_insert_with(|| models.clone());
                        for s in &mut this.sessions {
                            if s.agent == agent && crate::session::is_placeholder_models(&s.models) {
                                s.models.clone_from(&models);
                            }
                        }
                    }
                    this.board_version += 1;
                    cx.notify();
                });
            }
        })
        .detach();
        let composer = me.composer.clone();
        cx.defer_in(window, move |_, window, cx| composer.update(cx, |s, cx| s.focus(window, cx)));
        me
    }

    /// Extra env vars for spawning an agent under `profile_id` (`CLAUDE_CONFIG_DIR` / `CODEX_HOME`).
    pub fn profile_env(&self, agent: AgentKind, profile_id: Option<&str>) -> Vec<(String, String)> {
        let Some(pid) = profile_id else { return vec![] };
        self.agent_profiles
            .iter()
            .find(|p| p.id == pid && p.agent_kind() == Some(agent))
            .and_then(crate::accounts::AgentProfile::env_pair)
            .into_iter()
            .collect()
    }

    /// Display label for `profile_id`, if it refers to an extra profile of `agent`.
    pub fn profile_label(&self, agent: AgentKind, profile_id: Option<&str>) -> Option<String> {
        let pid = profile_id?;
        self.agent_profiles
            .iter()
            .find(|p| p.id == pid && p.agent_kind() == Some(agent))
            .map(|p| p.label.clone())
    }

    /// Returns the known usage limits for `(agent, profile_id)`.
    pub fn limits_for(&self, agent: AgentKind, profile_id: Option<&str>) -> Option<&crate::limits::PlanLimits> {
        if let Some(lim) = self.profile_limits.get(&(agent, profile_id.map(str::to_string))) {
            return Some(lim);
        }
        if profile_id.is_none() {
            return match agent {
                AgentKind::Claude => self.claude_limits.as_ref(),
                AgentKind::Codex => self.codex_limits.as_ref(),
                AgentKind::Agy => None,
            };
        }
        None
    }

    /// Adds a new isolated account profile for `agent`, saves it, and launches the CLI login flow.
    pub fn add_agent_profile(&mut self, agent: AgentKind, cx: &mut Context<Self>) {
        let Some(profile) = crate::accounts::create_profile(agent, &self.agent_profiles, None) else { return };
        if let Err(e) = crate::accounts::launch_profile_login(&profile) {
            tracing::warn!(profile = %profile.id, error = %e, "could not launch profile login");
        }
        self.agent_profiles.push(profile);
        crate::accounts::save_profiles(&self.agent_profiles);
        self.limits_fetched = None;
        cx.notify();
    }

    /// Removes an extra profile from Moe's list (leaves files on disk untouched for safety).
    pub fn remove_agent_profile(&mut self, id: &str, cx: &mut Context<Self>) {
        self.agent_profiles.retain(|p| p.id != id);
        crate::accounts::save_profiles(&self.agent_profiles);
        self.profile_limits.retain(|(_, pid), _| pid.as_deref() != Some(id));
        cx.notify();
    }

    /// Opens the in-chat ⌘F search bar and focuses its input (#68).
    pub fn open_chat_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_find_open = true;
        self.chat_find.update(cx, |s, cx| s.focus(window, cx));
        self.recompute_chat_find(true, cx);
        cx.notify();
    }

    pub fn close_chat_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.chat_find_open {
            return;
        }
        self.chat_find_open = false;
        self.chat_find_matches.clear();
        self.chat_find_idx = 0;
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub fn recompute_chat_find(&mut self, jump_first: bool, cx: &mut Context<Self>) {
        let query = self.chat_find.read(cx).value().to_string();
        let matches = self
            .cur()
            .map(|s| {
                let rows = crate::view::transcript_rows(&s.t.items);
                crate::search::matching_rows(&s.t.items, &rows, &query)
            })
            .unwrap_or_default();
        self.chat_find_matches = matches;
        if self.chat_find_matches.is_empty() {
            self.chat_find_idx = 0;
        } else if jump_first || self.chat_find_idx >= self.chat_find_matches.len() {
            self.chat_find_idx = 0;
            let row = self.chat_find_matches[0];
            self.follow = false;
            self.list.scroll_to_reveal_item(row);
        }
        cx.notify();
    }

    pub fn step_chat_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        if !self.chat_find_open {
            return;
        }
        if self.chat_find_matches.is_empty() {
            self.recompute_chat_find(true, cx);
            return;
        }
        let len = self.chat_find_matches.len();
        self.chat_find_idx = if forward { (self.chat_find_idx + 1) % len } else { (self.chat_find_idx + len - 1) % len };
        let row = self.chat_find_matches[self.chat_find_idx];
        self.follow = false;
        self.list.scroll_to_reveal_item(row);
        cx.notify();
    }

    /// Opens a session from sidebar/global search and jumps straight to the first match (#68).
    pub fn open_search_hit(&mut self, sid: u64, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.board = None;
        self.select(sid, cx);
        if !query.trim().is_empty() {
            self.chat_find_open = true;
            self.chat_find.update(cx, |s, cx| s.set_value(query, window, cx));
            self.recompute_chat_find(true, cx);
        }
        cx.notify();
    }

    /// Best known model list for `agent`: live/discovered models first, built-in fallback last.
    pub fn models_for(&self, agent: AgentKind) -> Vec<crate::session::ModelOpt> {
        if let Some(m) = self.discovered_models.get(&agent)
            && !crate::session::is_placeholder_models(m)
        {
            return m.clone();
        }
        if let Some(s) = self.sessions.iter().find(|s| s.agent == agent && !crate::session::is_placeholder_models(&s.models)) {
            return s.models.clone();
        }
        crate::session::default_models(agent)
    }
}

//! The session's tile layout, after Claude Desktop's side panes: the chat and the panes
//! the user opens (Alterações, Navegador, Terminal, Conversa paralela, Tarefas) are tiles
//! of one tree (`crate::tiles`), resized by dragging the splitters between them, remembered
//! per session. With no pane chosen, the side area lists them, like Claude's.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use gpui::{AnimationExt as _, Bounds, Context, FocusHandle, Pixels, Window, prelude::*};
use gpui_component::input::{InputState, TextareaState};

use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::DropdownMenu as _;
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _};

use crate::app::Moe;

use crate::tiles::Pane;

mod browser;
mod changes;
mod diff;
mod layout;
mod plugin;
mod side;
mod tasks;
mod terminal;

pub use plugin::*;
pub(crate) use tasks::*;
pub use terminal::*;

pub(crate) const SPLITTER_HIT: f32 = 10.;

/// State the panes keep across renders.
pub struct Panels {
    /// Session → its Terminal tabs (the user's and the ones its agent opened).
    pub terms: HashMap<u64, Vec<TermTab>>,
    /// Session → the tab on screen.
    pub term_tab: HashMap<u64, u32>,
    next_tab: u32,
    /// Pane → how many times it was opened (keys its entrance animation).
    pub opened: HashMap<Pane, u64>,
    split_drag: Option<SplitDrag>,
    pub term_focus: FocusHandle,
    pub term_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub ticking: bool,
    pub web: Option<Rc<moe_web::Web>>,
    pub web_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub web_url: gpui::Entity<InputState>,
    pub web_errors: Vec<moe_web::BrowserError>,
    pub web_polling: bool,
    pub web_overlay_data: Option<String>,
    pub web_overlay_opacity: f32,
    pub web_overlay_split: f32,
    /// Main session → its side conversation.
    pub side: HashMap<u64, u64>,
    pub side_input: gpui::Entity<TextareaState>,
    /// Alterações: (when read, files with +/−), and the file whose diff is open.
    pub changes: Option<(Instant, Vec<(String, u64, u64)>)>,
    pub change_open: Option<String>,
    /// `git diff HEAD -- file` of the open file, fetched in the background: (file, text).
    change_diff: Option<(String, String)>,
    changes_busy: bool,
    /// Pending review comments per session; the line being commented/edited, and its input.
    comments: HashMap<u64, Vec<diff::Comment>>,
    comment_edit: Option<diff::Comment>,
    comment_input: gpui::Entity<TextareaState>,
    commit_input: gpui::Entity<TextareaState>,
    git_info: Option<changes::GitStatusInfo>,
    git_action_busy: bool,
    git_action_msg: Option<(bool, String)>,
    confirm_base_commit: bool,
    diff_select_mode: bool,
    changes_scope: Option<(u64, std::path::PathBuf)>,
    last_save: Option<Instant>,
    /// Tarefas: background tasks expanded to their summary, and "Concluído" folded.
    pub tasks_open: HashSet<String>,
    pub tasks_done_closed: bool,
    /// Sessions whose Subagentes list is expanded past `SUBS_SHOWN` rows.
    pub subs_open: HashSet<u64>,
    /// Expanded subagent tool rows in the Inspector (`(session_id, tool_id)`).
    pub sub_detail_open: HashSet<(u64, String)>,
    /// Orchestrators whose agent list in the sidebar is expanded past `SUBS_SHOWN`.
    pub agents_open: HashSet<u64>,
    /// A 1 s redraw is pending for the live elapsed times.
    tasks_tick: bool,
}

impl Panels {
    pub fn new(window: &mut Window, cx: &mut Context<Moe>, placeholder: String) -> Self {
        Panels {
            terms: HashMap::new(),
            term_tab: HashMap::new(),
            next_tab: 1,
            opened: HashMap::new(),
            split_drag: None,
            term_focus: cx.focus_handle(),
            term_bounds: Rc::new(Cell::new(Bounds::default())),
            ticking: false,
            web: None,
            web_bounds: Rc::new(Cell::new(Bounds::default())),
            web_url: cx.new(|cx| InputState::new(window, cx).placeholder("localhost:3000")),
            web_errors: Vec::new(),
            web_polling: false,
            web_overlay_data: None,
            web_overlay_opacity: 0.45,
            web_overlay_split: 100.0,
            side: HashMap::new(),
            side_input: cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 6).submit_on_enter(true).placeholder(placeholder)),
            changes: None,
            change_open: None,
            change_diff: None,
            changes_busy: false,
            comments: HashMap::new(),
            comment_edit: None,
            comment_input: cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 6)),
            commit_input: cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 5)),
            git_info: None,
            git_action_busy: false,
            git_action_msg: None,
            confirm_base_commit: false,
            diff_select_mode: false,
            changes_scope: None,
            last_save: None,
            tasks_open: HashSet::new(),
            tasks_done_closed: false,
            subs_open: HashSet::new(),
            sub_detail_open: HashSet::new(),
            agents_open: HashSet::new(),
            tasks_tick: false,
        }
    }
}

/// The divider's initial position and the pointer position when pressed.
#[derive(Clone, Copy)]
struct SplitDrag {
    session: u64,
    stack: u64,
    index: usize,
    start: Pixels,
    fraction: f32,
}

/// flex-grow with a weight (GPUI only has `flex_grow()` = 1).
pub(super) fn grow(mut d: gpui::Div, w: f32) -> gpui::Div {
    d.style().flex_grow = Some(w);
    d
}

/// Claude's --cds-ease-out, cubic-bezier(.165, .84, .44, 1), is the quartic ease-out.
pub(super) fn ease_out_quart(t: f32) -> f32 {
    1. - (1. - t).powi(4)
}

pub(super) fn relative_85() -> gpui::DefiniteLength {
    gpui::relative(0.85)
}

//! Menu bar item: Moe's state at a glance and "quit everything". `Snapshot` → `Model` (title,
//! dot, menu) and `orphan_holders` are pure and tested; `native` draws an `NSStatusItem`.
//! gpui has no status-item API, so the `AppKit` side is objc2, created and used on the main thread.

#![cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]

use std::path::Path;

use gpui::{Global, WeakEntity};
use moe_i18n::{I18n, Lang};

use crate::app::Moe;

/// The running Moe view (a new one per window): set by main.rs whenever it opens the window.
pub struct CurrentMoe(pub WeakEntity<Moe>);
impl Global for CurrentMoe {}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionRow {
    pub id: u64,
    pub title: String,
    pub project: String,
    pub worker: bool,
    /// A turn is running, the agent is connecting or awake (background tasks).
    pub active: bool,
    /// An unanswered question or permission.
    pub waiting: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CardRow {
    pub id: i64,
    pub title: String,
    /// The loaded session of the worker holding it.
    pub session: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub lang: Lang,
    pub sessions: Vec<SessionRow>,
    pub needs_you: Vec<CardRow>,
    /// Sum of the worker limits of the projects that have workers running.
    pub wip_limit: i64,
    /// Cards in WIP (a worker holds them: building, validating, `needs_you`), as the board counts them.
    pub wip: usize,
    /// With the window closed (no sessions loaded): live holders, i.e. agents still working.
    pub holders: usize,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self { lang: Lang::En, sessions: vec![], needs_you: vec![], wip_limit: 0, wip: 0, holders: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Focus(u64),
    Open,
    /// Quit Moe, agents keep running under their holders.
    QuitApp,
    QuitAll,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Header(String),
    Item(String, Act),
    Separator,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// Text beside the icon: "● 2/3", "●" or "2/3"; empty when idle.
    pub title: String,
    pub entries: Vec<Entry>,
}

impl Snapshot {
    pub fn running(&self) -> usize {
        self.sessions.iter().filter(|s| s.active).count() + self.holders
    }

    pub fn needs_user(&self) -> bool {
        !self.needs_you.is_empty() || self.sessions.iter().any(|s| s.waiting)
    }

    pub fn model(&self) -> Model {
        let i = I18n::new(self.lang);
        let (n, w) = (self.running(), self.wip);
        let counts = (w > 0).then(|| format!("{w}/{}", self.wip_limit));
        let title = [self.needs_user().then(|| "●".to_string()), counts].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let header = if self.holders > 0 && self.sessions.is_empty() {
            i.ta("tray-detached", &[("n", self.holders.into())])
        } else if n == 0 && w == 0 {
            i.t("tray-idle")
        } else { i.ta("tray-header", &[("n", n.into()), ("w", w.into()), ("l", self.wip_limit.into())]) };
        let mut entries = vec![Entry::Header(header)];
        for s in self.sessions.iter().filter(|s| s.active || s.waiting) {
            let label = if s.waiting { i.ta("tray-session-needs", &[("title", s.title.as_str().into())]) } else { s.title.clone() };
            entries.push(Entry::Item(format!("{label} · {}", s.project), Act::Focus(s.id)));
        }
        for c in &self.needs_you {
            entries.push(Entry::Item(i.ta("tray-needs", &[("id", c.id.into()), ("title", c.title.as_str().into())]), c.session.map_or(Act::Open, Act::Focus)));
        }
        entries.extend([
            Entry::Separator,
            Entry::Item(i.t("tray-open"), Act::Open),
            Entry::Item(i.t("tray-quit-app"), Act::QuitApp),
            Entry::Item(i.t("tray-quit-all"), Act::QuitAll),
        ]);
        Model { title, entries }
    }
}

/// What the item with this tag does in a menu: tags count the clickable items in order.
pub fn act_at(entries: &[Entry], tag: isize) -> Option<Act> {
    entries.iter().filter_map(|e| if let Entry::Item(_, a) = e { Some(*a) } else { None }).nth(usize::try_from(tag).ok()?)
}

/// Keys of the `*.sock` files in a holders folder.
pub fn sock_keys(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut keys: Vec<String> = rd.filter_map(Result::ok).filter_map(|e| e.file_name().to_str()?.strip_suffix(".sock").map(str::to_string)).collect();
    keys.sort();
    keys
}

/// Holders whose session Moe has not loaded (stopping the loaded ones goes through `stop_agent`).
pub fn orphan_holders(loaded: &[String], socks: Vec<String>) -> Vec<String> {
    socks.into_iter().filter(|k| !loaded.contains(k)).collect()
}

impl Moe {
    pub fn tray_snapshot(&self) -> Snapshot {
        let cards = crate::store::with("cards", |db| db.cards(None)).unwrap_or_default();
        let name = |p: &str| Path::new(p).file_name().map_or_else(|| p.to_string(), |n| n.to_string_lossy().into_owned());
        let mut sessions = vec![];
        for s in self.sessions.iter().filter(|s| !s.archived) {
            let active = s.running || s.connecting || s.t.awake.is_some();
            let waiting = s.t.items.iter().any(|it| matches!(it, moe_core::Item::Permission(p) if p.answer.is_none()));
            if !(active || waiting) {
                continue;
            }
            let card = s.card_id.and_then(|id| cards.iter().find(|c| c.id == id));
            let project = card.map_or_else(|| s.cwd.to_string_lossy().into_owned(), |c| c.project.clone());
            sessions.push(SessionRow { id: s.id, title: s.title.clone(), project: name(&project), worker: s.role == "worker", active, waiting });
        }
        let needs_you = cards
            .iter()
            .filter(|c| c.lane == "needs_you")
            .map(|c| CardRow { id: c.id, title: c.title.clone(), session: self.sessions.iter().find(|s| c.session_key.as_deref() == Some(s.key.as_str())).map(|s| s.id) })
            .collect();
        // As the board: cards in WIP over each such project's limit.
        let mut by_project: Vec<(&str, usize)> = vec![];
        for c in cards.iter().filter(|c| c.in_wip()) {
            match by_project.iter_mut().find(|(p, _)| *p == c.project) {
                Some((_, n)) => *n += 1,
                None => by_project.push((&c.project, 1)),
            }
        }
        let wip_limit = by_project.iter().map(|(p, _)| crate::orchestra::wip_limit(Path::new(p))).sum();
        let wip = by_project.iter().map(|(_, n)| n).sum();
        Snapshot { lang: self.i18n.lang, sessions, needs_you, wip_limit, wip, holders: 0 }
    }
}

#[cfg(target_os = "macos")]
pub use native::install;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod native {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use gpui::{App, AsyncApp};
    use moe_i18n::{I18n, Lang};
    use objc2::AnyThread as _;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSApplication, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength};
    use objc2_foundation::{NSData, NSObject, NSObjectProtocol, NSSize, NSString};

    use super::{Act, CurrentMoe, Entry, Model, Snapshot, act_at, orphan_holders, sock_keys};
    use crate::app::Moe;

    /// Menu clicks (item tags), drained by the poll loop on the main thread.
    static CLICKS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "MoeTrayTarget"]
        struct Target;

        unsafe impl NSObjectProtocol for Target {}

        impl Target {
            #[unsafe(method(fire:))]
            fn fire(&self, sender: &NSMenuItem) {
                CLICKS.lock().unwrap().push(sender.tag());
            }
        }
    );

    struct Tray {
        item: Retained<NSStatusItem>,
        target: Retained<Target>,
        mtm: MainThreadMarker,
        shown: Option<Model>,
        last: Option<Snapshot>,
    }

    impl Tray {
        fn new(mtm: MainThreadMarker) -> Self {
            let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
            let target: Retained<Target> = unsafe { msg_send![mtm.alloc::<Target>(), init] };
            if let Some(button) = item.button(mtm) {
                let png = include_bytes!("../../../assets/moe-tray.png");
                if let Some(img) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png)) {
                    img.setSize(NSSize::new(18., 18.));
                    img.setTemplate(true);
                    button.setImage(Some(&img));
                }
            }
            Self { item, target, mtm, shown: None, last: None }
        }

        fn show(&mut self, m: &Model) {
            if self.shown.as_ref() == Some(m) {
                return;
            }
            if let Some(button) = self.item.button(self.mtm) {
                button.setTitle(&NSString::from_str(&if m.title.is_empty() { String::new() } else { format!(" {}", m.title) }));
            }
            let menu = NSMenu::new(self.mtm);
            menu.setAutoenablesItems(false);
            let mut acts = 0;
            for e in &m.entries {
                match e {
                    Entry::Separator => menu.addItem(&NSMenuItem::separatorItem(self.mtm)),
                    Entry::Header(t) => {
                        let it = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(self.mtm.alloc(), &NSString::from_str(t), None, &NSString::new()) };
                        it.setEnabled(false);
                        menu.addItem(&it);
                    }
                    Entry::Item(t, _) => {
                        let it = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(self.mtm.alloc(), &NSString::from_str(t), Some(sel!(fire:)), &NSString::new()) };
                        unsafe { it.setTarget(Some(&*self.target as &AnyObject)) };
                        it.setTag(acts);
                        acts += 1;
                        menu.addItem(&it);
                    }
                }
            }
            self.item.setMenu(Some(&menu));
            self.shown = Some(m.clone());
        }
    }

    /// Puts the item in the menu bar and keeps it current (every 500 ms) and clickable.
    pub fn install(cx: &mut App) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let mut tray = Tray::new(mtm);
        cx.spawn(async move |cx| loop {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let moe = cx.update(|cx| cx.try_global::<CurrentMoe>().and_then(|g| g.0.upgrade()));
            let snap = match moe {
                Some(m) => cx.update(|cx| m.read(cx).tray_snapshot()),
                // Window closed: the agents still run under their holders.
                None => Snapshot { holders: sock_keys(&moe_acp::hold::run_dir()).iter().filter(|k| moe_acp::hold::alive(k)).count(), lang: tray.last.as_ref().map_or(Lang::En, |s| s.lang), ..Default::default() },
            };
            // Clicks belong to the menu that was on screen: resolve them before it is rebuilt.
            let clicks = std::mem::take(&mut *CLICKS.lock().unwrap());
            let acts: Vec<Act> = clicks.into_iter().filter_map(|tag| act_at(&tray.shown.as_ref()?.entries, tag)).collect();
            if tray.last.as_ref() != Some(&snap) {
                tray.show(&snap.model());
                tray.last = Some(snap.clone());
            }
            for a in acts {
                run(a, &snap, cx).await;
            }
        })
        .detach();
    }

    async fn run(a: Act, snap: &Snapshot, cx: &mut AsyncApp) {
        match a {
            Act::Open => {
                cx.update(crate::open_main_window);
            },
            Act::Focus(id) => {
                let () = cx.update(|cx| {
                    crate::open_main_window(cx);
                    if let Some(m) = cx.try_global::<CurrentMoe>().and_then(|g| g.0.upgrade()) {
                        m.update(cx, |m, cx| m.select(id, cx));
                    }
                });
            }
            Act::QuitApp => cx.update(|cx| {
                crate::save_sessions(cx);
                cx.quit();
            }),
            Act::QuitAll => quit_all(snap, cx).await,
        }
    }

    async fn quit_all(snap: &Snapshot, cx: &mut AsyncApp) {
        let busy = snap.running();
        if busy > 0 && !confirm(snap, busy) {
            return;
        }
        // Loaded sessions stop like everywhere else; holders without a loaded session by their socket.
        let keys = cx
            .update(|cx| {
                let moe = cx.try_global::<CurrentMoe>().and_then(|g| g.0.upgrade());
                let loaded: Vec<String> = moe.map(|m| m.read(cx).sessions.iter().map(|s| s.key.clone()).collect()).unwrap_or_default();
                let mut all = loaded.clone();
                if let Some(m) = cx.try_global::<CurrentMoe>().and_then(|g| g.0.upgrade()) {
                    m.read(cx).sessions.iter().for_each(crate::app::stop_agent);
                }
                for k in orphan_holders(&loaded, sock_keys(&moe_acp::hold::run_dir())) {
                    let key = k.clone();
                    std::thread::spawn(move || moe_acp::hold::kill(&key));
                    all.push(k);
                }
                all
            });
        // The holders exit by themselves once their agent is gone: give them a moment.
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(3) && keys.iter().any(|k| moe_acp::hold::alive(k)) {
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = tx.send(());
        });
        let _ = rx.await;
        tracing::info!("quitting Moe and all agents from the menu bar");
        let () = cx.update(|cx| {
            crate::save_sessions(cx);
            cx.quit();
        });
    }

    fn confirm(snap: &Snapshot, busy: usize) -> bool {
        let Some(mtm) = MainThreadMarker::new() else { return false };
        let i = I18n::new(snap.lang);
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&i.t("tray-confirm-title")));
        alert.setInformativeText(&NSString::from_str(&i.ta("tray-confirm-body", &[("n", busy.into())])));
        alert.addButtonWithTitle(&NSString::from_str(&i.t("tray-confirm-quit")));
        alert.addButtonWithTitle(&NSString::from_str(&i.t("tray-confirm-cancel")));
        NSApplication::sharedApplication(mtm).activate();
        alert.runModal() == NSAlertFirstButtonReturn
    }
}

#[cfg(windows)]
pub use windows_tray::install;

#[cfg(windows)]
mod windows_tray {
    use std::time::{Duration, Instant};

    use gpui::{App, AsyncApp};
    use moe_i18n::{I18n, Lang};

    use super::{Act, CurrentMoe, Entry, Model, Snapshot, act_at, orphan_holders, sock_keys};
    use crate::platform::windows_tray as native;

    fn to_menu_items(m: &Model) -> Vec<native::MenuItem> {
        let mut tag = 0isize;
        m.entries
            .iter()
            .map(|e| match e {
                Entry::Separator => native::MenuItem::Separator,
                Entry::Header(t) => native::MenuItem::Header(t.clone()),
                Entry::Item(t, _) => {
                    let cur = tag;
                    tag += 1;
                    native::MenuItem::Item(t.clone(), cur)
                }
            })
            .collect()
    }

    pub fn install(cx: &mut App) {
        native::start();
        let mut shown: Option<Model> = None;
        let mut last: Option<Snapshot> = None;
        cx.spawn(async move |cx| loop {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let moe = cx.update(|cx| cx.try_global::<CurrentMoe>().and_then(|g| g.0.upgrade()));
            let snap = match moe {
                Some(m) => cx.update(|cx| m.read(cx).tray_snapshot()),
                None => Snapshot {
                    holders: sock_keys(&moe_acp::hold::run_dir()).iter().filter(|k| moe_acp::hold::alive(k)).count(),
                    lang: last.as_ref().map_or(Lang::En, |s| s.lang),
                    ..Default::default()
                },
            };
            let clicks = native::take_clicks();
            let acts: Vec<Act> = clicks
                .into_iter()
                .filter_map(|tag| act_at(&shown.as_ref()?.entries, tag))
                .collect();
            if last.as_ref() != Some(&snap) {
                let model = snap.model();
                let tip = if model.title.is_empty() {
                    "Moe".to_string()
                } else {
                    format!("Moe — {}", model.title)
                };
                native::update(&tip, to_menu_items(&model));
                shown = Some(model);
                last = Some(snap.clone());
            }
            for a in acts {
                run(a, &snap, cx).await;
            }
        })
        .detach();
    }

    async fn run(a: Act, snap: &Snapshot, cx: &mut AsyncApp) {
        match a {
            Act::Open => {
                cx.update(crate::open_main_window);
            }
            Act::Focus(id) => {
                let () = cx.update(|cx| {
                    crate::open_main_window(cx);
                    if let Some(m) = cx.try_global::<CurrentMoe>().and_then(|g| g.0.upgrade()) {
                        m.update(cx, |m, cx| m.select(id, cx));
                    }
                });
            }
            Act::QuitApp => cx.update(|cx| {
                crate::save_sessions(cx);
                crate::platform::shutdown_tray();
                cx.quit();
            }),
            Act::QuitAll => quit_all(snap, cx).await,
        }
    }

    async fn quit_all(snap: &Snapshot, cx: &mut AsyncApp) {
        let busy = snap.running();
        if busy > 0 {
            let i = I18n::new(snap.lang);
            let title = i.t("tray-confirm-title");
            let body = i.ta("tray-confirm-body", &[("n", busy.into())]);
            if !native::confirm_dialog(&title, &body) {
                return;
            }
        }
        let keys = cx.update(|cx| {
            let moe = cx.try_global::<CurrentMoe>().and_then(|g| g.0.upgrade());
            let loaded: Vec<String> = moe.map(|m| m.read(cx).sessions.iter().map(|s| s.key.clone()).collect()).unwrap_or_default();
            let mut all = loaded.clone();
            if let Some(m) = cx.try_global::<CurrentMoe>().and_then(|g| g.0.upgrade()) {
                m.read(cx).sessions.iter().for_each(crate::app::stop_agent);
            }
            for k in orphan_holders(&loaded, sock_keys(&moe_acp::hold::run_dir())) {
                let key = k.clone();
                std::thread::spawn(move || moe_acp::hold::kill(&key));
                all.push(k);
            }
            all
        });
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(3) && keys.iter().any(|k| moe_acp::hold::alive(k)) {
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = tx.send(());
        });
        let _ = rx.await;
        tracing::info!("quitting Moe and all agents from the Windows tray");
        let () = cx.update(|cx| {
            crate::save_sessions(cx);
            crate::platform::shutdown_tray();
            cx.quit();
        });
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn install(_: &mut gpui::App) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, active: bool, worker: bool, waiting: bool) -> SessionRow {
        SessionRow { id, title: format!("t{id}"), project: "moe".into(), worker, active, waiting }
    }

    #[test]
    fn idle_has_no_title_and_no_dot() {
        let m = Snapshot::default().model();
        assert_eq!(m.title, "");
        assert_eq!(m.entries[0], Entry::Header("No sessions running".into()));
    }

    #[test]
    fn workers_show_count_over_limit() {
        let s = Snapshot { sessions: vec![row(1, true, true, false), row(2, true, true, false), row(3, true, false, false)], wip_limit: 3, wip: 2, ..Default::default() };
        let m = s.model();
        assert_eq!(m.title, "2/3");
        assert_eq!(m.entries[0], Entry::Header("3 sessions running · 2/3 workers".into()));
        assert_eq!(m.entries[1], Entry::Item("t1 · moe".into(), Act::Focus(1)));
    }

    #[test]
    fn needs_you_adds_dot_and_items() {
        let s = Snapshot {
            sessions: vec![row(1, true, true, false)],
            needs_you: vec![CardRow { id: 7, title: "Pick".into(), session: Some(1) }, CardRow { id: 8, title: "Other".into(), session: None }],
            wip_limit: 3,
            wip: 1,
            ..Default::default()
        };
        let m = s.model();
        assert_eq!(m.title, "● 1/3");
        assert!(m.entries.contains(&Entry::Item("Needs you: #7 Pick".into(), Act::Focus(1))));
        assert!(m.entries.contains(&Entry::Item("Needs you: #8 Other".into(), Act::Open)));
        let waiting = Snapshot { sessions: vec![row(2, false, false, true)], ..Default::default() };
        assert_eq!(waiting.model().title, "●");
        assert!(waiting.model().entries.contains(&Entry::Item("Waiting for you: t2 · moe".into(), Act::Focus(2))));
    }

    #[test]
    fn menu_ends_with_the_three_actions() {
        let tail: Vec<_> = Snapshot::default().model().entries.into_iter().rev().take(4).collect();
        assert_eq!(tail[3], Entry::Separator);
        assert_eq!(tail[0], Entry::Item("Quit Moe and all agents…".into(), Act::QuitAll));
        assert_eq!(tail[1], Entry::Item("Quit Moe only (agents keep running)".into(), Act::QuitApp));
    }

    #[test]
    fn clicks_resolve_against_the_menu_they_were_made_in() {
        let before = Snapshot { sessions: vec![row(1, true, false, false)], ..Default::default() }.model().entries;
        let after = Snapshot::default().model().entries;
        // Item 0 was session 1 on screen; in the rebuilt menu it would have been "Open Moe".
        assert_eq!(act_at(&before, 0), Some(Act::Focus(1)));
        assert_eq!(act_at(&after, 0), Some(Act::Open));
        assert_eq!(act_at(&before, 3), Some(Act::QuitAll));
        assert_eq!(act_at(&before, 4), None);
        assert_eq!(act_at(&before, -1), None);
    }

    #[test]
    fn idle_workers_in_wip_still_count() {
        // Three cards held by workers sitting in review/needs_you: the board says 3/3, so does the tray.
        let s = Snapshot { wip: 3, wip_limit: 3, ..Default::default() };
        assert_eq!(s.model().title, "3/3");
    }

    #[test]
    fn closed_window_still_reports_running_holders() {
        let s = Snapshot { holders: 2, ..Default::default() };
        assert_eq!(s.running(), 2);
        assert_eq!(s.model().entries[0], Entry::Header("2 agents running in the background".into()));
    }

    #[test]
    fn only_unloaded_holders_are_orphans() {
        let dir = std::env::temp_dir().join(format!("moe-tray-socks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["a.sock", "b.sock", "c.txt"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let socks = sock_keys(&dir);
        assert_eq!(socks, ["a", "b"]);
        assert_eq!(orphan_holders(&["a".into()], socks), ["b"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

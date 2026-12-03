//! Moe: a native desktop for producing things with coding agents (Claude Code, Codex,
//! Antigravity) over ACP, with an orchestrator, Backboard sync and a sessions MCP.
//!
//! Subcommands of the same binary:
//! - `moe mcp`: the sessions MCP server agents get (forwards to the running app).
//! - `moe acp claude|codex`: Moe's own ACP adapters for those CLIs.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod accounts;
mod app;
mod assets;
mod board_view;
mod limits;
mod mention;
mod moe_cards;
mod notify;
mod orchestra;
mod panels;
mod platform;
mod tiles;
mod toast;
mod tray;
mod checkpoint;
mod checks;
mod search;
mod session;
mod slash;
mod suggest;
mod settings;
mod settings_permissions;
mod settings_rules;
mod settings_window;
mod spinner;
mod store;
mod theme;
mod view;

use std::borrow::Cow;

use color_eyre::eyre::{Result, WrapErr as _, eyre};
use gpui::{App, AppContext as _, Bounds, KeyBinding, Menu, MenuItem, OsAction, WindowBackgroundAppearance, WindowBounds, WindowOptions, px, size};
use gpui_component::{Root, TitleBar, input};
use moe_i18n::I18n;
use tracing_subscriber::prelude::*;

use app::{OpenSettings, RestartMoe, Hide, HideOthers, ShowAll, Quit, NewSession, OpenFolder, AttachImage, Stop, CopyLast, GoBack, GoForward, OpenBoard, ToggleSidebar, ToggleInspector, ShowChanges, ShowTerminal, ShowBrowser, ShowSide, FocusComposer, ToggleLang, Minimize, Zoom, OpenLogs, OpenPluginsDir, Moe, ClearSelection, AskPick, AskUp, AskDown, AskEnter, AskSubmit};

fn init_tracing(to_stderr: bool) {
    let filter = tracing_subscriber::EnvFilter::try_from_env("MOE_LOG").unwrap_or_else(|_| "info,gpui=warn,gpui_component=warn".into());
    let dir = moe_db::logs_dir();
    let file = std::fs::create_dir_all(&dir).and_then(|()| std::fs::OpenOptions::new().create(true).append(true).open(dir.join("moe.log"))).ok();
    let reg = tracing_subscriber::registry().with(filter).with(tracing_error::ErrorLayer::default());
    let file_layer = file.map(|f| tracing_subscriber::fmt::layer().with_ansi(false).with_writer(std::sync::Mutex::new(f)));
    // Subcommands own stdout (JSON-RPC), so they log to the file and stderr only.
    let stderr_layer = to_stderr.then(|| tracing_subscriber::fmt::layer().with_writer(std::io::stderr));
    reg.with(file_layer).with(stderr_layer).init();
}

pub fn menus(i: &I18n) -> Vec<Menu> {
    let m = |name: String, items: Vec<MenuItem>| Menu { name: name.into(), items, disabled: false };
    vec![
        m("Moe".into(), vec![
            MenuItem::action(i.t("m-settings"), OpenSettings),
            MenuItem::action(i.t("m-restart"), RestartMoe),
            MenuItem::separator(),
            MenuItem::action(i.t("m-hide"), Hide),
            MenuItem::action(i.t("m-hide-others"), HideOthers),
            MenuItem::action(i.t("m-show-all"), ShowAll),
            MenuItem::separator(),
            MenuItem::action(i.t("m-quit"), Quit),
        ]),
        m(i.t("m-file"), vec![
            MenuItem::action(i.t("m-new"), NewSession),
            MenuItem::action(i.t("m-open-folder"), OpenFolder),
            MenuItem::action(i.t("m-attach"), AttachImage),
            MenuItem::separator(),
            MenuItem::action(i.t("m-stop"), Stop),
        ]),
        m(i.t("m-edit"), vec![
            MenuItem::os_action(i.t("m-undo"), input::Undo, OsAction::Undo),
            MenuItem::os_action(i.t("m-redo"), input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action(i.t("m-cut"), input::Cut, OsAction::Cut),
            MenuItem::os_action(i.t("m-copy"), input::Copy, OsAction::Copy),
            MenuItem::os_action(i.t("m-paste"), input::Paste, OsAction::Paste),
            MenuItem::os_action(i.t("m-select-all"), input::SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action(i.t("m-copy-last"), CopyLast),
        ]),
        m(i.t("m-go"), vec![
            MenuItem::action(i.t("m-back"), GoBack),
            MenuItem::action(i.t("m-forward"), GoForward),
            MenuItem::separator(),
            MenuItem::action(i.t("m-board"), OpenBoard),
            MenuItem::action(i.t("m-new"), NewSession),
        ]),
        m(i.t("m-view"), vec![
            MenuItem::action(i.t("sidebar"), ToggleSidebar),
            MenuItem::action(i.t("overview"), ToggleInspector),
            MenuItem::action(i.t("changes"), ShowChanges),
            MenuItem::action(i.t("panel-terminal"), ShowTerminal),
            MenuItem::action(i.t("panel-browser"), ShowBrowser),
            MenuItem::action(i.t("panel-side"), ShowSide),
            MenuItem::action(i.t("m-focus"), FocusComposer),
            MenuItem::separator(),
            MenuItem::action(i.t("m-lang"), ToggleLang),
        ]),
        m(i.t("m-window"), vec![MenuItem::action(i.t("m-minimize"), Minimize), MenuItem::action(i.t("m-zoom"), Zoom)]),
        m(i.t("m-help"), vec![MenuItem::action(i.t("m-logs"), OpenLogs), MenuItem::action(i.t("m-plugins-dir"), OpenPluginsDir)]),
    ]
}

/// Saves every session: a session is otherwise saved only when a turn ends, so quitting would lose the rest.
pub fn save_sessions(cx: &mut App) {
    if let Some(m) = cx.try_global::<tray::CurrentMoe>().and_then(|g| g.0.upgrade()) {
        m.read(cx).save_all();
    }
}

/// Relaunches Moe (after it rebuilt itself): a detached launcher reopens the app once
/// this process is gone. Agents survive because each runs under its own `moe hold`.
pub fn restart(cx: &mut App) {
    let exe = std::env::current_exe().unwrap_or_default();
    match platform::relaunch(&exe) {
        Ok(()) => {
            save_sessions(cx);
            platform::shutdown_tray();
            cx.quit();
        }
        Err(e) => tracing::error!(error = %e, "restart failed; Moe keeps running"),
    }
}

fn load_fonts(cx: &mut App) {
    // Atkinson Hyperlegible Next (OFL, assets/fonts/AtkinsonHyperlegibleNext-OFL.txt).
    let r = cx.text_system().add_fonts(vec![
        Cow::Borrowed(include_bytes!("../../../assets/fonts/AtkinsonHyperlegibleNext-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../../assets/fonts/AtkinsonHyperlegibleNext-Medium.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../../assets/fonts/AtkinsonHyperlegibleNext-SemiBold.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../../assets/fonts/AtkinsonHyperlegibleNext-Bold.ttf").as_slice()),
    ]);
    if let Err(e) = r {
        tracing::warn!(error = %e, "bundled fonts not loaded; falling back to system font");
    }
}

/// Opens Moe's window, or brings the open one forward (also from the menu bar item).
fn open_main_window(cx: &mut App) {
    if cx.windows().is_empty() {
        let win_size = cx
            .primary_display()
            .map(|d| {
                let avail = d.visible_bounds().size;
                size(
                    px(1280.).min((avail.width - px(40.)).max(px(860.))),
                    px(840.).min((avail.height - px(40.)).max(px(560.))),
                )
            })
            .unwrap_or_else(|| size(px(1280.), px(840.)));
        let bounds = Bounds::centered(None, win_size, cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(860.), px(560.))),
                #[cfg(target_os = "macos")]
                window_background: WindowBackgroundAppearance::Blurred,
                #[cfg(not(target_os = "macos"))]
                window_background: WindowBackgroundAppearance::Opaque,
                // Center traffic lights vertically on the 48pt workspace bar (z(BAR_H) = 40*1.2 = 48pt → center 23.5pt, button_h/2 ≈ 7pt → y = 16.5pt).
                #[cfg(target_os = "macos")]
                titlebar: Some(gpui::TitlebarOptions { title: None, appears_transparent: true, traffic_light_position: Some(gpui::point(px(16.), px(16.5))) }),
                #[cfg(not(target_os = "macos"))]
                titlebar: Some(gpui::TitlebarOptions { title: Some("Moe".into()), appears_transparent: true, traffic_light_position: None }),
                ..TitleBar::window_options()
            },
            |window, cx| {
                theme::apply_theme(Some(window), cx);
                // gpui-component sizes are in rems: scale them with Claude's zoom.
                window.set_rem_size(px(16. * theme::ZOOM));
                let view = cx.new(|cx| Moe::new(window, cx));
                cx.set_global(tray::CurrentMoe(view.downgrade()));
                cx.new(|cx| Root::new(view, window, cx))
            },
        );
        if let Err(e) = opened {
            tracing::error!(error = %e, "could not open the window");
            cx.quit();
        }
    
    }
    cx.activate(true);
}

fn main() -> Result<()> {
    // Opened from the Dock, Moe gets a minimal PATH: every child (git and the gpg it signs with,
    // cargo in gates, agents) needs the user's login-shell one.
    // SAFETY: first thing in main, before any thread exists, so nothing reads the env concurrently.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("PATH", moe_acp::search_path());
    }
    color_eyre::install()?;
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--version" | "-V") => {
            println!("Moe {} ({})", moe_core::version::full(), env!("MOE_GIT"));
            return Ok(());
        }
        Some("mcp") => {
            init_tracing(true);
            return moe_mcp::serve_stdio().wrap_err("sessions MCP failed");
        }
        // Benchmark of agent setups on real tasks (bench/tasks); see crates/moe-bench.
        Some("bench") => {
            init_tracing(false);
            return moe_bench::run(&args[2..]).wrap_err("benchmark failed");
        }
        Some("acp") => {
            init_tracing(true);
            let kind = args.get(2).ok_or_else(|| eyre!("usage: moe acp <claude|codex>"))?;
            return moe_adapters::serve(kind).wrap_err_with(|| format!("{kind} adapter failed"));
        }
        Some("hold") => {
            init_tracing(true);
            return moe_acp::hold::run_cli(&args[2..]).wrap_err("agent holder failed");
        }
        Some(other) if !other.starts_with('-') => return Err(eyre!("unknown subcommand {other} (expected mcp, acp or hold)")),
        _ => {}
    }
    init_tracing(true);
    // A panic in the UI (or across a native callback) must leave a trace in moe.log.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(panic = %info, backtrace = %std::backtrace::Backtrace::force_capture(), "panic");
        previous(info);
    }));
    tracing::info!(version = moe_core::version::full(), commit = env!("MOE_GIT"), "moe starting");

    gpui_platform::application().with_assets(assets::Assets).run(|cx: &mut App| {
        gpui_component::init(cx);
        cx.set_app_identity("br.com.zesmoi.moe", "Moe");
        load_fonts(cx);
        #[cfg(target_os = "macos")]
        cx.bind_keys([
            KeyBinding::new("cmd-n", NewSession, None),
            KeyBinding::new("cmd-.", Stop, None),
            KeyBinding::new("escape", Stop, Some("Composer > Input")),
            KeyBinding::new("escape", ClearSelection, Some("Moe && !Input")),
            KeyBinding::new("ctrl-cmd-s", ToggleSidebar, None),
            KeyBinding::new("shift-cmd-l", ToggleLang, None),
            KeyBinding::new("cmd-o", OpenFolder, None),
            KeyBinding::new("shift-cmd-a", AttachImage, None),
            KeyBinding::new("shift-cmd-c", CopyLast, None),
            KeyBinding::new("cmd-l", FocusComposer, None),
            KeyBinding::new("cmd-f", app::FindInChat, None),
            KeyBinding::new("cmd-g", app::FindNext, None),
            KeyBinding::new("shift-cmd-g", app::FindPrev, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("alt-cmd-i", ToggleInspector, None),
            KeyBinding::new("cmd-[", GoBack, None),
            KeyBinding::new("cmd-b", OpenBoard, None),
            KeyBinding::new("cmd-j", ShowTerminal, None),
            KeyBinding::new("shift-cmd-b", ShowBrowser, None),
            KeyBinding::new("cmd-;", ShowSide, None),
            KeyBinding::new("shift-cmd-d", ShowChanges, None),
            KeyBinding::new("cmd-m", Minimize, None),
            KeyBinding::new("cmd-]", GoForward, None),
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
        ]);
        #[cfg(not(target_os = "macos"))]
        cx.bind_keys([
            KeyBinding::new("ctrl-n", NewSession, None),
            KeyBinding::new("ctrl-.", Stop, None),
            KeyBinding::new("escape", Stop, Some("Composer > Input")),
            KeyBinding::new("escape", ClearSelection, Some("Moe && !Input")),
            KeyBinding::new("ctrl-alt-s", ToggleSidebar, None),
            KeyBinding::new("ctrl-shift-l", ToggleLang, None),
            KeyBinding::new("ctrl-o", OpenFolder, None),
            KeyBinding::new("ctrl-shift-a", AttachImage, None),
            KeyBinding::new("ctrl-shift-c", CopyLast, None),
            KeyBinding::new("ctrl-l", FocusComposer, None),
            KeyBinding::new("ctrl-,", OpenSettings, None),
            KeyBinding::new("ctrl-alt-i", ToggleInspector, None),
            KeyBinding::new("ctrl-[", GoBack, None),
            KeyBinding::new("ctrl-b", OpenBoard, None),
            KeyBinding::new("ctrl-j", ShowTerminal, None),
            KeyBinding::new("ctrl-shift-b", ShowBrowser, None),
            KeyBinding::new("ctrl-;", ShowSide, None),
            KeyBinding::new("ctrl-shift-d", ShowChanges, None),
            KeyBinding::new("ctrl-m", Minimize, None),
            KeyBinding::new("ctrl-]", GoForward, None),
            KeyBinding::new("ctrl-q", Quit, None),
        ]);
        // The question card's keys, as in Claude Desktop; never while typing in its "Other" field.
        let ask = Some("AskCard && !Input");
        cx.bind_keys(["1", "2", "3", "4", "5", "6", "7", "8", "9"].into_iter().enumerate().map(|(n, k)| KeyBinding::new(k, AskPick(n), ask)));
        #[cfg(target_os = "macos")]
        cx.bind_keys([KeyBinding::new("up", AskUp, ask), KeyBinding::new("down", AskDown, ask), KeyBinding::new("enter", AskEnter, ask), KeyBinding::new("cmd-enter", AskSubmit, ask)]);
        #[cfg(not(target_os = "macos"))]
        cx.bind_keys([KeyBinding::new("up", AskUp, ask), KeyBinding::new("down", AskDown, ask), KeyBinding::new("enter", AskEnter, ask), KeyBinding::new("ctrl-enter", AskSubmit, ask)]);
        let lang = settings::Settings::load().lang.as_deref().and_then(moe_i18n::Lang::from_code).unwrap_or_else(moe_i18n::Lang::detect);
        cx.set_menus(menus(&I18n::new(lang)));
        cx.on_action(|_: &Quit, cx| {
            save_sessions(cx);
            platform::shutdown_tray();
            cx.quit();
        });
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
        cx.on_action(|_: &RestartMoe, cx| restart(cx));
        cx.on_action(|_: &OpenLogs, _| {
            let logs = moe_db::logs_dir().join("moe.log");
            let _ = platform::open_path(logs.as_os_str());
        });
        cx.on_action(|_: &OpenPluginsDir, _| {
            let dir = moe_plugins::plugins_dir();
            let _ = std::fs::create_dir_all(&dir);
            let _ = platform::open_path(dir.as_os_str());
        });

        open_main_window(cx);
        tray::install(cx);
        notify::install(cx);
    });
    Ok(())
}

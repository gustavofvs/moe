//! Moe’s workspace palette and shared scale for native controls.

use gpui::{App, BoxShadow, Hsla, Window, point, px, rgb};
use gpui_component::{ActiveTheme, Theme};

/// Workspace zoom, shared by the chat, sidebar, and native panels.
pub const ZOOM: f32 = 1.2;

/// Scales workspace spacing and type consistently.
pub fn z(v: f32) -> gpui::Pixels {
    gpui::px(v * ZOOM)
}

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// `chrome` is the surface shared by the sidebar, title bar, and panel headers.
#[derive(Clone, Copy)]
pub struct Pal {
    pub chrome: Hsla,
    pub content: Hsla,
    pub card: Hsla,
    pub hover: Hsla,
    pub fill: Hsla,
    pub sel: Hsla,
    pub border: Hsla,
    pub line: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub subtle: Hsla,
    pub acc: Hsla,
    pub red: Hsla,
    pub amber: Hsla,
    pub green: Hsla,
    pub code_bg: Hsla,
    pub shadow: Hsla,
    pub dark: bool,
}

impl Pal {
    pub fn new(dark: bool) -> Self {
        let (chrome, content, card, text, muted, subtle, acc, ink) = if dark {
            (0x292522, 0x1C1A18, 0x26221F, 0xF4ECE3, 0xCABEB3, 0xA89A8E, 0xE2A486, 0xF2D9C3)
        } else {
            (0xEEE7DD, 0xFBF8F2, 0xFFFCF6, 0x30251E, 0x5F5147, 0x77645A, 0x9C4C34, 0x432A1A)
        };
        let ink = c(ink);
        let acc = c(acc);
        Pal {
            chrome: c(chrome),
            content: c(content),
            card: c(card),
            hover: ink.opacity(0.06),
            fill: ink.opacity(0.08),
            sel: acc.opacity(if dark { 0.15 } else { 0.12 }),
            border: ink.opacity(0.15),
            line: ink.opacity(0.10),
            text: c(text),
            muted: c(muted),
            subtle: c(subtle),
            acc,
            red: c(if dark { 0xF08C83 } else { 0x9F3933 }),
            amber: c(if dark { 0xE9B261 } else { 0x895B18 }),
            green: c(if dark { 0x93BD8D } else { 0x3D704A }),
            code_bg: ink.opacity(0.07),
            shadow: c(0x1E120A).opacity(if dark { 0.28 } else { 0.08 }),
            dark,
        }
    }

    pub fn of(cx: &App) -> Self {
        Self::new(cx.theme().mode.is_dark())
    }

    /// Tint over the native macOS material; other platforms keep their solid chrome.
    pub fn rail(self) -> Hsla {
        #[cfg(target_os = "macos")]
        { self.chrome.opacity(if self.dark { 0.94 } else { 0.96 }) }
        #[cfg(not(target_os = "macos"))]
        { self.chrome }
    }

    pub fn card_shadow(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow { color: self.shadow, offset: point(px(0.), px(3.)), blur_radius: px(12.), spread_radius: px(0.), inset: false },
        ]
    }
}

/// Follows the macOS appearance; Atkinson Hyperlegible Next for text, the best installed mono for code.
pub fn apply_theme(window: Option<&mut Window>, cx: &mut App) {
    Theme::sync_system_appearance(window, cx);
    let p = Pal::of(cx);
    let fonts = cx.text_system().all_font_names();
    let mono = ["Atkinson Hyperlegible Mono", "JetBrains Mono", "SF Mono", "Menlo"].into_iter().find(|m| fonts.iter().any(|f| f == m));
    tracing::debug!(?mono, dark = p.dark, "theme applied");
    Theme::update(cx, |t| {
        t.font_family = "Atkinson Hyperlegible Next".into();
        if let Some(m) = mono {
            t.mono_font_family = m.into();
        }
        t.font_size = z(14.);
        t.radius = z(8.);
        t.radius_lg = z(14.);
        // Code blocks follow light/dark (syntect highlighting).
        t.highlight_theme = if p.dark { gpui_component::highlighter::HighlightTheme::default_dark() } else { gpui_component::highlighter::HighlightTheme::default_light() };
        let button_ink = c(if p.dark { 0x2A1B14 } else { 0xFFF9F2 });
        let k = &mut t.colors;
        #[cfg(target_os = "macos")]
        { k.background = gpui::transparent_black(); }
        #[cfg(not(target_os = "macos"))]
        { k.background = p.content; }
        k.foreground = p.text;
        k.border = p.border;
        k.input = p.border;
        k.muted = p.hover;
        k.muted_foreground = p.muted;
        k.secondary = p.card;
        k.secondary_hover = p.hover;
        k.secondary_foreground = p.text;
        k.accent = p.fill;
        k.accent_foreground = p.text;
        k.primary = p.acc;
        k.primary_hover = p.acc.opacity(0.88);
        k.primary_foreground = button_ink;
        k.button_primary = p.acc;
        k.button_primary_hover = p.acc.opacity(0.88);
        k.button_primary_active = p.acc.opacity(0.78);
        k.button_primary_foreground = button_ink;
        k.title_bar = p.chrome;
        k.title_bar_border = p.line;
        k.popover = p.card;
        k.popover_foreground = p.text;
        k.success = p.green;
        k.danger = p.red;
        k.warning = p.amber;
        k.info = p.acc;
        k.list_hover = p.hover;
        k.selection = p.acc.opacity(0.30);
        k.ring = p.acc;
        k.sidebar = p.rail();
        k.sidebar_foreground = p.text;
        k.sidebar_border = p.line;
        k.sidebar_accent = p.sel;
        k.sidebar_accent_foreground = p.text;
        k.sidebar_primary = p.acc;
        k.sidebar_primary_foreground = button_ink;
    });
}

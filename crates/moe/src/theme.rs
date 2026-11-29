//! Claude Desktop's palette (cds tokens, from its CSS: gray-0 #fff, gray-20 #f9f9f9,
//! border #00000014, text #000000e6 / #000000bf / #0009) mapped onto gpui-component.
//! `ZOOM` reproduces the 1.2× zoom the user runs Claude at, so CSS pixel values from
//! the reverse-engineering notes can be used as-is through `z()`.

use gpui::{App, BoxShadow, Hsla, Window, point, px, rgb};
use gpui_component::{ActiveTheme, Theme};

/// Claude's page zoom on this machine (Electron zoom 1.2: 288 px sidebar → 345.6 pt).
pub const ZOOM: f32 = 1.2;

/// A CSS pixel value from Claude's stylesheet, at Claude's zoom.
pub fn z(v: f32) -> gpui::Pixels {
    gpui::px(v * ZOOM)
}

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// `chrome` is translucent so the window blur shows through the sidebar and title bar.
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
        // Dark: surface-1 #191919, surface-2 #1f1f1f, popover #303030, text #ffffffed / #ffffff91.
        if dark {
            let acc = c(0x4A9DF8);
            Pal {
                chrome: c(0x1F1F1F), content: c(0x191919), card: c(0x202020), hover: c(0xFFFFFF).opacity(0.05),
                fill: c(0xFFFFFF).opacity(0.07), sel: c(0xFFFFFF).opacity(0.12), border: c(0xFFFFFF).opacity(0.10), line: c(0xFFFFFF).opacity(0.08),
                text: c(0xFFFFFF).opacity(0.93), muted: c(0xFFFFFF).opacity(0.57), subtle: c(0xFFFFFF).opacity(0.40), acc, red: c(0xFA8080), amber: c(0xF2A600),
                green: c(0x72D071), code_bg: c(0xFFFFFF).opacity(0.05), shadow: c(0x000000).opacity(0.35), dark,
            }
        } else {
            // Light: surface-1 #fff (content), sidebar #f9f9f9, alpha-1 5%, alpha-2 10%.
            let acc = c(0x257DE0);
            Pal {
                chrome: c(0xF9F9F9), content: c(0xFFFFFF), card: c(0xFFFFFF), hover: c(0x0B0B0B).opacity(0.05),
                fill: c(0x0B0B0B).opacity(0.05), sel: c(0x0B0B0B).opacity(0.10), border: c(0x000000).opacity(0.08), line: c(0x000000).opacity(0.08),
                text: c(0x000000).opacity(0.90), muted: c(0x000000).opacity(0.75), subtle: c(0x000000).opacity(0.60), acc, red: c(0xA42528), amber: c(0xE49C06),
                green: c(0x10A122), code_bg: c(0x0B0B0B).opacity(0.05), shadow: c(0x000000).opacity(0.035), dark,
            }
        }
    }

    pub fn of(cx: &App) -> Self {
        Self::new(cx.theme().mode.is_dark())
    }

    pub fn card_shadow(&self) -> Vec<BoxShadow> {
        vec![
            // Claude's composer: 0 4px 20px rgba(0,0,0,.035).
            BoxShadow { color: self.shadow, offset: point(px(0.), px(4.)), blur_radius: px(20.), spread_radius: px(0.), inset: false },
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
        // Claude body .9375rem at its zoom.
        t.font_size = z(15.);
        t.radius = z(8.);
        t.radius_lg = z(14.);
        // Code blocks follow light/dark (syntect highlighting).
        t.highlight_theme = if p.dark { gpui_component::highlighter::HighlightTheme::default_dark() } else { gpui_component::highlighter::HighlightTheme::default_light() };
        let k = &mut t.colors;
        k.background = gpui::transparent_black();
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
        k.primary_foreground = c(0xFFFFFF);
        k.button_primary = p.acc;
        k.button_primary_hover = p.acc.opacity(0.88);
        k.button_primary_active = p.acc.opacity(0.78);
        k.button_primary_foreground = c(0xFFFFFF);
        k.title_bar = gpui::transparent_black();
        k.title_bar_border = gpui::transparent_black();
        k.popover = p.card;
        k.popover_foreground = p.text;
        k.success = p.green;
        k.danger = p.red;
        k.warning = p.amber;
        k.info = p.acc;
        k.list_hover = p.hover;
        k.selection = p.acc.opacity(0.30);
        k.ring = p.acc;
    });
}

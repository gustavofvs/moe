//! Embedded browser: a wry `WebView` (`WKWebView` on macOS) added as a child view of the host window.
//! No GPUI here; the caller hands over a `raw_window_handle` window handle.

use std::sync::{Arc, Mutex};

use raw_window_handle::HasWindowHandle;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{WebView, WebViewBuilder};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("webview: {0}")]
    Wry(#[from] wry::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Logical points. Origin is the TOP-LEFT of the window content area, y grows downward
/// (the GPUI convention). wry flips to `AppKit`'s bottom-left space itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl From<Rect> for wry::Rect {
    fn from(r: Rect) -> Self {
        wry::Rect {
            position: LogicalPosition::new(r.x, r.y).into(),
            size: LogicalSize::new(r.w, r.h).into(),
        }
    }
}

pub struct Web {
    view: WebView,
    url: Arc<Mutex<Option<String>>>,
}

impl Web {
    /// Must be called on the main thread (`WKWebView` requirement).
    pub fn new(parent: &impl HasWindowHandle, bounds: Rect, url: &str) -> Result<Web> {
        let current = Arc::new(Mutex::new(None));
        let seen = current.clone();
        let url = normalize_url(url);
        tracing::debug!(%url, "opening embedded browser");
        let view = WebViewBuilder::new()
            .with_bounds(bounds.into())
            .with_url(&url)
            .with_on_page_load_handler(move |_, u| {
                if let Ok(mut g) = seen.lock() {
                    *g = Some(u);
                }
            })
            .build_as_child(parent)?;
        Ok(Web { view, url: current })
    }

    pub fn set_bounds(&self, bounds: Rect) {
        if let Err(e) = self.view.set_bounds(bounds.into()) {
            tracing::warn!(error = %e, "set_bounds failed");
        }
    }

    pub fn load(&self, url: &str) {
        let url = normalize_url(url);
        if let Err(e) = self.view.load_url(&url) {
            tracing::warn!(error = %e, %url, "load failed");
        }
    }

    pub fn back(&self) {
        self.script("history.back()");
    }

    pub fn forward(&self) {
        self.script("history.forward()");
    }

    pub fn reload(&self) {
        self.script("location.reload()");
    }

    pub fn set_visible(&self, on: bool) {
        if let Err(e) = self.view.set_visible(on) {
            tracing::warn!(error = %e, "set_visible failed");
        }
    }

    pub fn url(&self) -> Option<String> {
        self.url.lock().ok()?.clone()
    }

    fn script(&self, js: &str) {
        if let Err(e) = self.view.evaluate_script(js) {
            tracing::warn!(error = %e, js, "script failed");
        }
    }
}

/// Always returns an http(s) URL: keeps an existing http/https scheme, otherwise prefixes
/// `http://` for local hosts (localhost, loopback/IP, *.local) and `https://` for the rest.
pub fn normalize_url(input: &str) -> String {
    let s = input.trim();
    let lower = s.to_ascii_lowercase();
    // Non-network schemes stay as they are ("https://about:blank" is not a URL and makes
    // WKWebView's loader panic).
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("about:") || lower.starts_with("file:") || lower.starts_with("data:") {
        return s.to_string();
    }
    if s.is_empty() {
        return "about:blank".into();
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let name = if host.starts_with('[') {
        host
    } else {
        host.split(':').next().unwrap_or("")
    };
    let local = name == "localhost"
        || name.ends_with(".localhost")
        || name.ends_with(".local")
        || name.starts_with('[')
        || (!name.is_empty() && name.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())));
    format!("{}://{s}", if local { "http" } else { "https" })
}

#[cfg(test)]
mod tests {
    use super::normalize_url as n;

    #[test]
    fn normalizes() {
        assert_eq!(n("localhost:3000"), "http://localhost:3000");
        assert_eq!(n(" localhost:3000/a?b=1 "), "http://localhost:3000/a?b=1");
        assert_eq!(n("127.0.0.1:8080"), "http://127.0.0.1:8080");
        assert_eq!(n("[::1]:5173"), "http://[::1]:5173");
        assert_eq!(n("app.local"), "http://app.local");
        assert_eq!(n("example.com"), "https://example.com");
        assert_eq!(n("example.com:8443/x"), "https://example.com:8443/x");
        assert_eq!(n("http://example.com"), "http://example.com");
        assert_eq!(n("HTTPS://Example.com"), "HTTPS://Example.com");
        assert_eq!(n("about:blank"), "about:blank");
        assert_eq!(n(""), "about:blank");
        assert_eq!(n("file:///tmp/a.html"), "file:///tmp/a.html");
    }
}

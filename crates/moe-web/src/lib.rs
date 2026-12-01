//! Embedded browser: a wry `WebView` (`WKWebView` on macOS) added as a child view of the host window.
//! No GPUI here; the caller hands over a `raw_window_handle` window handle.

use std::sync::{Arc, Mutex};

use raw_window_handle::HasWindowHandle;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{WebView, WebViewBuilder};

pub const ERR_PREFIX: &str = "moe-err:v1\x1e";
const MAX_ERRORS: usize = 20;

/// Console, runtime, or HTTP error captured from the live embedded browser preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserError {
    pub kind: String,
    pub message: String,
    pub source: Option<String>,
    pub url: String,
    pub status: Option<u16>,
}

impl BrowserError {
    /// Formats the captured error concisely so an agent can diagnose and fix it immediately.
    pub fn format_for_composer(&self) -> String {
        let mut head = format!("[Browser {}]", self.kind);
        if let Some(st) = self.status {
            head.push_str(&format!(" HTTP {st}"));
        }
        if !self.url.is_empty() {
            head.push_str(&format!(" ({})", self.url));
        }
        let mut out = format!("{head}\n{}", self.message);
        if let Some(src) = &self.source
            && !src.is_empty()
        {
            out.push_str(&format!("\nSource: {src}"));
        }
        out
    }
}

/// Parses an IPC payload emitted by the injected console/network error interceptor.
pub fn parse_ipc_error(body: &str) -> Option<BrowserError> {
    let rest = body.strip_prefix(ERR_PREFIX)?;
    let mut parts = rest.splitn(5, '\x1e');
    let kind = parts.next()?.trim().to_string();
    let status = parts.next()?.trim().parse::<u16>().ok();
    let source_raw = parts.next()?.trim();
    let source = (!source_raw.is_empty()).then(|| source_raw.to_string());
    let url = parts.next()?.trim().to_string();
    let message = parts.next()?.trim().to_string();
    if kind.is_empty() || message.is_empty() {
        return None;
    }
    Some(BrowserError { kind, message, source, url, status })
}

fn escape_js_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out.push('\'');
    out
}

const INIT_SCRIPT: &str = r"(function(){
if(window.__moeInit)return;window.__moeInit=true;
window.__moeCaptureErrors=true;
function clean(s,max){s=String(s==null?'':s).replace(/[\x1e\r\n]+/g,' ').trim();return s.length>max?s.slice(0,max-1)+'…':s;}
function sendErr(kind,status,source,message){
  try{
    if(window.__moeCaptureErrors===false)return;
    var msg=clean(message,600);if(!msg)return;
    var payload='moe-err:v1\x1e'+clean(kind,24)+'\x1e'+(status||'')+'\x1e'+clean(source||'',180)+'\x1e'+clean(location.href||'',220)+'\x1e'+msg;
    if(window.ipc&&window.ipc.postMessage)window.ipc.postMessage(payload);
  }catch(_){}
}
var origErr=console.error;
console.error=function(){
  try{
    var msg=Array.prototype.slice.call(arguments).map(function(a){
      if(a&&a.stack)return a.stack;
      if(typeof a==='object'){try{return JSON.stringify(a);}catch(_){}}
      return String(a);
    }).join(' ');
    sendErr('console.error','', '', msg);
  }catch(_){}
  if(origErr)return origErr.apply(console,arguments);
};
window.addEventListener('error',function(e){
  var src=e.filename?(e.filename+(e.lineno?':'+e.lineno:'')):'';
  var msg=(e.error&&e.error.stack)||e.message||'Uncaught error';
  sendErr('exception','',src,msg);
},true);
window.addEventListener('unhandledrejection',function(e){
  var r=e.reason;
  var msg=(r&&r.stack)||String(r||'Unhandled promise rejection');
  sendErr('unhandledrejection','','',msg);
});
if(typeof window.fetch==='function'){
  var origFetch=window.fetch;
  window.fetch=function(){
    var args=arguments;
    var reqUrl='';
    try{reqUrl=typeof args[0]==='string'?args[0]:(args[0]&&args[0].url)||'';}catch(_){}
    return origFetch.apply(this,args).then(function(res){
      if(res&&res.status>=400){sendErr('fetch',res.status,reqUrl,'HTTP '+res.status+' '+res.statusText);}
      return res;
    },function(err){
      sendErr('fetch','',reqUrl,(err&&err.message)||String(err||'Network error'));
      throw err;
    });
  };
}
window.__moeGhost={
  set:function(url,opacity,split){
    var el=document.getElementById('__moe-ghost-overlay');
    if(!el){
      el=document.createElement('img');
      el.id='__moe-ghost-overlay';
      el.style.cssText='position:fixed;inset:0;width:100vw;height:100vh;object-fit:contain;object-position:top center;pointer-events:none;z-index:2147483647;margin:0;padding:0;border:none;';
      (document.body||document.documentElement).appendChild(el);
    }
    el.src=url;
    el.style.opacity=String(opacity);
    var right=Math.max(0,Math.min(100,100-Number(split||100)));
    el.style.clipPath='inset(0 '+right+'% 0 0)';
    el.style.display='block';
  },
  clear:function(){
    var el=document.getElementById('__moe-ghost-overlay');
    if(el&&el.parentNode)el.parentNode.removeChild(el);
  }
};
})();";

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
    errors: Arc<Mutex<Vec<BrowserError>>>,
}

impl Web {
    /// Must be called on the main thread (`WKWebView` requirement).
    pub fn new(parent: &impl HasWindowHandle, bounds: Rect, url: &str) -> Result<Web> {
        let current = Arc::new(Mutex::new(None));
        let seen = current.clone();
        let errors = Arc::new(Mutex::new(Vec::<BrowserError>::new()));
        let err_tx = errors.clone();
        let url = normalize_url(url);
        tracing::debug!(%url, "opening embedded browser");
        let view = WebViewBuilder::new()
            .with_bounds(bounds.into())
            .with_url(&url)
            .with_initialization_script(INIT_SCRIPT)
            .with_on_page_load_handler(move |_, u| {
                if let Ok(mut g) = seen.lock() {
                    *g = Some(u);
                }
            })
            .with_ipc_handler(move |req| {
                if let Some(err) = parse_ipc_error(req.body())
                    && let Ok(mut g) = err_tx.lock()
                {
                    if !g.iter().any(|e| e.kind == err.kind && e.message == err.message) {
                        if g.len() >= MAX_ERRORS {
                            g.remove(0);
                        }
                        g.push(err);
                    }
                }
            })
            .build_as_child(parent)?;
        Ok(Web { view, url: current, errors })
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

    pub fn set_error_capture(&self, on: bool) {
        self.script(&format!("window.__moeCaptureErrors={on};"));
    }

    pub fn take_errors(&self) -> Vec<BrowserError> {
        self.errors.lock().map_or_else(|_| vec![], |mut g| std::mem::take(&mut *g))
    }

    pub fn set_ghost_overlay(&self, data_url: &str, opacity: f32, split_pct: f32) {
        let op = opacity.clamp(0.05, 1.0);
        let sp = split_pct.clamp(5.0, 100.0);
        let url_js = escape_js_str(data_url);
        self.script(&format!(
            "if(window.__moeGhost)window.__moeGhost.set({url_js},{op:.2},{sp:.1});"
        ));
    }

    pub fn clear_ghost_overlay(&self) {
        self.script("if(window.__moeGhost)window.__moeGhost.clear();");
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

    #[test]
    fn parses_ipc_errors_and_formats_for_composer() {
        assert_eq!(super::parse_ipc_error("unrelated"), None);
        assert_eq!(super::parse_ipc_error("moe-err:v1\x1e\x1e\x1e\x1e\x1e"), None);

        let payload = "moe-err:v1\x1efetch\x1e500\x1e/api/orders\x1ehttp://localhost:3000/cart\x1eHTTP 500 Internal Server Error";
        let err = super::parse_ipc_error(payload).expect("valid error payload");
        assert_eq!(err.kind, "fetch");
        assert_eq!(err.status, Some(500));
        assert_eq!(err.source.as_deref(), Some("/api/orders"));
        assert_eq!(err.url, "http://localhost:3000/cart");
        let txt = err.format_for_composer();
        assert!(txt.contains("[Browser fetch] HTTP 500 (http://localhost:3000/cart)"), "{txt}");
        assert!(txt.contains("Source: /api/orders"), "{txt}");

        assert_eq!(super::escape_js_str("a'b\\c\nd"), "'a\\'b\\\\c\\nd'");
    }
}

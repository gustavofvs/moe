//! Embedded browser: a wry `WebView` (`WKWebView` on macOS) added as a child view of the host window.
//! No GPUI here; the caller hands over a `raw_window_handle` window handle.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use raw_window_handle::HasWindowHandle;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{WebView, WebViewBuilder};

pub const PICK_PREFIX: &str = "moe-pick:v1\x1e";
pub const PICK_CANCEL: &str = "moe-pick:cancel";

/// Metadata of a DOM element clicked in the embedded browser while Pick Element mode is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedElement {
    pub selector: String,
    pub tag: String,
    pub text: String,
    pub html: String,
}

impl PickedElement {
    /// Formats the picked element as a concise composer context snippet.
    pub fn format_for_composer(&self) -> String {
        let mut out = format!("[Selected Element: `<{}>` (`{}`)]", self.tag, self.selector);
        if !self.text.is_empty() {
            out.push_str(&format!("\nText: {}", self.text));
        }
        if !self.html.is_empty() {
            out.push_str(&format!("\n```html\n{}\n```", self.html));
        }
        out
    }
}

/// Parses an IPC payload emitted by the injected Pick Element overlay.
pub fn parse_picked_payload(body: &str) -> Option<PickedElement> {
    let rest = body.strip_prefix(PICK_PREFIX)?;
    let mut parts = rest.splitn(4, '\x1e');
    let selector = parts.next()?.trim().to_string();
    let tag = parts.next()?.trim().to_string();
    let text = parts.next()?.trim().to_string();
    let html = parts.next()?.trim().to_string();
    if selector.is_empty() && tag.is_empty() {
        return None;
    }
    Some(PickedElement { selector, tag, text, html })
}

const PICK_START_JS: &str = r"(function(){
if(window.__moePickStop){window.__moePickStop();}
var box=document.createElement('div');
box.setAttribute('data-moe-pick','1');
box.style.cssText='position:fixed;pointer-events:none;z-index:2147483647;border:2px solid #2563eb;background:rgba(37,99,235,0.12);border-radius:3px;display:none;box-sizing:border-box;';
var tip=document.createElement('div');
tip.setAttribute('data-moe-pick','1');
tip.style.cssText='position:fixed;pointer-events:none;z-index:2147483647;background:#111827;color:#f9fafb;font:11px/1.35 ui-monospace,monospace;padding:2px 6px;border-radius:3px;display:none;max-width:340px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;';
(document.body||document.documentElement).appendChild(box);
(document.body||document.documentElement).appendChild(tip);
var cssEsc=(typeof CSS!=='undefined'&&CSS.escape)?CSS.escape:function(s){return String(s).replace(/([^a-zA-Z0-9_-])/g,'\\$1');};
function clean(s,max){s=String(s||'').replace(/[\x1e\r\n]+/g,' ').trim();return s.length>max?s.slice(0,max-1)+'…':s;}
function selOf(el){
  if(!el||el.nodeType!==1)return '';
  if(el.id)return '#'+cssEsc(el.id);
  var parts=[],cur=el;
  while(cur&&cur.nodeType===1&&parts.length<4){
    var tag=cur.tagName.toLowerCase();
    if(cur.id){parts.unshift('#'+cssEsc(cur.id));break;}
    var seg=tag;
    var cls=typeof cur.className==='string'?cur.className.trim().split(/\s+/).filter(Boolean).slice(0,2):[];
    if(cls.length){seg+='.'+cls.map(cssEsc).join('.');}
    var p=cur.parentElement;
    if(p){
      var same=0,idx=0;
      for(var i=0;i<p.children.length;i++){
        if(p.children[i].tagName===cur.tagName){same++;if(p.children[i]===cur)idx=same;}
      }
      if(same>1&&idx>0)seg+=':nth-of-type('+idx+')';
    }
    parts.unshift(seg);
    if(tag==='body'||tag==='html')break;
    cur=p;
  }
  return parts.join(' > ');
}
function stop(){
  document.removeEventListener('mousemove',onMove,true);
  document.removeEventListener('click',onClick,true);
  document.removeEventListener('keydown',onKey,true);
  if(box.parentNode)box.parentNode.removeChild(box);
  if(tip.parentNode)tip.parentNode.removeChild(tip);
  window.__moePickStop=null;
}
function onMove(e){
  var el=e.target;
  if(!el||el.nodeType!==1||(el.getAttribute&&el.getAttribute('data-moe-pick')))return;
  var r=el.getBoundingClientRect();
  box.style.display='block';
  box.style.left=r.left+'px';box.style.top=r.top+'px';box.style.width=r.width+'px';box.style.height=r.height+'px';
  tip.style.display='block';
  tip.textContent=selOf(el)||el.tagName.toLowerCase();
  tip.style.left=Math.max(4,Math.min(window.innerWidth-220,r.left))+'px';
  tip.style.top=(r.top>24?r.top-22:r.bottom+4)+'px';
}
function onClick(e){
  var el=e.target;
  if(!el||el.nodeType!==1)return;
  e.preventDefault();e.stopPropagation();if(e.stopImmediatePropagation)e.stopImmediatePropagation();
  var payload='moe-pick:v1\x1e'+clean(selOf(el),200)+'\x1e'+clean(el.tagName.toLowerCase(),32)+'\x1e'+clean(el.innerText||el.textContent||'',240)+'\x1e'+clean(el.outerHTML||'',600);
  stop();
  if(window.ipc&&window.ipc.postMessage)window.ipc.postMessage(payload);
}
function onKey(e){
  if(e.key==='Escape'){
    e.preventDefault();e.stopPropagation();
    stop();
    if(window.ipc&&window.ipc.postMessage)window.ipc.postMessage('moe-pick:cancel');
  }
}
window.__moePickStop=stop;
document.addEventListener('mousemove',onMove,true);
document.addEventListener('click',onClick,true);
document.addEventListener('keydown',onKey,true);
})();";

const PICK_STOP_JS: &str = "if(window.__moePickStop){window.__moePickStop();}";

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
    picked: Arc<Mutex<Vec<PickedElement>>>,
    pick_cancelled: Arc<AtomicBool>,
}

impl Web {
    /// Must be called on the main thread (`WKWebView` requirement).
    pub fn new(parent: &impl HasWindowHandle, bounds: Rect, url: &str) -> Result<Web> {
        let current = Arc::new(Mutex::new(None));
        let seen = current.clone();
        let picked = Arc::new(Mutex::new(Vec::new()));
        let picked_tx = picked.clone();
        let pick_cancelled = Arc::new(AtomicBool::new(false));
        let cancel_tx = pick_cancelled.clone();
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
            .with_ipc_handler(move |req| {
                let body = req.body().as_str();
                if body == PICK_CANCEL {
                    cancel_tx.store(true, Ordering::Relaxed);
                } else if let Some(el) = parse_picked_payload(body)
                    && let Ok(mut g) = picked_tx.lock()
                {
                    g.push(el);
                }
            })
            .build_as_child(parent)?;
        Ok(Web { view, url: current, picked, pick_cancelled })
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

    /// Injects the interactive element-picker overlay into the active page.
    pub fn start_pick(&self) {
        self.pick_cancelled.store(false, Ordering::Relaxed);
        self.script(PICK_START_JS);
    }

    /// Removes the element-picker overlay from the active page.
    pub fn stop_pick(&self) {
        self.script(PICK_STOP_JS);
    }

    /// Drains any elements picked via the IPC bridge since the last call.
    pub fn take_picked(&self) -> Vec<PickedElement> {
        self.picked.lock().map_or_else(|_| vec![], |mut g| std::mem::take(&mut *g))
    }

    /// Returns true once if the user cancelled Pick Element mode with `Escape`.
    pub fn take_pick_cancelled(&self) -> bool {
        self.pick_cancelled.swap(false, Ordering::Relaxed)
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
    fn parses_picked_payload_and_formats_for_composer() {
        assert_eq!(super::parse_picked_payload("other"), None);
        assert_eq!(super::parse_picked_payload("moe-pick:v1\x1e \x1e \x1etext\x1ehtml"), None);

        let payload = "moe-pick:v1\x1ebtn.primary\x1ebutton\x1eSave changes\x1e<button class=\"primary\">Save changes</button>";
        let el = super::parse_picked_payload(payload).expect("valid payload");
        assert_eq!(el.selector, "btn.primary");
        assert_eq!(el.tag, "button");
        assert_eq!(el.text, "Save changes");
        let md = el.format_for_composer();
        assert!(md.contains("[Selected Element: `<button>` (`btn.primary`)]"), "{md}");
        assert!(md.contains("Text: Save changes"), "{md}");
        assert!(md.contains("```html\n<button class=\"primary\">Save changes</button>\n```"), "{md}");
    }
}

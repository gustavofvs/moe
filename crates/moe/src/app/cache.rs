use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::Context;
use moe_core::Img;

use crate::orchestra::{base_branch, effective_pick, project_pick, wip_limit};

use super::*;

impl Moe {
    pub fn texture_cached(&self, img: &Img) -> Option<Arc<gpui::Image>> {
        self.textures.get(&(Arc::as_ptr(&img.bytes).cast::<u8>() as usize)).map(|(_, t)| t.clone())
    }

    /// Cached GPU texture source for a chat image.
    pub fn texture(&mut self, img: &Img) -> Arc<gpui::Image> {
        let key = Arc::as_ptr(&img.bytes).cast::<u8>() as usize;
        self.textures
            .entry(key)
            .or_insert_with(|| {
                let fmt = gpui::ImageFormat::from_mime_type(&img.mime).unwrap_or(gpui::ImageFormat::Png);
                (img.bytes.clone(), Arc::new(gpui::Image::from_bytes(fmt, img.bytes.to_vec())))
            })
            .1
            .clone()
    }

    /// Drops the caches of sessions that are gone or were cleared; textures keep only images some session still shows.
    pub fn forget_session_caches(&mut self, ids: &HashSet<u64>) {
        self.segments_cache.retain(|(sid, _), _| !ids.contains(sid));
        self.review_cache.get_mut().retain(|sid, _| !ids.contains(sid));
        let live = self.sessions.iter().flat_map(|s| s.t.items.iter()).flat_map(item_images).map(|i| Arc::as_ptr(&i.bytes).cast::<u8>() as usize).collect();
        evict_dead(&mut self.textures, &live);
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

    /// Refresh elapsed times and expire stale background activity.
    pub(super) fn ensure_ticking(&mut self, cx: &mut Context<Self>) {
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
}

/// Cheap transcript fingerprint: items, diffs and their text size. Tools grow in place, so the length alone isn't enough.
pub type ReviewKey = (usize, usize, usize);

pub fn review_key(t: &moe_core::Transcript) -> ReviewKey {
    let (n, bytes) = t.tools().flat_map(|t| &t.diffs).fold((0, 0), |a, d| (a.0 + 1, a.1 + d.new.len() + d.old.as_ref().map_or(0, String::len)));
    (t.items.len(), n, bytes)
}

/// Per-file (path, added, removed) over every diff of the session, paths relative to `cwd`.
pub fn review_files(t: &moe_core::Transcript, cwd: &std::path::Path) -> Vec<(String, usize, usize)> {
    let prefix = format!("{}/", cwd.display());
    let mut files: Vec<(String, usize, usize)> = vec![];
    for d in t.tools().flat_map(|t| &t.diffs) {
        let (r, a) = d.stats();
        let path = d.path.replace(&prefix, "");
        match files.iter_mut().find(|f| f.0 == path) {
            Some(f) => {
                f.1 += a;
                f.2 += r;
            }
            None => files.push((path, a, r)),
        }
    }
    files
}

/// A project's orchestrator settings (WIP limit, agent/model picks, base branch).
#[derive(Clone, Default)]
pub struct BoardPrefs {
    pub wip_max: i64,
    pub orch_agent: Option<String>,
    pub orch_model: Option<String>,
    pub worker_agent: Option<String>,
    pub worker_model: Option<String>,
    pub base: Option<String>,
}

impl Moe {
    /// Settings live in SQLite, so they're read once per board change (or every 3 s, for the global picks the
    /// settings window sets) instead of on every frame.
    pub fn board_prefs(&self, project: &std::path::Path) -> BoardPrefs {
        if let Some((v, t, p)) = self.board_prefs.borrow().get(project)
            && *v == self.board_version
            && t.elapsed() < Duration::from_secs(3)
        {
            return p.clone();
        }
        // A project that picked its own agent doesn't inherit the global model.
        let model = |agent: &str, model: &str| if project_pick(project, agent).is_some() { project_pick(project, model) } else { effective_pick(project, model) };
        let p = BoardPrefs {
            wip_max: wip_limit(project),
            orch_agent: effective_pick(project, "orch_agent"),
            orch_model: model("orch_agent", "orch_model"),
            worker_agent: effective_pick(project, "worker_agent"),
            worker_model: model("worker_agent", "worker_model"),
            base: base_branch(project),
        };
        self.board_prefs.borrow_mut().insert(project.to_path_buf(), (self.board_version, Instant::now(), p.clone()));
        p
    }

    /// The project's cards from the in-memory cache (refreshed on every card change), in the board's order.
    pub fn project_cards(&self, project: &std::path::Path) -> Vec<moe_db::Card> {
        let key = crate::orchestra::project_key(project);
        let mut v: Vec<_> = self.cards_by_id.values().filter(|c| c.project == key).cloned().collect();
        v.sort_by_key(|c| (std::cmp::Reverse(c.urgent), c.created_at, c.id));
        v
    }

    pub fn review(&self, s: &crate::session::Session) -> std::rc::Rc<Vec<(String, usize, usize)>> {
        let key = review_key(&s.t);
        if let Some((k, f)) = self.review_cache.borrow().get(&s.id)
            && *k == key
        {
            return f.clone();
        }
        let f = std::rc::Rc::new(review_files(&s.t, &s.cwd));
        self.review_cache.borrow_mut().insert(s.id, (key, f.clone()));
        f
    }
}

fn item_images(i: &moe_core::Item) -> Vec<&Img> {
    match i {
        moe_core::Item::User { images, .. } | moe_core::Item::Agent { images, .. } => images.iter().collect(),
        moe_core::Item::Tool(t) => t.images.iter().collect(),
        _ => vec![],
    }
}

/// Keeps only the entries whose image address is in `live`.
fn evict_dead<V>(m: &mut HashMap<usize, (Arc<[u8]>, V)>, live: &HashSet<usize>) {
    m.retain(|k, _| live.contains(k));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eviction_keeps_only_live_images() {
        let (a, b): (Arc<[u8]>, Arc<[u8]>) = (vec![1].into(), vec![2].into());
        let (ka, kb) = (Arc::as_ptr(&a).cast::<u8>() as usize, Arc::as_ptr(&b).cast::<u8>() as usize);
        let mut m = HashMap::from([(ka, (a, ())), (kb, (b, ()))]);
        evict_dead(&mut m, &HashSet::from([kb]));
        assert_eq!(m.keys().copied().collect::<Vec<_>>(), vec![kb]);
    }

    #[test]
    fn review_totals_follow_the_transcript() {
        let mut t = moe_core::Transcript::default();
        assert_eq!(review_files(&t, std::path::Path::new("/w")), vec![]);
        let k0 = review_key(&t);
        t.apply(&serde_json::json!({"sessionId": "s", "update": {"sessionUpdate": "tool_call", "toolCallId": "1", "title": "x", "kind": "edit", "status": "completed", "content": [{"type": "diff", "path": "/w/a.rs", "oldText": "1", "newText": "2"}]}}));
        assert_ne!(review_key(&t), k0);
        assert_eq!(review_files(&t, std::path::Path::new("/w")), vec![("a.rs".to_string(), 1, 1)]);
    }
}

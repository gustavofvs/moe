use std::sync::Arc;
use std::time::Duration;

use gpui::Context;
use moe_core::Img;

use super::*;

impl Moe {
    pub fn texture_cached(&self, img: &Img) -> Option<Arc<gpui::Image>> {
        self.textures.get(&(Arc::as_ptr(&img.bytes).cast::<u8>() as usize)).cloned()
    }

    /// Cached GPU texture source for a chat image.
    pub fn texture(&mut self, img: &Img) -> Arc<gpui::Image> {
        let key = Arc::as_ptr(&img.bytes).cast::<u8>() as usize;
        self.textures
            .entry(key)
            .or_insert_with(|| {
                let fmt = gpui::ImageFormat::from_mime_type(&img.mime).unwrap_or(gpui::ImageFormat::Png);
                Arc::new(gpui::Image::from_bytes(fmt, img.bytes.to_vec()))
            })
            .clone()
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

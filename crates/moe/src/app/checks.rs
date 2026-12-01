//! Registration and delivery for persistent GitHub waits. Pending polls never call an agent.

use gpui::Context;
use moe_core::Item;
use serde_json::{Value, json};

use super::Moe;
use crate::checks::{self, Watch};

impl Moe {
    pub(super) fn watch_pr(&mut self, sid: u64, args: &Value) -> Result<String, String> {
        let session = self.sessions.iter().find(|s| s.id == sid && !s.archived).ok_or("calling session is gone")?.key.clone();
        match args["action"].as_str().unwrap_or("start") {
            "list" => Ok(json!(self.check_watches.iter().filter(|w| w.session == session).collect::<Vec<_>>()).to_string()),
            "stop" => {
                let id = args["id"].as_str().ok_or("id is required to stop a monitor")?;
                let mut next = self.check_watches.clone();
                next.retain(|w| !(w.session == session && w.id == id));
                if next.len() == self.check_watches.len() { return Err("no such monitor in this session".into()); }
                checks::save(&next)?;
                self.check_watches = next;
                Ok(format!("Stopped check monitor {id}"))
            }
            "start" => {
                let repo = args["repo"].as_str().ok_or("repo is required (owner/repository)")?;
                let pr = args["pr"].as_u64().ok_or("pr is required (positive number)")?;
                if let Some(w) = self.check_watches.iter().find(|w| w.session == session && w.repo == repo && w.pr == pr) {
                    return Ok(format!("Monitor {} already watches {repo}#{pr}. End your turn; Moe will notify this session once. Do not poll.", w.id));
                }
                if self.check_watches.len() >= checks::LIMIT { return Err(format!("at most {} check monitors can run at once", checks::LIMIT)); }
                let watch = Watch::new(session, repo, pr, args["on_finish"].as_str().unwrap_or_default())?;
                let id = watch.id.clone();
                let mut next = self.check_watches.clone();
                next.push(watch);
                checks::save(&next)?;
                self.check_watches = next;
                tracing::info!(id, repo, pr, sid, "GitHub check monitor registered");
                Ok(format!("Monitor {id} watches {repo}#{pr} every 30 seconds in Moe, survives restart, and expires after 24 hours. End your turn; Moe will notify this session once when checks pass/fail, the PR closes, or monitoring fails. Do not poll. Use watch_pr action=list or action=stop with this id."))
            }
            _ => Err("action must be start, list or stop".into()),
        }
    }

    pub(super) fn start_check_monitor(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(checks::INTERVAL).await;
                let Ok(watches) = this.update(cx, |this, _| {
                    this.check_watches.iter().filter(|w| w.result.is_none()).cloned().collect::<Vec<_>>()
                }) else { break };
                let results = cx.background_executor().spawn(async move {
                    watches.into_iter().map(|w| { let result = checks::probe(&w); (w.id, result) }).collect::<Vec<_>>()
                }).await;
                if this.update(cx, |this, cx| {
                    let mut changed = false;
                    for (id, result) in results {
                        // A canceled/replaced wait must not receive an older in-flight query.
                        if let Some(w) = this.check_watches.iter_mut().find(|w| w.id == id) {
                            let before = w.clone();
                            w.apply(result);
                            changed |= *w != before;
                        }
                    }
                    if changed && let Err(error) = checks::save(&this.check_watches) {
                        tracing::error!(%error, "could not persist check result");
                        return;
                    }
                    this.deliver_check_results(cx);
                }).is_err() { break }
            }
        }).detach();
    }

    fn deliver_check_results(&mut self, cx: &mut Context<Self>) {
        let mut remove = vec![];
        for w in self.check_watches.clone() {
            let Some(s) = self.sessions.iter().find(|s| s.key == w.session && !s.archived) else {
                remove.push(w.id);
                continue;
            };
            if w.result.is_none() || s.running || s.connecting || !s.queued.is_empty() { continue; }
            let sid = s.id;
            let marker = format!("[moe] GitHub checks monitor {}:", w.id);
            // A saved completion can outlive removal of its wait if Moe exits between saves.
            let delivered = s.t.items.iter().any(|item| matches!(item, Item::User { text, system: Some(kind), .. } if kind == "note" && text.starts_with(&marker)));
            if let Err(error) = checks::save(&self.check_watches) {
                tracing::error!(%error, "could not persist completion before delivery");
                return;
            }
            if !delivered {
                tracing::info!(id = w.id, sid, repo = w.repo, pr = w.pr, "GitHub check monitor completed");
                self.send_system(sid, w.message(), "note", cx);
                self.save(sid);
            }
            remove.push(w.id);
        }
        if !remove.is_empty() {
            self.check_watches.retain(|w| !remove.contains(&w.id));
            if let Err(error) = checks::save(&self.check_watches) { tracing::error!(%error, "could not remove completed check monitors"); }
            cx.notify();
        }
    }
}

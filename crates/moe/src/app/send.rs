use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{ClipboardEntry, ClipboardItem, Context, Window};
use moe_acp::AgentKind;
use moe_core::orchestrator::Decision;
use moe_core::{Img, Item};
use serde_json::{Value, json};

use crate::session::{PendingMessage, Session};
use super::*;

/// Answers permission item `idx` when the session's mode allows it without asking:
/// bypass allows everything once, accept-edits allows file edits. Returns true if answered.
pub(super) fn auto_answer(s: &mut Session, idx: usize) -> bool {
    let mode = s.perm_mode.clone();
    let client = s.client.clone();
    let Some(Item::Permission(p)) = s.t.items.get_mut(idx) else { return false };
    // Questions are for the user, whatever the mode.
    if p.answer.is_some() || !p.questions.is_empty() {
        return false;
    }
    let edit = p.command.is_none() && (p.title.starts_with("Edit") || p.title.starts_with("Write") || p.title.starts_with("MultiEdit"));
    let allowed = mode == "bypassPermissions" || (mode == "acceptEdits" && edit);
    // "auto": Claude already decided; a prompt that still arrives is one it judged risky, so the user answers it.
    if !allowed {
        return false;
    }
    let Some(o) = p.options.iter().find(|o| o.kind == "allow_once").or_else(|| p.options.iter().find(|o| o.kind.starts_with("allow"))) else { return false };
    tracing::info!(sid = s.id, %mode, title = %p.title, "permission auto-approved by mode");
    if let Some(c) = client {
        c.respond(p.rpc_id.clone(), moe_acp::permission_selected(&o.id));
    }
    p.answer = Some(o.name.clone());
    true
}

impl Moe {
    pub fn pick_images(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some(self.i18n.t("attach").into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                this.update(cx, |this, cx| this.attach_paths(&paths, cx)).ok();
            }
        })
        .detach();
    }

    /// Images become attachments; other files are mentioned by path in the composer.
    pub fn attach_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        for p in paths {
            if let Some(mime) = Img::mime_for(p) { match std::fs::read(p) {
                Ok(b) => self.attachments.push(Img::new(mime, b)),
                Err(e) => tracing::warn!(path = %p.display(), error = %e, "could not read image"),
            } } else { tracing::info!(path = %p.display(), "dropped non-image file ignored") }
        }
        cx.notify();
    }

    /// ⌘V with an image on the clipboard attaches it. Returns false to let the input paste text.
    pub fn paste_image(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else { return false };
        let mut any = false;
        for e in item.entries() {
            if let ClipboardEntry::Image(img) = e {
                let mime = img.format.mime_type();
                tracing::info!(mime, bytes = img.bytes.len(), "image pasted");
                self.attachments.push(Img::new(mime, img.bytes.clone()));
                any = true;
            }
        }
        if any {
            cx.notify();
        }
        any
    }

    pub fn copy_last(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.cur().and_then(|s| s.t.last_agent_text()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        }
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submit_message(window, false, cx);
    }

    pub(super) fn is_busy(&self, sid: u64) -> bool {
        self.sessions.iter().find(|s| s.id == sid).is_some_and(|s| s.running || s.connecting)
    }

    /// Busy session: the message joins the running turn (steer, ADR 0012); agy can't steer,
    /// so it queues and goes out when the turn ends.
    pub(super) fn queue_message(&mut self, sid: u64, text: String, images: Vec<Img>, defer: bool, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let steers = s.running && s.agent != AgentKind::Agy && !defer;
        let message = PendingMessage::new(text, images, None);
        let mid = message.id;
        s.queued.push(message);
        if steers {
            self.steer(sid, mid, false, cx);
        }
        self.jump_to_latest(cx);
    }

    /// Line comments from the Changes panel, as one prompt: queued/steered when the agent is busy.
    pub fn send_review(&mut self, sid: u64, text: String, cx: &mut Context<Self>) {
        if self.is_busy(sid) {
            self.queue_message(sid, text, vec![], false, cx);
        } else {
            self.send_user(sid, text, vec![], cx);
        }
    }

    pub(super) fn submit_message(&mut self, window: &mut Window, defer: bool, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_string();
        if text.is_empty() && self.attachments.is_empty() {
            return;
        }
        self.composer.update(cx, |s, cx| s.set_value("", window, cx));
        // Busy: like Claude Desktop, the message joins the running turn (steer, ADR 0012); agy
        // can't steer, so it queues and goes out when the turn ends.
        if text != "/clear"
            && let Some(id) = self.current
            && self.is_busy(id)
        {
            let images = std::mem::take(&mut self.attachments);
            self.queue_message(id, text, images, defer, cx);
            return;
        }
        // Moe's own commands (not sent to the agent).
        if text == "/clear" {
            if let Some(id) = self.current {
                self.clear_session(id, cx);
            }
            return;
        }
        if text == "/remember" || text.starts_with("/remember ") {
            let dir = self.mention_dir();
            let rule = text.strip_prefix("/remember").unwrap_or_default().trim();
            if rule.is_empty() {
                self.notify_simple("remember", self.i18n.t("mem-usage"), None, moe_plugins::wit_ui::Color::Amber, cx);
            } else {
                match crate::memory::append_rule(&dir, rule) {
                    Ok(true) => self.notify_simple("remember", self.i18n.t("mem-saved"), Some(rule.to_string()), moe_plugins::wit_ui::Color::Green, cx),
                    Ok(false) => self.notify_simple("remember", self.i18n.t("mem-exists"), Some(rule.to_string()), moe_plugins::wit_ui::Color::Muted, cx),
                    Err(e) => self.notify_simple("remember", e.to_string(), None, moe_plugins::wit_ui::Color::Red, cx),
                }
            }
            return;
        }
        if text == "/map" {
            self.open_symbol_map(window, cx);
            return;
        }
        let images = std::mem::take(&mut self.attachments);
        let sid = match self.current {
            Some(id) => id,
            None => self.create_session(self.agent, self.cwd.clone(), None, cx),
        };
        self.jump_to_latest(cx);
        self.send_user(sid, text, images, cx);
    }

    pub(crate) fn notify_simple(&mut self, id: &str, title: String, body: Option<String>, color: moe_plugins::wit_ui::Color, cx: &mut Context<Self>) {
        self.notify(
            id,
            moe_plugins::wit_ui::Notification {
                title,
                body,
                color,
                progress: moe_plugins::wit_ui::Progress::None,
                sticky: false,
                buttons: vec![],
            },
        );
        cx.notify();
    }

    /// Generates and displays the lightweight symbol map of the active folder.
    pub fn open_symbol_map(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.mention_dir();
        let wh = window.window_handle();
        let entity = cx.entity();
        let (title, copy_lbl, insert_lbl, empty_msg) = (
            self.i18n.t("map-title"),
            self.i18n.t("set-copy-cmd"),
            self.i18n.t("map-insert"),
            self.i18n.t("map-empty"),
        );
        cx.spawn(async move |this, cx| {
            let map = cx
                .background_executor()
                .spawn(async move {
                    let files = crate::mention::list(&dir);
                    moe_core::repomap::build_map(&dir, &files, 8_000)
                })
                .await;
            if map.is_empty() {
                let _ = this.update(cx, |this, cx| {
                    this.notify_simple("map-empty", empty_msg, None, moe_plugins::wit_ui::Color::Muted, cx);
                });
                return;
            }
            let _ = wh.update(cx, |_, window, cx| {
                let inserted = format!("[Symbol Map]\n{map}");
                let e = entity.clone();
                crate::view::open_preview_dialog(
                    window,
                    cx,
                    title,
                    map,
                    "",
                    copy_lbl,
                    Some((
                        insert_lbl,
                        std::sync::Arc::new(move |window, cx| {
                            let val = inserted.clone();
                            e.update(cx, |this, cx| {
                                this.composer.update(cx, |st, cx| {
                                    let cur = st.value().to_string();
                                    let next = if cur.trim().is_empty() { val.clone() } else { format!("{cur}\n\n{val}") };
                                    st.set_value(next, window, cx);
                                    st.focus(window, cx);
                                });
                                cx.notify();
                            });
                        }),
                    )),
                );
            });
        })
        .detach();
    }

    /// A message from the user (or another session): resets the orchestrator's round count
    /// and captures a hidden git checkpoint of the working tree in the background (ADR 0020).
    pub fn send_user(&mut self, sid: u64, text: String, images: Vec<Img>, cx: &mut Context<Self>) {
        self.send_user_inner(sid, text, images, true, cx);
    }

    fn send_user_inner(&mut self, sid: u64, text: String, images: Vec<Img>, capture_ckpt: bool, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        if s.title.is_empty() {
            s.title = text.lines().next().unwrap_or_default().chars().take(70).collect();
        }
        s.rounds = 0;
        let mut blocks: Vec<Value> = images.iter().map(Img::to_block).collect();
        // A fork's first message carries the conversation it came from.
        let sent = if std::mem::take(&mut s.fork_context) { format!("{}

---
{text}", fork_preamble(s)) } else { text.clone() };
        let mem = (s.role == "chat" && s.t.items.is_empty() && s.preamble.is_none()).then(|| crate::memory::context_block(&s.cwd)).flatten();
        let sent = match (s.preamble.take(), mem) {
            (Some(pre), _) => format!("{pre}\n\n---\n\n{sent}"),
            (None, Some(m)) => format!("{m}\n\n---\n\n{sent}"),
            (None, None) => sent,
        };
        if !sent.is_empty() {
            blocks.insert(0, json!({"type": "text", "text": sent}));
        }
        s.idle_compacted_at = None;
        let msg_idx = s.t.items.len();
        let (ckpt_dir, ckpt_key) = (s.cwd.clone(), s.key.clone());
        s.t.push_user(text, images);
        if capture_ckpt {
            let ref_name = crate::checkpoint::ref_name(&ckpt_key, msg_idx);
            cx.background_executor()
                .spawn(async move {
                    if let Err(e) = crate::checkpoint::capture(&ckpt_dir, &ref_name) {
                        tracing::debug!(ref_name, error = %e, "checkpoint skipped");
                    }
                })
                .detach();
        }
        self.send_blocks(sid, blocks, cx);
    }

    /// A message Moe writes to an agent (instructions, briefs, [moe] notes): sent like a
    /// user message, shown as a compact row of kind `kind`.
    pub fn send_system(&mut self, sid: u64, text: String, kind: &str, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let n = s.t.items.len();
        self.send_user_inner(sid, text, vec![], false, cx);
        if let Some(s) = self.session_mut(sid)
            && let Some(Item::User { system, .. }) = s.t.items.get_mut(n)
        {
            *system = Some(kind.to_string());
        }
    }

    pub(super) fn send_blocks(&mut self, sid: u64, blocks: Vec<Value>, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let (Some(client), Some(acp)) = (s.client.clone(), s.acp_id.clone()) else {
            s.queue.push(blocks);
            if !s.connecting {
                self.connect(sid, cx);
            }
            cx.notify();
            return;
        };
        s.running = true;
        s.failed = false;
        s.turn_started = Some(Instant::now());
        s.last_activity = std::time::SystemTime::now();
        let meta = if s.choice_dirty { json!({"model": s.model, "effort": s.effort, "permission_mode": s.perm_mode}) } else { json!({}) };
        s.choice_dirty = false;
        let rx = client.prompt(&acp, blocks, meta);
        tracing::info!(sid, "prompt sent");
        cx.spawn(async move |this, cx| {
            let r = moe_acp::flat(rx.await);
            this.update(cx, |this, cx| this.turn_done(sid, r, cx)).ok();
        })
        .detach();
        self.worker_resumed(sid, cx);
        self.ensure_ticking(cx);
        cx.notify();
    }

    pub fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.cur() else { return };
        let id = s.id;
        let pending = s.queued.iter().rfind(|m| m.system.is_none());
        match pending {
            Some(m) if m.changing => {}
            Some(m) if !m.take_back_failed => self.queue_action(id, m.id, QueueAction::TakeBack, window, cx),
            _ if s.running => self.cancel_turn(id, cx),
            _ => {}
        }
    }

    /// Cancels session `sid`'s turn (■ and `stop_session`). If the agent hasn't ended it within
    /// 5 s (dead or idle holder, a reply lost across a restart), the turn is closed locally so
    /// the session never stays "running" for good.
    pub fn cancel_turn(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        tracing::info!(sid, "cancel requested");
        if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
            c.cancel(a);
        }
        let started = s.turn_started;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                if this.sessions.iter().any(|s| s.id == sid && s.running && s.turn_started == started) {
                    tracing::warn!(sid, "agent did not end the cancelled turn; closing it locally");
                    this.turn_done(sid, Ok(json!({"stopReason": "cancelled"})), cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn answer_permission(&mut self, sid: u64, idx: usize, option: usize, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let client = s.client.clone();
        if let Some(Item::Permission(p)) = s.t.items.get_mut(idx)
            && p.answer.is_none()
            && let Some(o) = p.options.get(option)
        {
            tracing::info!(sid, option = %o.kind, "permission answered");
            if let Some(c) = client {
                c.respond(p.rpc_id.clone(), moe_acp::permission_selected(&o.id));
            }
            p.answer = Some(o.name.clone());
        }
        cx.notify();
    }

    /// The current session's open `AskUserQuestion` item.
    pub fn pending_ask(&self) -> Option<(u64, usize)> {
        self.cur().and_then(|s| s.t.items.iter().rposition(|it| matches!(it, Item::Permission(p) if p.answer.is_none() && !p.questions.is_empty())).map(|i| (s.id, i)))
    }

    /// Changes open `AskUserQuestion` item `idx` with `f`; sends the answers when `f` says so.
    /// A page change loads that question's own "Other" text into the field.
    pub fn ask(&mut self, sid: u64, idx: usize, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut moe_core::Permission) -> bool) {
        let Some(s) = self.session_mut(sid) else { return };
        let Some(Item::Permission(p)) = s.t.items.get_mut(idx).filter(|it| matches!(it, Item::Permission(p) if p.answer.is_none())) else { return };
        let page = p.page;
        let send = f(p);
        let other = (p.page != page).then(|| p.other_of(p.page).to_string());
        if let Some(text) = other {
            self.ask_other.update(cx, |st, cx| st.set_value(text, window, cx));
        }
        if send {
            self.submit_answers(sid, idx, window, cx);
        }
        cx.notify();
    }

    /// [`Self::ask`] from a button: the card keeps the keyboard afterwards.
    pub fn ask_focused(&mut self, sid: u64, idx: usize, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut moe_core::Permission) -> bool) {
        self.ask(sid, idx, window, cx, f);
        window.focus(&self.ask_focus, cx);
    }

    /// Picks option `o` of the question on screen; "Other" takes the keyboard to its field.
    pub fn pick_answer(&mut self, sid: u64, idx: usize, o: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut other = false;
        self.ask(sid, idx, window, cx, |p| {
            other = p.questions.get(p.page).is_some_and(|x| x.options.len() == o) && !(p.questions[p.page].multi && p.is_picked(p.page, o));
            p.pick(p.page, o);
            false
        });
        if other {
            self.ask_other.update(cx, |st, cx| st.focus(window, cx));
        } else {
            window.focus(&self.ask_focus, cx);
        }
    }

    /// Sends `AskUserQuestion` item `idx`'s answers back to the agent once every question has one.
    pub fn submit_answers(&mut self, sid: u64, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let skipped = self.i18n.t("ask-skipped");
        let Some(s) = self.session_mut(sid) else { return };
        let client = s.client.clone();
        let Some(Item::Permission(p)) = s.t.items.get_mut(idx) else { return };
        let Some(answers) = p.answers().filter(|_| p.answer.is_none()) else { return };
        tracing::info!(sid, questions = answers.len(), "questions answered");
        p.answer = Some(answers.values().filter_map(|v| v.as_str()).map(|a| if a == moe_core::NO_PREFERENCE { skipped.as_str() } else { a }).collect::<Vec<_>>().join(" · "));
        if let Some(c) = client {
            c.respond(p.rpc_id.clone(), moe_acp::permission_answered(&serde_json::Value::Object(answers)));
        }
        self.ask_other.update(cx, |st, cx| st.set_value("", window, cx));
        // The card turns into a line; the keyboard goes back to the composer.
        if self.ask_focus.contains_focused(window, cx) {
            self.composer.update(cx, |st, cx| st.focus(window, cx));
        }
        cx.notify();
    }

    /// Sends the orchestrator's pending suggestion (Lite mode, or after the round limit).
    pub fn send_suggestion(&mut self, sid: u64, idx: usize, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let prompt = match s.t.items.get_mut(idx) {
            Some(Item::Orchestrator { decision: Decision::Continue(next), sent }) if !*sent => {
                *sent = true;
                next.prompt()
            }
            _ => return,
        };
        s.rounds = 0;
        self.send_blocks(sid, vec![json!({"type": "text", "text": prompt})], cx);
    }
}

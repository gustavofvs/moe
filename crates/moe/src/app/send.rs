use std::path::{Path, PathBuf};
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

#[derive(Default)]
struct EnhanceStreamBuf {
    queue: std::collections::VecDeque<char>,
    finished: bool,
    error: Option<String>,
    received_any: bool,
}

fn read_project_memory(dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(dir.join(".moe").join("memory.md")).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(4_000).collect())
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
        if self.enhancing.is_some() {
            return;
        }
        let text = self.composer.read(cx).value().trim().to_string();
        if text.is_empty() && self.attachments.is_empty() {
            return;
        }
        self.composer.update(cx, |s, cx| s.set_value("", window, cx));
        self.enhance_original = None;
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
        // Moe's own command: a fresh conversation (the agent is stopped; nothing is sent).
        if text == "/clear" {
            if let Some(id) = self.current {
                self.clear_session(id, cx);
            }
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

    fn notify_enhance(&mut self, id: &str, title: String, body: Option<String>, color: moe_plugins::wit_ui::Color, cx: &mut Context<Self>) {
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

    /// Starts Stage-1 fast JSON triage or cancels an active enhancement / popover.
    pub fn enhance_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};

        if self.enhance_clarify.take().is_some() {
            cx.notify();
            return;
        }
        if let Some(state) = self.enhancing.take() {
            state.cancel.store(true, Ordering::Relaxed);
            if let Some(orig) = self.enhance_original.take() {
                self.composer.update(cx, |st, cx| {
                    st.set_value(orig, window, cx);
                    st.focus(window, cx);
                });
            }
            cx.notify();
            return;
        }
        let draft = self.composer.read(cx).value().to_string();
        if draft.trim().is_empty() {
            return;
        }
        self.enhance_original = Some(draft.clone());
        self.enhance_seq += 1;
        let seq = self.enhance_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        self.enhancing = Some(crate::app::EnhanceState {
            seq,
            cancel: cancel.clone(),
            streaming: false,
        });
        self.slash_open = false;
        self.composer.update(cx, |st, cx| st.set_value("", window, cx));

        let (fallback_agent, cwd) = match self.cur() {
            Some(s) => (s.agent, s.cwd.clone()),
            None => (self.agent, self.cwd.clone()),
        };
        let enhance_agent = self.enhance_agent;
        let enhance_model = self.enhance_model.clone();
        let custom_instructions = self.enhance_instructions.clone();
        let models_by_agent: HashMap<AgentKind, Vec<crate::session::ModelOpt>> =
            AgentKind::ALL.into_iter().map(|a| (a, self.models_for(a))).collect();
        let wh = window.window_handle();
        let failed_title = self.i18n.t("enhance-failed");
        cx.notify();

        let draft_bg = draft.clone();
        let cwd_bg = cwd.clone();
        cx.spawn(async move |this, cx| {
            let triage_res = cx
                .background_executor()
                .spawn(async move {
                    let targets = crate::enhance::resolve_enhancer_targets(
                        enhance_agent,
                        enhance_model.as_deref(),
                        |a| models_by_agent.get(&a).cloned().unwrap_or_default(),
                        fallback_agent,
                    );
                    let memory = read_project_memory(&cwd_bg);
                    let mentioned = crate::enhance::extract_mentions(&draft_bg, &cwd_bg);
                    let prompt = crate::enhance::build_triage_prompt(
                        &draft_bg,
                        &cwd_bg,
                        memory.as_deref(),
                        &mentioned,
                        (!custom_instructions.trim().is_empty()).then_some(custom_instructions.as_str()),
                    );
                    crate::enhance::run_triage_targets(&targets, &cwd_bg, &prompt, &cancel)
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                if this.enhancing.as_ref().is_none_or(|e| e.seq != seq) {
                    return;
                }
                match triage_res {
                    Ok(crate::enhance::TriageOutcome::NeedsInfo(qs)) => {
                        this.enhancing = None;
                        let restored = this.enhance_original.clone().unwrap_or(draft);
                        let _ = wh.update(cx, |_, window, cx| {
                            this.composer.update(cx, |st, cx| st.set_value(restored.clone(), window, cx));
                            this.enhance_other_input.update(cx, |st, cx| st.set_value("", window, cx));
                        });
                        this.enhance_clarify = Some(crate::app::EnhanceClarify::new(restored, qs));
                        cx.notify();
                    }
                    Ok(crate::enhance::TriageOutcome::Ready(prompt)) => {
                        let buf = Arc::new(Mutex::new(EnhanceStreamBuf {
                            queue: prompt.chars().collect(),
                            finished: true,
                            error: None,
                            received_any: true,
                        }));
                        this.spawn_enhance_typewriter(seq, buf, wh, failed_title, cx);
                    }
                    Err(e) => {
                        this.enhancing = None;
                        let orig = this.enhance_original.take().unwrap_or(draft);
                        let _ = wh.update(cx, |_, window, cx| {
                            this.composer.update(cx, |st, cx| {
                                st.set_value(orig, window, cx);
                                st.focus(window, cx);
                            });
                        });
                        if e != "cancelled" {
                            this.notify_enhance("enhance-err", failed_title, Some(e), moe_plugins::wit_ui::Color::Amber, cx);
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Toggles an option (or "Other") in the active Enhance Prompt clarification popover.
    pub fn enhance_clarify_pick(&mut self, opt: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &mut self.enhance_clarify else { return };
        let page = c.page;
        let other_idx = c.other_index(page);
        let picked_now = c.toggle(page, opt);
        if opt == other_idx && picked_now {
            let txt = c.others.get(page).cloned().unwrap_or_default();
            self.enhance_other_input.update(cx, |st, cx| {
                st.set_value(txt, window, cx);
                st.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// Switches to question page `next_page` in the Enhance Prompt clarification popover.
    pub fn enhance_clarify_page(&mut self, next_page: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &mut self.enhance_clarify else { return };
        if c.questions.is_empty() {
            return;
        }
        c.page = next_page.min(c.questions.len() - 1);
        let txt = c.others.get(c.page).cloned().unwrap_or_default();
        self.enhance_other_input.update(cx, |st, cx| st.set_value(txt, window, cx));
        cx.notify();
    }

    /// Dismisses the clarification popover while keeping the original draft intact.
    pub fn enhance_clarify_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.enhance_clarify = None;
        self.composer.update(cx, |st, cx| st.focus(window, cx));
        cx.notify();
    }

    /// Stage 2: closes the popover and streams the final plain-text prompt into the composer.
    pub fn enhance_clarify_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use std::sync::{Arc, Mutex, atomic::AtomicBool};

        let Some(clarify) = self.enhance_clarify.take() else { return };
        let draft = clarify.draft.clone();
        let answers = clarify.collect_answers();
        self.enhance_original = Some(draft.clone());
        self.enhance_seq += 1;
        let seq = self.enhance_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        self.enhancing = Some(crate::app::EnhanceState {
            seq,
            cancel: cancel.clone(),
            streaming: false,
        });
        self.slash_open = false;
        self.composer.update(cx, |st, cx| st.set_value("", window, cx));

        let (fallback_agent, cwd) = match self.cur() {
            Some(s) => (s.agent, s.cwd.clone()),
            None => (self.agent, self.cwd.clone()),
        };
        let enhance_agent = self.enhance_agent;
        let enhance_model = self.enhance_model.clone();
        let custom_instructions = self.enhance_instructions.clone();
        let models_by_agent: HashMap<AgentKind, Vec<crate::session::ModelOpt>> =
            AgentKind::ALL.into_iter().map(|a| (a, self.models_for(a))).collect();
        let wh = window.window_handle();
        let failed_title = self.i18n.t("enhance-failed");
        cx.notify();

        let buf = Arc::new(Mutex::new(EnhanceStreamBuf::default()));
        let producer_buf = buf.clone();
        let producer_cancel = cancel.clone();
        cx.background_executor()
            .spawn(async move {
                let targets = crate::enhance::resolve_enhancer_targets(
                    enhance_agent,
                    enhance_model.as_deref(),
                    |a| models_by_agent.get(&a).cloned().unwrap_or_default(),
                    fallback_agent,
                );
                let memory = read_project_memory(&cwd);
                let mentioned = crate::enhance::extract_mentions(&draft, &cwd);
                let prompt = crate::enhance::build_prompt_with_answers(
                    &draft,
                    &answers,
                    &cwd,
                    memory.as_deref(),
                    &mentioned,
                    (!custom_instructions.trim().is_empty()).then_some(custom_instructions.as_str()),
                );
                let push_buf = producer_buf.clone();
                let res = crate::enhance::run_final_stream_targets(
                    &targets,
                    &cwd,
                    &prompt,
                    &producer_cancel,
                    move |chunk| {
                        if let Ok(mut g) = push_buf.lock() {
                            g.queue.extend(chunk.chars());
                            g.received_any = true;
                        }
                    },
                );
                if let Ok(mut g) = producer_buf.lock() {
                    g.finished = true;
                    if let Err(e) = res {
                        g.error = Some(e);
                    }
                }
            })
            .detach();

        self.spawn_enhance_typewriter(seq, buf, wh, failed_title, cx);
    }

    fn spawn_enhance_typewriter(
        &self,
        seq: u64,
        buf: std::sync::Arc<std::sync::Mutex<EnhanceStreamBuf>>,
        wh: gpui::AnyWindowHandle,
        failed_title: String,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(12)).await;
                let (slice, finished, error, received_any) = {
                    let Ok(mut g) = buf.lock() else { break };
                    let n = match g.queue.len() {
                        0 => 0,
                        1..=35 => 1,
                        36..=90 => 2,
                        _ => 4,
                    };
                    let mut s = String::with_capacity(n * 4);
                    for _ in 0..n {
                        if let Some(ch) = g.queue.pop_front() {
                            s.push(ch);
                        }
                    }
                    (s, g.queue.is_empty() && g.finished, g.error.clone(), g.received_any)
                };

                let mut done = false;
                let update_res = this.update(cx, |this, cx| {
                    let Some(state) = this.enhancing.as_mut().filter(|e| e.seq == seq) else {
                        done = true;
                        return;
                    };
                    if !slice.is_empty() {
                        state.streaming = true;
                        let _ = wh.update(cx, |_, window, cx| {
                            this.composer.update(cx, |st, cx| {
                                st.insert(slice.clone(), window, cx);
                                let val = st.value().to_string();
                                let line = val.matches('\n').count() as u32;
                                let col = val.rsplit('\n').next().map_or(0, |l| l.chars().count() as u32);
                                st.set_cursor_position(gpui_component::input::Position::new(line, col), window, cx);
                            });
                        });
                        cx.notify();
                    }
                    if finished {
                        this.enhancing = None;
                        match error.as_deref() {
                            Some(err) if err != "cancelled" => {
                                let orig = this.enhance_original.take().unwrap_or_default();
                                let msg = err.to_string();
                                let _ = wh.update(cx, |_, window, cx| {
                                    this.composer.update(cx, |st, cx| {
                                        st.set_value(orig, window, cx);
                                        st.focus(window, cx);
                                    });
                                });
                                this.notify_enhance("enhance-err", failed_title.clone(), Some(msg), moe_plugins::wit_ui::Color::Amber, cx);
                            }
                            None if !received_any => {
                                let orig = this.enhance_original.take().unwrap_or_default();
                                let _ = wh.update(cx, |_, window, cx| {
                                    this.composer.update(cx, |st, cx| {
                                        st.set_value(orig, window, cx);
                                        st.focus(window, cx);
                                    });
                                });
                            }
                            Some(_) => {}
                            None => {
                                let _ = wh.update(cx, |_, window, cx| {
                                    this.composer.update(cx, |st, cx| st.focus(window, cx));
                                });
                            }
                        }
                        cx.notify();
                        done = true;
                    }
                });
                if update_res.is_err() || done {
                    break;
                }
            }
        })
        .detach();
    }

    /// Restores the draft saved before the last Enhance Prompt replacement.
    pub fn undo_enhance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(orig) = self.enhance_original.take() else { return };
        self.composer.update(cx, |st, cx| {
            st.set_value(orig, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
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
        let sent = match s.preamble.take() {
            Some(pre) => format!("{pre}\n\n---\n\n{sent}"),
            None => sent,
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

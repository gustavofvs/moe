use std::collections::HashSet;
use std::path::PathBuf;

use gpui::{ClipboardItem, Context, Window};
use moe_acp::AgentKind;
use moe_plugins::wit;
use moe_core::Item;

use crate::session::{Session, git_branch};
use super::*;

pub(super) fn fork_preamble(s: &Session) -> String {
    format!("This conversation continues an earlier one (forked). Here is that conversation for context:

{}", transcript_markdown(s))
}

/// User and agent messages as Markdown (tools summarized by title).
pub fn transcript_markdown(s: &Session) -> String {
    let mut out = format!("# {}

", s.display_title());
    for it in &s.t.items {
        match it {
            Item::User { text, .. } => out.push_str(&format!("**You:** {text}

")),
            Item::Agent { text, .. } => out.push_str(&format!("{text}

")),
            Item::Tool(t) => out.push_str(&format!("- {}
", t.title)),
            _ => {}
        }
    }
    out
}

pub fn stop_agent(s: &Session) {
    match &s.client {
        Some(c) => c.terminate(),
        None if moe_acp::hold::alive(&s.key) => {
            let key = s.key.clone();
            std::thread::spawn(move || moe_acp::hold::kill(&key));
        }
        None => {}
    }
    tracing::info!(key = %s.key, "agent stopped");
}

impl Moe {
    pub fn can_go(&self, back: bool) -> bool {
        if back { self.nav_pos > 0 } else { self.nav_pos + 1 < self.nav.len() }
    }

    pub fn go(&mut self, back: bool, cx: &mut Context<Self>) {
        if !self.can_go(back) {
            return;
        }
        self.nav_pos = if back { self.nav_pos - 1 } else { self.nav_pos + 1 };
        let id = self.nav[self.nav_pos];
        if self.sessions.iter().any(|s| s.id == id) {
            self.show(id, cx);
        }
    }

    /// Every session to the database (before a restart).
    pub fn save_all(&self) {
        for s in &self.sessions {
            self.save(s.id);
        }
    }

    pub fn save(&self, sid: u64) {
        if let Some(s) = self.sessions.iter().find(|s| s.id == sid) {
            let parent = s.parent.and_then(|p| self.sessions.iter().find(|x| x.id == p)).map(|p| p.key.clone());
            crate::store::save(s, parent.as_deref());
        }
    }

    pub fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.cur() else { return };
        let (id, title) = (s.id, s.display_title().to_string());
        self.renaming = Some(id);
        self.rename_input.update(cx, |st, cx| {
            st.set_value(title, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn finish_rename(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.renaming.take() else { return };
        let v = self.rename_input.read(cx).value().trim().to_string();
        if let Some(s) = self.session_mut(id)
            && !v.is_empty()
        {
            tracing::info!(id, title = %v, "session renamed");
            s.title = v;
            s.t.title = None;
        }
        self.save(id);
        cx.notify();
    }

    /// A new session in the same place with the conversation so far as its context.
    pub fn fork(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.cur() else { return };
        let (agent, cwd, items, title) = (s.agent, s.cwd.clone(), s.t.items.clone(), s.display_title().to_string());
        let id = self.create_session(agent, cwd, None, cx);
        if let Some(n) = self.session_mut(id) {
            n.title = format!("{title} (fork)");
            n.t.items = items;
            n.fork_context = true;
        }
        self.select(id, cx);
    }

    /// A new session with the conversation up to (and including) message `idx`.
    pub fn fork_at(&mut self, sid: u64, idx: usize, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter().find(|s| s.id == sid) else { return };
        let (agent, cwd, title) = (s.agent, s.cwd.clone(), s.display_title().to_string());
        let items: Vec<Item> = s.t.items[..=idx.min(s.t.items.len().saturating_sub(1))].to_vec();
        let id = self.create_session(agent, cwd, None, cx);
        if let Some(n) = self.session_mut(id) {
            n.title = format!("{title} (fork)");
            n.t.items = items;
            n.fork_context = true;
        }
        tracing::info!(from = sid, idx, to = id, "forked at message");
        self.select(id, cx);
    }

    /// Sends user message `idx` again as a new turn.
    pub fn retry(&mut self, sid: u64, idx: usize, cx: &mut Context<Self>) {
        let Some(Item::User { text, images, .. }) = self.sessions.iter().find(|s| s.id == sid).and_then(|s| s.t.items.get(idx)).cloned() else { return };
        if self.sessions.iter().any(|s| s.id == sid && s.running) {
            return;
        }
        self.send_user(sid, text, images, cx);
    }

    /// Puts user message `idx` back in the composer to edit and resend.
    pub fn edit_message(&mut self, sid: u64, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Item::User { text, images, .. }) = self.sessions.iter().find(|s| s.id == sid).and_then(|s| s.t.items.get(idx)).cloned() else { return };
        self.attachments = images;
        self.composer.update(cx, |st, cx| {
            st.set_value(text, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    /// Opens a confirmation dialog to rewind the conversation (and optionally files) to user message `idx` (ADR 0020).
    pub fn open_rewind_dialog(&mut self, sid: u64, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::prelude::*;
        use gpui_component::WindowExt as _;
        use gpui_component::button::{Button, ButtonVariants as _};
        use gpui_component::{Sizable as _, h_flex, v_flex};

        let Some((cwd, key, excerpt)) = self.sessions.iter().find(|s| s.id == sid).and_then(|s| {
            let Item::User { text, .. } = s.t.items.get(idx)? else { return None };
            let line = text.lines().next().unwrap_or_default().chars().take(90).collect::<String>();
            Some((s.cwd.clone(), s.key.clone(), line))
        }) else {
            return;
        };
        let ckpt = crate::checkpoint::ref_name(&key, idx);
        let has_ckpt = crate::checkpoint::exists(&cwd, &ckpt);
        let title = self.i18n.t("rewind-title");
        let body = if has_ckpt { self.i18n.t("rewind-body-files") } else { self.i18n.t("rewind-body-chat") };
        let lbl_both = self.i18n.t("rewind-both");
        let lbl_chat = self.i18n.t("rewind-chat-only");
        let lbl_cancel = self.i18n.t("rewind-cancel");
        let moe = cx.entity();

        window.open_dialog(cx, move |d, _, _| {
            let (m1, m2) = (moe.clone(), moe.clone());
            let (b_txt, exc, l_both, l_chat, l_cancel) = (body.clone(), excerpt.clone(), lbl_both.clone(), lbl_chat.clone(), lbl_cancel.clone());
            d.title(title.clone()).w(gpui::px(440.)).child(
                v_flex()
                    .gap(gpui::px(12.))
                    .child(gpui::div().text_size(gpui::px(13.)).child(b_txt))
                    .child(
                        gpui::div()
                            .px(gpui::px(10.))
                            .py(gpui::px(6.))
                            .rounded(gpui::px(6.))
                            .text_size(gpui::px(12.))
                            .child(format!("“{exc}”")),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(gpui::px(8.))
                            .child(
                                Button::new("rewind-cancel")
                                    .ghost()
                                    .small()
                                    .label(l_cancel)
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("rewind-chat")
                                    .small()
                                    .label(l_chat)
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        m1.update(cx, |this, cx| this.perform_rewind(sid, idx, false, window, cx));
                                    }),
                            )
                            .when(has_ckpt, |row| {
                                row.child(
                                    Button::new("rewind-both")
                                        .primary()
                                        .small()
                                        .label(l_both)
                                        .on_click(move |_, window, cx| {
                                            window.close_dialog(cx);
                                            m2.update(cx, |this, cx| this.perform_rewind(sid, idx, true, window, cx));
                                        }),
                                )
                            }),
                    ),
            )
        });
    }

    /// Rewinds session `sid` to user message `idx`, optionally restoring worktree files from its
    /// hidden checkpoint ref after saving a pre-rewind safety backup (ADR 0020).
    pub fn perform_rewind(&mut self, sid: u64, idx: usize, restore_files: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((cwd, key, text, images, was_running)) = self.sessions.iter().find(|s| s.id == sid).and_then(|s| {
            let Item::User { text, images, .. } = s.t.items.get(idx)? else { return None };
            Some((s.cwd.clone(), s.key.clone(), text.clone(), images.clone(), s.running))
        }) else {
            return;
        };
        if was_running {
            self.cancel_turn(sid, cx);
        }
        if restore_files {
            let target_ref = crate::checkpoint::ref_name(&key, idx);
            let backup_ref = crate::checkpoint::backup_ref_name(&key, moe_db::now() as u64);
            match crate::checkpoint::restore(&cwd, &target_ref, &backup_ref) {
                Ok(rep) => tracing::info!(sid, idx, backup = %rep.backup_ref, removed = rep.removed_files, "worktree rewound to checkpoint"),
                Err(e) => tracing::warn!(sid, idx, error = %e, "file checkpoint restore failed; rewinding conversation only"),
            }
            self.panels.changes = None;
            self.panels.change_open = None;
        }
        if let Some(s) = self.session_mut(sid) {
            crate::app::stop_agent(s);
            s.client = None;
            s.acp_id = None;
            s.running = false;
            s.connecting = false;
            s.t.resume = None;
            s.t.items.truncate(idx);
            s.fork_context = !s.t.items.is_empty();
        }
        self.list_key = None;
        self.save(sid);
        self.attachments = images;
        self.composer.update(cx, |st, cx| {
            st.set_value(text, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    /// The conversation as Markdown on the clipboard.
    pub fn share(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.cur() else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(transcript_markdown(s)));
    }

    pub fn archive(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current else { return };
        if let Some(s) = self.session_mut(id) {
            s.archived = !s.archived;
            // An archived session needs no running agent; unarchiving resumes it on demand.
            if s.archived {
                stop_agent(s);
                s.client = None;
                s.acp_id = None;
                s.running = false;
            }
        }
        self.save(id);
        self.release_orphaned_leases(cx);
        self.current = None;
        cx.notify();
    }

    pub fn delete_current(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current else { return };
        if let Some(s) = self.sessions.iter().find(|s| s.id == id) {
            if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
                c.cancel(a);
            }
            stop_agent(s);
            crate::store::delete(&s.key);
        }
        tracing::info!(id, "session deleted");
        self.sessions.retain(|s| s.id != id);
        self.forget_session_caches(&HashSet::from([id]));
        self.nav.retain(|n| *n != id);
        self.nav_pos = self.nav.len().saturating_sub(1);
        self.current = None;
        cx.notify();
    }

    pub fn cur(&self) -> Option<&Session> {
        self.current.and_then(|id| self.sessions.iter().find(|s| s.id == id))
    }

    pub fn session_mut(&mut self, id: u64) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    pub fn toggle_open(&mut self, sid: u64, idx: usize, cx: &mut Context<Self>) {
        if !self.open.remove(&(sid, idx)) {
            self.open.insert((sid, idx));
        }
        cx.notify();
    }

    /// Sidebar click with multi-select: Cmd/Ctrl+Click toggles, Shift+Click selects a range, plain click opens.
    pub fn click_session(&mut self, id: u64, modifiers: gpui::Modifiers, visible: &[u64], cx: &mut Context<Self>) {
        if modifiers.platform || modifiers.control {
            if self.selected_sessions.is_empty()
                && let Some(cur) = self.current
                && cur != id
                && visible.contains(&cur)
            {
                self.selected_sessions.insert(cur);
            }
            if !self.selected_sessions.remove(&id) {
                self.selected_sessions.insert(id);
                self.last_selected_session = Some(id);
            }
            cx.notify();
            return;
        }
        if modifiers.shift {
            let anchor = self.last_selected_session.or(self.current).unwrap_or(id);
            if let (Some(a), Some(b)) = (visible.iter().position(|&x| x == anchor), visible.iter().position(|&x| x == id)) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                for &sid in &visible[lo..=hi] {
                    self.selected_sessions.insert(sid);
                }
            } else {
                self.selected_sessions.insert(id);
            }
            self.last_selected_session = Some(id);
            cx.notify();
            return;
        }
        self.selected_sessions.clear();
        self.last_selected_session = Some(id);
        self.select(id, cx);
    }

    pub fn clear_session_selection(&mut self, cx: &mut Context<Self>) {
        if !self.selected_sessions.is_empty() {
            self.selected_sessions.clear();
            cx.notify();
        }
    }

    pub fn archive_sessions(&mut self, ids: Vec<u64>, cx: &mut Context<Self>) {
        for id in &ids {
            if let Some(s) = self.session_mut(*id) {
                s.archived = !s.archived;
                if s.archived {
                    stop_agent(s);
                    s.client = None;
                    s.acp_id = None;
                    s.running = false;
                }
            }
            self.save(*id);
            if self.current == Some(*id) {
                self.current = None;
            }
        }
        self.selected_sessions.clear();
        self.release_orphaned_leases(cx);
        cx.notify();
    }

    pub fn delete_sessions(&mut self, ids: Vec<u64>, cx: &mut Context<Self>) {
        for id in &ids {
            if let Some(s) = self.sessions.iter().find(|s| s.id == *id) {
                if let (Some(c), Some(a)) = (&s.client, &s.acp_id) {
                    c.cancel(a);
                }
                stop_agent(s);
                crate::store::delete(&s.key);
            }
            tracing::info!(id, "session deleted");
        }
        let drop_set: HashSet<u64> = ids.into_iter().collect();
        self.sessions.retain(|s| !drop_set.contains(&s.id));
        self.nav.retain(|n| !drop_set.contains(n));
        self.nav_pos = self.nav.len().saturating_sub(1);
        self.forget_session_caches(&drop_set);
        if self.current.is_some_and(|c| drop_set.contains(&c)) {
            self.current = None;
        }
        self.selected_sessions.clear();
        cx.notify();
    }

    // ---- user actions -------------------------------------------------------

    pub fn new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.current = None;
        self.board = None;
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub fn select(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.current != Some(id) {
            self.nav.truncate(self.nav_pos + usize::from(!self.nav.is_empty()));
            self.nav.push(id);
            self.nav_pos = self.nav.len() - 1;
        }
        self.show(id, cx);
    }

    /// Opens a session without touching the back/forward history.
    fn show(&mut self, id: u64, cx: &mut Context<Self>) {
        self.board = None;
        self.current = Some(id);
        if let Some(cwd) = self.sessions.iter().find(|s| s.id == id).map(|s| s.cwd.clone()) {
            self.refresh_git(cwd, cx);
        }
        if let Some(s) = self.sessions.iter().find(|s| s.id == id) {
            self.plugins.emit(wit::Event::Focus(wit_session(s)));
        }
        self.jump_to_latest(cx);
    }

    /// Drag-reorder in the sidebar: puts `moved` right before `before`, and remembers it.
    pub fn move_session(&mut self, moved: u64, before: u64, cx: &mut Context<Self>) {
        if moved == before {
            return;
        }
        let Some(from) = self.sessions.iter().position(|s| s.id == moved) else { return };
        let s = self.sessions.remove(from);
        let to = self.sessions.iter().position(|s| s.id == before).unwrap_or(self.sessions.len());
        self.sessions.insert(to, s);
        tracing::info!(moved, before, "session reordered");
        crate::store::set_order(&self.sessions.iter().map(|s| s.key.clone()).collect::<Vec<_>>());
        cx.notify();
    }

    pub fn create_session(&mut self, agent: AgentKind, cwd: PathBuf, parent: Option<u64>, cx: &mut Context<Self>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        // The user's worktrees are listed under their project, not as projects of their own
        // (add_project already skips workers' worktrees, which `worktrees` may not know yet).
        let in_worktree = self.worktrees.values().flatten().any(|w| w.path == cwd);
        if !in_worktree {
            self.add_project(cwd.clone(), cx);
        }
        let mut s = Session::new(id, agent, cwd, self.level);
        s.parent = parent;
        s.branch_name = git_branch(&s.cwd);
        // Workers and reviewers too: an agent Moe starts works in the mode the user chose.
        s.perm_mode.clone_from(&self.new_perm_mode);
        if parent.is_none() {
            s.model = self.new_model.take();
            s.effort = self.new_effort.take();
            if agent == self.agent {
                s.profile_id = self.default_profile_id.clone().filter(|pid| {
                    self.agent_profiles
                        .iter()
                        .any(|p| p.id == *pid && p.agent_kind() == Some(agent))
                });
            }
        }
        tracing::info!(id, agent = agent.code(), cwd = %s.cwd.display(), ?parent, "session created");
        self.sessions.insert(0, s);
        if parent.is_none() {
            self.current = Some(id);
        }
        cx.notify();
        id
    }

    /// /clear: empties the conversation and stops the agent. An orchestrator starts over
    /// with fresh instructions and the current board, sent with the next message.
    pub fn clear_session(&mut self, id: u64, cx: &mut Context<Self>) {
        let coordinator = self.sessions.iter().find(|s| s.id == id).is_some_and(|s| s.role == "coordinator");
        let instructions = coordinator.then(|| {
            let cwd = self.sessions.iter().find(|s| s.id == id).map(|s| s.cwd.clone()).unwrap_or_default();
            crate::orchestra::coordinator_prompt(&cwd, &crate::orchestra::cards_json(&Self::board_cards(&cwd), &self.sessions))
        });
        let Some(s) = self.session_mut(id) else { return };
        stop_agent(s);
        s.client = None;
        s.acp_id = None;
        s.running = false;
        s.connecting = false;
        s.idle_compacting = false;
        s.idle_compacted_at = None;
        s.queue.clear();
        s.queued.clear();
        s.last_seq = 0;
        s.t = moe_core::Transcript::default();
        if let Some(text) = instructions {
            s.t.items.push(Item::User { text: text.clone(), images: vec![], at: moe_db::now() as u64, system: Some("orchestrator".into()) });
            s.preamble = Some(text);
        }
        self.coord_queue.remove(&id);
        self.open.retain(|(sid, _)| *sid != id);
        tracing::info!(id, coordinator, "session cleared");
        self.forget_session_caches(&HashSet::from([id]));
        self.save(id);
        cx.notify();
    }
}

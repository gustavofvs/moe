
use gpui::{AnyElement, Context, IntoElement, SharedString, Window, div};
use gpui_component::input::Textarea;
use gpui_component::text::TextView;
use gpui_component::{h_flex, v_flex};
use moe_core::Item;

use crate::app::Moe;
use crate::theme::{Pal, z};
use super::*;

impl Moe {
    // ---- Conversa paralela ------------------------------------------------------------

    pub(super) fn side_panel(&mut self, sid: u64, p: &Pal, _cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let i = &self.i18n;
        let side = self.panels.side.get(&sid).and_then(|id| self.sessions.iter().find(|s| s.id == *id));
        let mut col = v_flex().gap(z(10.)).p(z(14.));
        match side {
            None => {
                col = col.child(div().pt(z(24.)).text_center().text_size(z(14.)).text_color(p.subtle).child(i.t("side-empty")));
            }
            Some(s) => {
                for (n, it) in s.t.items.iter().enumerate() {
                    let k = (s.id << 20) as usize + n;
                    match it {
                        Item::User { text, .. } => {
                            col = col.child(h_flex().justify_end().child(div().max_w(relative_85()).px(z(12.)).py(z(8.)).rounded(z(12.)).bg(p.fill).text_size(z(14.)).child(text.clone())));
                        }
                        Item::Agent { text, .. } => {
                            col = col.child(div().text_size(z(14.)).line_height(z(21.)).child(TextView::markdown(SharedString::from(format!("side-md-{k}")), text.clone()).selectable(true)));
                        }
                        Item::Tool(t) => {
                            col = col.child(div().text_size(z(13.)).text_color(p.subtle).truncate().child(t.title.clone()));
                        }
                        Item::Error { text } => col = col.child(div().text_size(z(13.)).text_color(p.red).child(text.clone())),
                        _ => {}
                    }
                }
                if s.running || s.connecting {
                    col = col.child(h_flex().gap(z(8.)).text_size(z(13.)).text_color(p.subtle).child(crate::view::glyph("side-glyph", p.acc)).child(i.t("thinking")));
                }
            }
        }
        v_flex()
            .size_full()
            .child(div().id("side-scroll").flex_1().min_h_0().overflow_y_scroll().child(col))
            .child(div().p(z(10.)).child(div().rounded(z(12.)).border_1().border_color(p.border).bg(p.card).px(z(10.)).py(z(6.)).text_size(z(14.)).child(Textarea::new(&self.panels.side_input).appearance(false))))
            .into_any_element()
    }

    /// A message in the side chat: its own session (hidden from the sidebar) that got the
    /// main conversation as context and is told not to change anything unless asked.
    pub fn side_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.panels.side_input.read(cx).value().trim().to_string();
        let Some(main) = self.current else { return };
        if text.is_empty() {
            return;
        }
        self.panels.side_input.update(cx, |s, cx| s.set_value("", window, cx));
        let existing = self.panels.side.get(&main).copied().filter(|id| self.sessions.iter().any(|s| s.id == *id));
        let id = if let Some(id) = existing { id } else {
            let Some(m) = self.sessions.iter().find(|s| s.id == main) else { return };
            let (agent, cwd, title, context) = (m.agent, m.cwd.clone(), m.display_title().to_string(), crate::app::transcript_markdown(m));
            let id = self.create_session(agent, cwd, Some(main), cx);
            if let Some(s) = self.session_mut(id) {
                // Claude's /btw: a quiet fork on a small model, no orchestrator, never
                // auto-approved, and nothing it says goes back to the main conversation.
                s.role = "side".into();
                s.title = format!("↳ {title}");
                s.level = moe_core::Level::Off;
                if agent == moe_acp::AgentKind::Claude {
                    s.model = Some("haiku".into());
                }
                if matches!(s.perm_mode.as_str(), "auto" | "bypassPermissions") {
                    s.perm_mode = "default".into();
                }
                s.preamble = Some(format!(
                    "## The user forked this session from another session\n\nThe user forked this session at this point to ask something on the side; continue from here on whatever they ask. Nothing you say here is reported automatically to the original session this conversation was forked from. Do not change files or run anything with side effects unless the user here asks for it explicitly.\n\n--- the conversation so far ---\n{context}"
                ));
            }
            self.panels.side.insert(main, id);
            tracing::info!(main, side = id, "side chat started");
            id
        };
        if self.sessions.iter().any(|s| s.id == id && s.running) {
            return;
        }
        self.send_user(id, text, vec![], cx);
        cx.notify();
    }
}

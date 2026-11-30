
use gpui::{Context, Window};
use moe_acp::AgentKind;
use moe_core::Img;
use serde_json::json;

use crate::session::PendingMessage;
use super::*;

impl Moe {
    /// Sends the session's oldest local message once the agent is idle.
    pub fn send_queued(&mut self, sid: u64, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        if s.running || s.connecting || s.queued.iter().any(|m| m.steering) || s.queued.is_empty() {
            return;
        }
        let message = s.queued.remove(0);
        match message.system {
            Some(kind) => self.send_system(sid, message.text, &kind, cx),
            None => self.send_user(sid, message.text, message.images, cx),
        }
    }

    pub(super) fn steer(&mut self, sid: u64, mid: u64, now: bool, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let (Some(client), Some(acp)) = (s.client.clone(), s.acp_id.clone()) else { return };
        let Some(message) = s.queued.iter_mut().find(|m| m.id == mid) else { return };
        message.steering = true;
        let mut blocks = Vec::new();
        if !message.text.is_empty() {
            blocks.push(json!({"type": "text", "text": message.text}));
        }
        blocks.extend(message.images.iter().map(Img::to_block));
        let rx = client.steer(&acp, &blocks, mid, now);
        cx.spawn(async move |this, cx| {
            let reply = moe_acp::flat(rx.await);
            this.update(cx, |this, cx| {
                let Some(s) = this.session_mut(sid) else { return };
                match reply {
                    Ok(v) if v["pending"] == true => return,
                    Ok(_) => s.accept_steer(mid),
                    Err(e) => {
                        tracing::warn!(sid, error = %e, "steer refused; the message waits for the next turn");
                        if let Some(m) = s.queued.iter_mut().find(|m| m.id == mid) {
                            m.steering = false;
                            m.changing = false;
                        }
                    }
                }
                this.send_queued(sid, cx);
                cx.notify();
            })
            .ok();
        }).detach();
    }

    pub fn queue_action(&mut self, sid: u64, mid: u64, action: QueueAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.session_mut(sid) else { return };
        let Some(idx) = s.queued.iter().position(|m| m.id == mid && !m.changing) else { return };
        let restore = matches!(action, QueueAction::Edit | QueueAction::TakeBack);
        if s.queued[idx].steering {
            let (Some(c), Some(acp)) = (&s.client, &s.acp_id) else { return };
            s.queued[idx].changing = true;
            let rx = c.change_steer(acp, mid, action == QueueAction::SendNow);
            cx.spawn_in(window, async move |this, cx| {
                let r = moe_acp::flat(rx.await);
                this.update_in(cx, |this, window, cx| {
                    let Some(s) = this.session_mut(sid) else { return };
                    let Some(idx) = s.queued.iter().position(|m| m.id == mid) else { return };
                    s.queued[idx].changing = false;
                    match r {
                        Ok(v) if v["resendFailed"].is_string() => {
                            s.queued[idx].steering = false;
                            this.send_queued(sid, cx);
                        }
                        Ok(v) if v["applied"] == true => {
                            if action != QueueAction::SendNow {
                                let message = s.queued.remove(idx);
                                if restore {
                                    this.restore_message(message, window, cx);
                                }
                                this.send_queued(sid, cx);
                            }
                        }
                        _ => {
                            let take_back = action == QueueAction::TakeBack;
                            s.queued[idx].take_back_failed = take_back;
                            window.push_notification(this.i18n.t(if take_back { "queue-take-back-failed" } else { "queue-change-failed" }), cx);
                        }
                    }
                    cx.notify();
                }).ok();
            }).detach();
        } else if action == QueueAction::SendNow {
            if s.running && s.agent == AgentKind::Claude {
                self.steer(sid, mid, true, cx);
            } else {
                let message = s.queued.remove(idx);
                s.queued.insert(0, message);
                if s.running {
                    self.cancel_turn(sid, cx);
                } else {
                    self.send_queued(sid, cx);
                }
            }
        } else {
            let message = s.queued.remove(idx);
            if restore {
                self.restore_message(message, window, cx);
            }
        }
        cx.notify();
    }

    fn restore_message(&mut self, message: PendingMessage, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.composer.read(cx).value().to_string();
        let text = [message.text, draft].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
        self.attachments.splice(..0, message.images);
        self.composer.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
        });
    }

    pub fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.follow = true;
        self.list.set_follow_mode(gpui::FollowMode::Tail);
        cx.notify();
    }
}

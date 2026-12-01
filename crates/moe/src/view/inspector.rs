use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnyElement, Context, FontWeight, IntoElement, SharedString, div,
    ease_out_quint, img, pulsating_between, relative};
use gpui_component::button::Button;
use gpui_component::{h_flex, v_flex};
use moe_core::Artifact;

use crate::app::Moe;
use crate::ph;
use crate::session::Session;
use crate::theme::{Pal, z};
use super::*;

impl Moe {
    // ---- right: Overview ----------------------------------------------------

    pub(super) fn inspector_width(viewport: gpui::Pixels) -> gpui::Pixels {
        z(INSPECTOR_W).min((viewport * 0.28).max(z(180.)))
    }

    pub(super) fn inspector(&self, p: &Pal, viewport: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let Some(s) = self.cur() else { return div().into_any_element() };
        let i = &self.i18n;
        let p = *p;
        let open = self.inspector_open;
        let w = Self::inspector_width(viewport);
        let u = &s.t.usage;
        let section = |title: String| div().px(z(4.)).pt(z(14.)).pb(z(6.)).text_size(z(13.)).text_color(p.subtle).child(title);
        let row = |ic: &'static str, text: String| h_flex().h(z(ROW_H)).gap(z(9.)).text_size(z(13.5)).child(icon(ic, 15., p.muted)).child(div().min_w_0().truncate().child(text));
        let (_, ctx_size, ctx_pct) = session_context_usage(s);
        // Review: every diff of the session, per file.
        let files = self.review(s);
        let (add, rem) = files.iter().fold((0, 0), |acc, f| (acc.0 + f.1, acc.1 + f.2));
        let children: Vec<&Session> = self.sessions.iter().filter(|c| c.parent == Some(s.id) && c.role != "side").collect();
        let panels: Vec<((String, String), moe_plugins::wit_ui::Panel)> = self.plugins.shared.lock().unwrap().panels.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let cost = u.cost.as_ref().map(|(a, c)| if c == "USD" { format!("{}{a:.2}", '$') } else { format!("{a:.2} {c}") });
        let home = moe_db::home_dir().display().to_string();
        let parent = s.cwd.parent().map(|p| {
            let s = p.display().to_string();
            if home.is_empty() { s } else { s.replace(&home, "~") }
        }).unwrap_or_default();
        let connectors = if s.t.mcp.is_empty() { self.plugins.mcp_servers().len() + 1 } else { s.t.mcp.len() };
        let attention = s.t.mcp.iter().filter(|m| matches!(m.status.as_str(), "failed" | "needs-auth")).count();
        let sid = s.id;
        let (ctx_open, mcp_open) = (self.open.contains(&(sid, CTX_KEY)), self.open.contains(&(sid, MCP_KEY)));
        let changes = self.git_changes.get(&s.cwd).copied();
        let label_row = |t: String| h_flex().h(z(ROW_H)).text_size(z(13.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t);
        let content = v_flex()
            .w(w)
            .min_h_full()
            .flex_none()
            .px(z(16.))
            .pt(z(8.))
            .bg(p.card)
            .border_l_1()
            .border_color(p.line)
            .child(label_row(i.t("env")))
            .child(row(ph!("laptop"), i.t("this-computer")))
            .child(row(ph!("folder-simple"), format!("{} · {parent}", s.folder())))
            .when_some(s.branch_name.clone(), |d, b| d.child(row(ph!("git-branch"), b)))
            .child(div().h(z(1.)).my(z(10.)).bg(p.line))
            .child(
                h_flex()
                    .id("insp-ctx")
                    .h(z(36.))
                    .px(z(4.))
                    .gap(z(10.))
                    .text_size(z(15.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, CTX_KEY, cx)))
                    .child(i.t("context-title"))
                    .child(icon(if ctx_open { ph!("caret-down") } else { ph!("caret-right") }, 14., p.subtle))
                    .child(div().flex_1())
                    .child(div().text_color(p.muted).child(if ctx_size > 0 { format!("{:.0}%", ctx_pct * 100.) } else { "—".into() }))
                    .child(context_ring(ctx_pct, &p)),
            )
            .child(
                h_flex()
                    .px(z(4.))
                    .pb(z(4.))
                    .gap(z(6.))
                    .text_size(z(13.))
                    .text_color(p.subtle)
                    .child(
                        [cost, Some(format!("{} {}", tokens_text(u.tokens), i.t("st-tokens"))), Some(i.ta("st-turns", &[("n", u.turns.into())])), Some(secs_text(u.agent_secs + s.turn_started.map_or(0, |t| t.elapsed().as_secs())))]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(" · "),
                    ),
            )
            .when(ctx_open, |d| d.child(self.context_breakdown(s, &p)))
            .when_some(self.idle_compact_row(s), |d, (lbl, val, accent)| {
                d.child(
                    h_flex()
                        .px(z(4.))
                        .pt(z(4.))
                        .gap(z(8.))
                        .text_size(z(12.))
                        .child(div().flex_1().min_w_0().truncate().text_color(p.subtle).child(lbl))
                        .child(div().text_color(if accent { p.acc } else { p.muted }).child(val)),
                )
            })
            .when_some(self.limit_rows().filter(|rows| !rows.is_empty()), |d, rows| {
                d.child(div().h(z(1.)).my(z(10.)).bg(p.line))
                    .child(label_row(i.t("limits-title")))
                    .child(render_limit_rows(&rows, &p))
            })
            .child(div().h(z(1.)).my(z(10.)).bg(p.line))
            .child(
                h_flex()
                    .id("insp-mcp")
                    .h(z(36.))
                    .px(z(4.))
                    .gap(z(10.))
                    .text_size(z(15.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, MCP_KEY, cx)))
                    .child(i.t("connectors"))
                    .child(icon(if mcp_open { ph!("caret-down") } else { ph!("caret-right") }, 14., p.subtle))
                    .child(div().flex_1())
                    .child(div().text_color(if attention > 0 { p.amber } else { p.muted }).child(if attention > 0 { i.ta("connectors-attention", &[("n", attention.into())]) } else { i.ta("connectors-n", &[("n", connectors.into())]) })),
            )
            .when(mcp_open, |d| d.child(self.connectors_list(s, &p, cx)))
            .when_some(changes, |d, (add, del, n)| {
                d.child(div().h(z(1.)).my(z(10.)).bg(p.line)).child(label_row(i.t("changes"))).child(
                    h_flex()
                        .h(z(40.))
                        .px(z(4.))
                        .gap(z(10.))
                        .text_size(z(15.))
                        .child(icon(ph!("file-text"), 18., p.muted))
                        .child(div().text_color(p.green).child(format!("+{add}")))
                        .child(div().text_color(p.red).child(format!("−{del}")))
                        .child(div().text_size(z(13.)).text_color(p.subtle).child(i.ta("files-n", &[("n", n.into())]))),
                )
                .when(n > 0, |d| {
                    d.child(div().px(z(4.)).pt(z(4.)).child(Button::new("commit").small().w_full().label(i.t("commit-changes")).on_click(cx.listener(|this, _, _, cx| this.commit_changes(cx)))))
                })
            })
            .when(!s.t.artifacts.is_empty(), |d| {
                let mut latest: Vec<&Artifact> = vec![];
                for a in s.t.artifacts.iter().rev() {
                    if !latest.iter().any(|x| x.id == a.id) {
                        latest.push(a);
                    }
                }
                d.child(div().h(z(1.)).my(z(10.)).bg(p.line)).child(section(i.ta("artifacts-n", &[("n", latest.len().into())]))).children(latest.into_iter().map(|a| {
                    let (sid, id) = (s.id, a.id.clone());
                    h_flex()
                        .id(SharedString::from(format!("insp-art-{}", a.id)))
                        .h(z(34.))
                        .px(z(4.))
                        .gap(z(12.))
                        .rounded(z(8.))
                        .cursor_pointer()
                        .text_size(z(15.))
                        .hover(move |st| st.bg(p.hover))
                        .child(icon(artifact_icon(&a.kind), 18., p.muted))
                        .child(div().min_w_0().truncate().child(a.title.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.show_artifact(sid, id.clone(), None, cx);
                        }))
                }))
            })
            .when(!files.is_empty(), |d| {
                d.child(div().h(z(1.)).my(z(8.)).bg(p.line)).child(
                    h_flex()
                        .h(z(32.))
                        .px(z(4.))
                        .gap(z(10.))
                        .text_size(z(14.))
                        .child(icon(ph!("file-text"), 16., p.muted))
                        .child(i.t("review"))
                        .child(div().text_color(p.green).child(format!("+{add}")))
                        .child(div().text_color(p.red).child(format!("−{rem}"))),
                )
                .children(files.iter().take(12).map(|(f, a, r)| {
                    h_flex()
                        .h(z(26.))
                        .pl(z(30.))
                        .pr(z(4.))
                        .gap(z(6.))
                        .text_size(z(13.))
                        .text_color(p.muted)
                        .child(div().flex_1().min_w_0().truncate().child(f.clone()))
                        .child(div().text_color(p.green).child(format!("+{a}")))
                        .child(div().text_color(p.red).child(format!("−{r}")))
                }))
            })
            ;
        let mut content = content;
        let own: Vec<&moe_core::Tool> = s.t.tools().filter(|t| t.title.starts_with("Agent: ")).collect();
        if !children.is_empty() || !own.is_empty() {
            use crate::panels::{SubEntry, SubKey, fold_subs};
            let child_ids = Arc::new(children.iter().map(|c| c.id).collect::<Vec<_>>());
            let mut entries: Vec<SubEntry> = own
                .iter()
                .rev()
                .map(|t| SubEntry { key: SubKey::Own(t.id.clone()), running: s.running && matches!(t.status, moe_core::ToolStatus::Running | moe_core::ToolStatus::Pending), at: s.last_activity })
                .collect();
            entries.extend(children.iter().map(|c| SubEntry { key: SubKey::Session(c.id), running: c.running || c.connecting || c.t.awake.is_some(), at: c.last_activity }));
            let total = entries.len();
            let open = self.panels.subs_open.contains(&s.id);
            let (rows, hidden) = fold_subs(entries, open);
            content = content.child(div().h(z(1.)).my(z(8.)).bg(p.line)).child(section(i.ta("subagents", &[("n", total.into())])));
            for r in rows {
                content = match r.key {
                    SubKey::Session(id) => match children.iter().find(|c| c.id == id) {
                        Some(c) => content.child(self.session_row(c, 4., &child_ids, p, cx)),
                        None => content,
                    },
                    SubKey::Own(tid) => {
                        let Some(t) = own.iter().find(|t| t.id == tid) else { continue };
                        let has_steps = !t.subagent_steps.is_empty();
                        let expanded = has_steps && self.panels.sub_detail_open.contains(&(s.id, tid.clone()));
                        let tid_hash = {
                            use std::hash::{Hash, Hasher};
                            let mut h = std::collections::hash_map::DefaultHasher::new();
                            (s.id, &tid).hash(&mut h);
                            h.finish()
                        };
                        let dot = div().size(z(5.)).flex_none().rounded_full().bg(if r.running { p.acc } else if t.status == moe_core::ToolStatus::Failed { p.red } else { p.green });
                        let dot = if r.running {
                            dot.with_animation(eid("subpulse", tid_hash), Animation::new(Duration::from_millis(1100)).repeat().with_easing(pulsating_between(0.4, 1.)), gpui::Styled::opacity).into_any_element()
                        } else {
                            dot.into_any_element()
                        };
                        let tid_click = tid.clone();
                        let base_dir = format!("{}/", s.cwd.display());
                        let mut block = v_flex().w_full().child(
                            h_flex()
                                .id(eid("subown", tid_hash))
                                .w_full()
                                .h(z(ROW_H))
                                .pl(z(4.))
                                .pr(z(8.))
                                .gap(z(6.))
                                .rounded(z(6.))
                                .text_size(z(13.5))
                                .text_color(p.muted)
                                .when(has_steps, |d| d.cursor_pointer().hover(move |st| st.bg(p.hover).text_color(p.text)))
                                .child(icon_slot(img(format!("agents/{}.svg", s.agent.code())).size(z(15.))))
                                .child(div().flex_1().min_w_0().truncate().child(t.title.trim_start_matches("Agent: ").to_string()))
                                .when_some(t.activity.as_ref().filter(|_| r.running), |d, (l, n)| d.child(div().flex_none().text_size(z(11.)).text_color(p.subtle).child(format!("{l} · {n}"))))
                                .when(!r.running && has_steps, |d| d.child(div().flex_none().text_size(z(11.)).text_color(p.subtle).child(t.subagent_steps.len().to_string())))
                                .when(has_steps, |d| d.child(icon(if expanded { ph!("caret-down") } else { ph!("caret-right") }, 11., p.subtle)))
                                .child(dot)
                                .when(has_steps, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        let key = (sid, tid_click.clone());
                                        if !this.panels.sub_detail_open.remove(&key) {
                                            this.panels.sub_detail_open.insert(key);
                                        }
                                        cx.notify();
                                    }))
                                }),
                        );
                        if expanded {
                            block = block.child(
                                v_flex()
                                    .w_full()
                                    .pl(z(24.))
                                    .pr(z(8.))
                                    .pb(z(6.))
                                    .gap(z(3.))
                                    .children(t.subagent_steps.iter().enumerate().map(|(si, st)| {
                                        let st_ic: AnyElement = if !st.done {
                                            crate::spinner::ispinner(eid("isubsp", tid_hash.wrapping_add(si as u64)), 10., p.muted).into_any_element()
                                        } else if st.failed {
                                            icon(ph!("x"), 10., p.red).into_any_element()
                                        } else {
                                            icon(ph!("check"), 10., p.green).into_any_element()
                                        };
                                        h_flex()
                                            .w_full()
                                            .min_w_0()
                                            .gap(z(6.))
                                            .items_center()
                                            .text_size(z(11.5))
                                            .child(st_ic)
                                            .child(div().flex_none().text_color(if st.failed { p.red } else { p.text }).child(st.name.clone()))
                                            .when_some(st.detail.as_ref(), |row, det| {
                                                row.child(div().flex_1().min_w_0().truncate().text_color(p.subtle).child(det.replace(&base_dir, "")))
                                            })
                                    })),
                            );
                        }
                        content.child(block)
                    }
                };
            }
            if total > crate::panels::SUBS_SHOWN {
                let sid = s.id;
                let label = if open { i.t("subagents-less") } else { i.ta("subagents-more", &[("n", hidden.into())]) };
                content = content.child(
                    h_flex()
                        .id(eid("subs-more", sid))
                        .w_full()
                        .h(z(ROW_H))
                        .pl(z(27.))
                        .text_size(z(13.5))
                        .text_color(p.subtle)
                        .cursor_pointer()
                        .hover(move |st| st.text_color(p.text))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.panels.subs_open.remove(&sid) {
                                this.panels.subs_open.insert(sid);
                            }
                            cx.notify();
                        })),
                );
            }
        }
        let busy_plugins = self.plugins.busy_plugins();
        for ((plugin, _), panel) in panels {
            let is_busy = busy_plugins.contains(&plugin);
            content = content.child({
                let action = panel.action.clone();
                let plugin2 = plugin.clone();
                v_flex()
                    .child(div().h(z(1.)).my(z(8.)).bg(p.line))
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("panel-{plugin}")))
                            .px(z(4.))
                            .pt(z(6.))
                            .pb(z(6.))
                            .gap(z(6.))
                            .items_center()
                            .text_size(z(13.))
                            .text_color(p.subtle)
                            .when(action.is_some(), |d| d.cursor_pointer().hover(move |st| st.text_color(p.text)))
                            .child(panel.title.clone())
                            .when(is_busy, |d| d.child(crate::spinner::ispinner(SharedString::from(format!("insp-pl-sp-{plugin}")), 12., p.muted)))
                            .on_click(cx.listener(move |this, _, _, _| {
                                if let Some(a) = &action {
                                    this.plugin_action(&plugin2, a.clone());
                                }
                            })),
                    )
                    .children({
                        let mut rows = vec![];
                        for (n, it) in panel.items.into_iter().enumerate() {
                        let plugin = plugin.clone();
                        let act = it.action.clone();
                        rows.push(h_flex()
                            .id(SharedString::from(format!("panel-{plugin}-{n}")))
                            .h(z(26.))
                            .px(z(4.))
                            .gap(z(8.))
                            .text_size(z(13.))
                            .text_color(p.muted)
                            .when(act.is_some(), |d| d.cursor_pointer().hover(move |st| st.text_color(p.text)))
                            .child(div().size(z(6.)).flex_none().rounded_full().bg(color_of(&p, it.color)))
                            .child(div().truncate().child(it.text))
                            .on_click(cx.listener(move |this, _, _, _| {
                                if let Some(a) = &act {
                                    this.plugin_action(&plugin, a.clone());
                                }
                            })));
                        }
                        rows
                    })
            });
        }
        div()
            .flex_none()
            .h_full()
            .overflow_hidden()
            .flex()
            .justify_end()
            .child(div().id("inspector").h_full().overflow_y_scroll().child(content))
            .with_animation(eid("inspector", self.inspector_anim), Animation::new(Duration::from_millis(240)).with_easing(ease_out_quint()), move |el, v| {
                let t = if open { v } else { 1. - v };
                el.w(w * t).opacity(t)
            })
            .into_any_element()
    }

    // ---- chat ------------------------------------------------------------

    /// Contexto, expanded: what fills the window, by category (Claude's /context).
    fn context_breakdown(&self, s: &Session, p: &Pal) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let Some(c) = &s.t.context else {
            return div().px(z(4.)).pb(z(6.)).text_size(z(13.)).text_color(p.subtle).child(i.t("ctx-after-turn")).into_any_element();
        };
        let max = c.max.max(1) as f64;
        let color = |name: &str| match name {
            "Messages" => p.acc,
            "MCP tools" => gpui::hsla(0.06, 0.75, 0.55, 1.),
            "System tools" => p.green,
            "Skills" => p.amber,
            _ => p.subtle,
        };
        let mut bar = h_flex().w_full().h(z(6.)).rounded_full().bg(p.fill).overflow_hidden();
        for (name, tokens, kind) in &c.categories {
            if kind == "used" && *tokens > 0 {
                bar = bar.child(div().h_full().w(relative((*tokens as f64 / max) as f32)).bg(color(name)));
            }
        }
        let mut rows = v_flex().gap(z(4.)).pt(z(8.));
        for (name, tokens, kind) in &c.categories {
            let pct = if kind == "deferred" { "—".to_string() } else { format!("{:.1}%", *tokens as f64 / max * 100.) };
            rows = rows.child(
                h_flex()
                    .gap(z(8.))
                    .text_size(z(13.))
                    .child(div().size(z(9.)).rounded(z(2.)).flex_none().bg(if kind == "free" { p.fill } else { color(name) }))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.muted).child(i.t_or(&format!("ctx-{}", name.to_lowercase().replace([' ', '(', ')'], "-").trim_end_matches('-')), name)))
                    .child(div().text_color(p.subtle).child(tokens_text(*tokens)))
                    .child(div().w(z(44.)).text_right().text_color(p.subtle).child(pct)),
            );
        }
        v_flex()
            .px(z(4.))
            .pb(z(6.))
            .gap(z(6.))
            .child(h_flex().text_size(z(13.)).child(div().flex_1().text_color(p.text).child(i.ta("ctx-used", &[("pct", format!("{:.0}", c.total as f64 / max * 100.).into())]))).child(div().text_color(p.subtle).child(format!("{} / {}", tokens_text(c.total), tokens_text(c.max)))))
            .child(bar)
            .child(rows)
            .into_any_element()
    }

    /// Conectores, expanded: the agent's MCP servers with their state.
    fn connectors_list(&self, s: &Session, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let i = &self.i18n;
        let p = *p;
        let sid = s.id;
        let servers: Vec<moe_core::McpServer> = if s.t.mcp.is_empty() {
            let mut v: Vec<moe_core::McpServer> = self.plugins.mcp_servers().iter().filter_map(|m| m["name"].as_str()).map(|n| moe_core::McpServer { name: n.into(), status: "pending".into(), error: None }).collect();
            v.push(moe_core::McpServer { name: "moe".into(), status: "pending".into(), error: None });
            v
        } else {
            s.t.mcp.clone()
        };
        let more = self.open.contains(&(sid, MCP_MORE_KEY));
        let n = servers.len();
        let mut list = v_flex().gap(z(2.)).pb(z(4.));
        for m in servers.iter().take(if more { usize::MAX } else { 6 }) {
            // "plugin:linear:linear" → "linear"
            let name = m.name.rsplit(':').next().unwrap_or(&m.name).to_string();
            let (dot, label) = match m.status.as_str() {
                "connected" => (p.green, String::new()),
                "needs-auth" => (p.amber, i.t("mcp-needs-auth")),
                "failed" => (p.red, i.t("mcp-failed")),
                "disabled" => (p.subtle, i.t("mcp-disabled")),
                _ => (p.subtle, i.t("mcp-pending")),
            };
            let err = m.error.clone();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("mcp-{}", m.name)))
                    .h(z(30.))
                    .px(z(4.))
                    .gap(z(10.))
                    .rounded(z(6.))
                    .text_size(z(14.))
                    .child(div().size(z(20.)).rounded(z(5.)).bg(p.fill).flex().items_center().justify_center().text_size(z(11.)).text_color(p.muted).child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .when(!label.is_empty(), |d| d.child(div().text_size(z(12.)).text_color(dot).child(label)))
                    .child(div().size(z(6.)).rounded_full().bg(dot))
                    .when_some(err, |d, e| d.tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(e.clone()).build(window, cx))),
            );
        }
        if n > 6 {
            list = list.child(
                div()
                    .id("mcp-more")
                    .px(z(4.))
                    .py(z(4.))
                    .text_size(z(13.))
                    .text_color(p.subtle)
                    .cursor_pointer()
                    .hover(move |st| st.text_color(p.text))
                    .child(i.t(if more { "show-less" } else { "show-more" }))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(sid, MCP_MORE_KEY, cx))),
            );
        }
        list.into_any_element()
    }
}

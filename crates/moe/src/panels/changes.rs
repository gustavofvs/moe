use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{AnyElement, ClipboardItem, Context, FontWeight, IntoElement, SharedString, div};
use gpui_component::WindowExt as _;
use gpui_component::button::Button;
use gpui_component::input::Textarea;
use gpui_component::text::{TextView, TextViewStyle};
use gpui_component::{Icon, h_flex, v_flex};

use crate::app::Moe;
use crate::ph;
use crate::theme::{Pal, z};
use super::*;
use super::diff;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct GitStatusInfo {
    pub branch: String,
    pub has_upstream: bool,
    pub ahead: u64,
    pub behind: u64,
    pub remote_url: Option<String>,
    pub staged: HashSet<String>,
    pub untracked: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrCli {
    GitHub,
    GitLab,
}

fn git_out(cwd: &Path, args: &[&str]) -> String {
    std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

fn run_cmd(cwd: &Path, bin: &str, args: &[String]) -> Result<String, String> {
    let resolved = moe_acp::which(bin).unwrap_or_else(|| std::path::PathBuf::from(bin));
    let out = std::process::Command::new(resolved)
        .args(args)
        .current_dir(cwd)
        .env("PATH", moe_acp::search_path())
        .output()
        .map_err(|e| format!("{bin}: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(if stdout.is_empty() { stderr } else { stdout })
    } else {
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

/// `git diff --numstat` lines as (file, added, removed); binary files ("-") count 0.
fn parse_numstat(out: &str) -> Vec<(String, u64, u64)> {
    out.lines()
        .filter_map(|l| {
            let mut it = l.split('\t');
            let (a, r, f) = (it.next()?, it.next()?, it.next()?);
            Some((f.to_string(), a.parse().unwrap_or(0), r.parse().unwrap_or(0)))
        })
        .collect()
}

/// Parses `git status --porcelain=v1 --branch` into branch, upstream, ahead/behind, staged set,
/// and untracked files.
pub(super) fn parse_branch_status(out: &str) -> (String, bool, u64, u64, HashSet<String>, Vec<String>) {
    let (mut branch, mut has_upstream, mut ahead, mut behind) = (String::new(), false, 0, 0);
    let (mut staged, mut untracked) = (HashSet::new(), Vec::new());
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            let head = rest.split(" [").next().unwrap_or(rest);
            if let Some((local, _)) = head.split_once("...") {
                branch = local.trim().to_string();
                has_upstream = true;
            } else {
                branch = head.trim_start_matches("No commits yet on ").trim().to_string();
            }
            if let Some(bracket) = rest.split_once(" [").map(|(_, b)| b.trim_end_matches(']')) {
                for part in bracket.split(',') {
                    let part = part.trim();
                    if let Some(n) = part.strip_prefix("ahead ") {
                        ahead = n.trim().parse().unwrap_or(0);
                    } else if let Some(n) = part.strip_prefix("behind ") {
                        behind = n.trim().parse().unwrap_or(0);
                    }
                }
            }
            continue;
        }
        if line.len() < 4 {
            continue;
        }
        let bytes = line.as_bytes();
        let (x, y) = (bytes[0] as char, bytes[1] as char);
        let raw_path = line[3..].trim();
        let path = raw_path.rsplit_once(" -> ").map_or(raw_path, |(_, to)| to).trim_matches('"').to_string();
        if x == '?' && y == '?' {
            untracked.push(path);
        } else if x != ' ' {
            staged.insert(path);
        }
    }
    (branch, has_upstream, ahead, behind, staged, untracked)
}

pub(super) fn is_base_branch(branch: &str, configured_base: Option<&str>) -> bool {
    if configured_base.is_some_and(|b| b == branch) {
        return true;
    }
    matches!(branch, "main" | "master" | "develop")
}

pub(super) fn pr_cli_for_remote(remote_url: &str) -> Option<PrCli> {
    let lower = remote_url.to_ascii_lowercase();
    if lower.contains("gitlab") {
        Some(PrCli::GitLab)
    } else if lower.contains("github") {
        Some(PrCli::GitHub)
    } else {
        None
    }
}

pub(super) fn commit_args(message: &str) -> Vec<String> {
    vec!["commit".into(), "-m".into(), message.to_string()]
}

/// Never force-pushes.
pub(super) fn push_args(branch: &str, has_upstream: bool) -> Vec<String> {
    if has_upstream {
        vec!["push".into()]
    } else {
        vec!["push".into(), "-u".into(), "origin".into(), branch.to_string()]
    }
}

pub(super) fn pr_command(remote_url: &str) -> Option<(&'static str, Vec<String>)> {
    match pr_cli_for_remote(remote_url)? {
        PrCli::GitHub => Some(("gh", vec!["pr".into(), "create".into(), "--fill".into(), "--web".into()])),
        PrCli::GitLab => Some(("glab", vec!["mr".into(), "create".into(), "--fill".into(), "--web".into()])),
    }
}

fn fetch_git_status(cwd: &Path) -> GitStatusInfo {
    let status = git_out(cwd, &["status", "--porcelain=v1", "--branch"]);
    let (branch, has_upstream, ahead, behind, staged, untracked) = parse_branch_status(&status);
    let remote = git_out(cwd, &["remote", "get-url", "origin"]);
    let remote_url = (!remote.trim().is_empty()).then(|| remote.trim().to_string());
    GitStatusInfo { branch, has_upstream, ahead, behind, remote_url, staged, untracked }
}

fn fence_diff(text: &str) -> String {
    let run = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let f = "`".repeat((run + 1).max(3));
    format!("{f}diff\n{text}\n{f}")
}

impl Moe {
    // ---- Alterações ----------------------------------------------------------------------

    fn trigger_changes_refresh(&mut self) {
        self.panels.changes = None;
    }

    fn run_git_action(&mut self, cwd: std::path::PathBuf, bin: &'static str, args: Vec<String>, ok_msg: String, clear_commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.git_action_busy {
            return;
        }
        self.panels.git_action_busy = true;
        self.panels.git_action_msg = None;
        self.panels.confirm_base_commit = false;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx.background_executor().spawn(async move { run_cmd(&cwd, bin, &args) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.panels.git_action_busy = false;
                match res {
                    Ok(out) => {
                        let msg = if out.is_empty() { ok_msg } else { out.lines().next().unwrap_or(&ok_msg).to_string() };
                        this.panels.git_action_msg = Some((false, msg));
                        if clear_commit {
                            this.panels.commit_input.update(cx, |s, cx| {
                                s.set_value(String::new(), window, cx);
                            });
                        }
                        this.trigger_changes_refresh();
                    }
                    Err(e) => {
                        this.panels.git_action_msg = Some((true, e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn changes_panel(&mut self, sid: u64, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let cwd = self.sessions.iter().find(|s| s.id == sid).map_or_else(|| self.cwd.clone(), |s| s.cwd.clone());
        let scope = (sid, cwd.clone());
        if self.panels.changes_scope.as_ref() != Some(&scope) {
            self.panels.changes_scope = Some(scope);
            self.panels.changes = None;
            self.panels.git_info = None;
            self.panels.change_open = None;
            self.panels.comment_edit = None;
            self.panels.git_action_msg = None;
            self.panels.confirm_base_commit = false;
        }
        let open = self.panels.change_open.clone();
        // git runs in the background (never in render): on the 3 s staleness check, and when the open file changes.
        let stale = self.panels.changes.as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(3));
        let need_diff = open.as_ref().is_some_and(|f| self.panels.change_diff.as_ref().is_none_or(|(d, _)| d != f));
        if (stale || need_diff) && !self.panels.changes_busy {
            self.panels.changes_busy = true;
            let (scope, file) = ((sid, cwd.clone()), open.clone());
            let cwd = cwd.clone();
            cx.spawn(async move |this, cx| {
                let (files, info, diff) = cx
                    .background_executor()
                    .spawn(async move {
                        let mut files = parse_numstat(&git_out(&cwd, &["diff", "--numstat", "HEAD"]));
                        let info = fetch_git_status(&cwd);
                        for u in &info.untracked {
                            if !files.iter().any(|(f, _, _)| f == u) {
                                files.push((u.clone(), 0, 0));
                            }
                        }
                        let diff = file.map(|f| {
                            let text = git_out(&cwd, &["diff", "HEAD", "--", &f]);
                            (f, text)
                        });
                        (files, info, diff)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.panels.changes_busy = false;
                    // The panel moved to another session or folder meanwhile: drop the stale answer.
                    if this.panels.changes_scope.as_ref() == Some(&scope) {
                        this.panels.changes = Some((Instant::now(), files));
                        this.panels.git_info = Some(info);
                        this.panels.change_diff = diff;
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        let loaded = self.panels.changes.is_some();
        let files = self.panels.changes.as_ref().map(|(_, f)| f.clone()).unwrap_or_default();
        let info = self.panels.git_info.clone().unwrap_or_default();
        let busy = self.panels.git_action_busy;
        let project_root = self.project_of(sid).unwrap_or_else(|| cwd.clone());
        let configured_base = crate::orchestra::base_branch(&project_root);
        let on_base = !info.branch.is_empty() && is_base_branch(&info.branch, configured_base.as_deref());

        // ---- Branch + Push + PR/MR header -----------------------------------------
        let pr_cli = info.remote_url.as_deref().and_then(pr_cli_for_remote);
        let pr_label = match pr_cli {
            Some(PrCli::GitLab) => self.i18n.t("changes-open-mr"),
            _ => self.i18n.t("changes-open-pr"),
        };
        let push_label = self.i18n.t("changes-push");
        let pushed_msg = self.i18n.t("changes-pushed");
        let pr_opened_msg = self.i18n.t("changes-pr-opened");
        let (cwd_push, cwd_pr) = (cwd.clone(), cwd.clone());
        let (br_push, up_push) = (info.branch.clone(), info.has_upstream);
        let remote_for_pr = info.remote_url.clone();

        let has_changes = !files.is_empty();
        let blast_busy = self.panels.blast_busy;
        let cwd_blast = cwd.clone();
        let files_blast = files.clone();
        let blast_label = self.i18n.t("br-btn");
        let header = h_flex()
            .w_full()
            .px(z(8.))
            .pt(z(8.))
            .pb(z(4.))
            .gap(z(6.))
            .items_center()
            .flex_wrap()
            .when(!info.branch.is_empty(), |d| {
                d.child(
                    h_flex()
                        .gap(z(4.))
                        .px(z(7.))
                        .py(z(2.))
                        .rounded(z(6.))
                        .bg(p.fill)
                        .items_center()
                        .text_size(z(12.))
                        .text_color(p.text)
                        .child(crate::view::icon(ph!("git-branch"), 12., p.subtle))
                        .child(info.branch.clone())
                        .when(info.ahead > 0, |d| d.child(div().text_color(p.green).child(format!("↑{}", info.ahead))))
                        .when(info.behind > 0, |d| d.child(div().text_color(p.amber).child(format!("↓{}", info.behind)))),
                )
            })
            .child(div().flex_1())
            .when(self.feat_blast_radius && has_changes, |d| {
                d.child(
                    Button::new("chg-blast")
                        .outline()
                        .xsmall()
                        .icon(gpui_component::Icon::empty().path(ph!("tree-structure")))
                        .label(blast_label)
                        .disabled(blast_busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_blast_radius(cwd_blast.clone(), files_blast.clone(), window, cx);
                        })),
                )
            })
            .child(
                Button::new("chg-push")
                    .outline()
                    .xsmall()
                    .label(push_label)
                    .disabled(busy || info.branch.is_empty())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let args = push_args(&br_push, up_push);
                        this.run_git_action(cwd_push.clone(), "git", args, pushed_msg.clone(), false, window, cx);
                    })),
            )
            .when(pr_cli.is_some(), |d| {
                d.child(
                    Button::new("chg-pr")
                        .outline()
                        .xsmall()
                        .label(pr_label.clone())
                        .disabled(busy || info.branch.is_empty())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(url) = &remote_for_pr
                                && let Some((bin, args)) = pr_command(url)
                            {
                                this.run_git_action(cwd_pr.clone(), bin, args, pr_opened_msg.clone(), false, window, cx);
                            }
                        })),
                )
            });

        // ---- Commit box (message + Suggest + Commit + base-branch warning) --------
        let commit_box = (!files.is_empty()).then(|| {
            let (commit_l, suggest_l, stage_all_l, unstage_all_l) = (
                self.i18n.t("changes-commit"),
                self.i18n.t("changes-commit-suggest"),
                self.i18n.t("changes-stage-all"),
                self.i18n.t("changes-unstage-all"),
            );
            let (stage_needed, msg_needed, committed_msg) = (
                self.i18n.t("changes-stage-needed"),
                self.i18n.t("changes-msg-needed"),
                self.i18n.t("changes-committed"),
            );
            let base_warn = self.i18n.ta("changes-base-warn", &[("branch", info.branch.clone().into())]);
            let all_staged = !files.is_empty() && files.iter().all(|(f, _, _)| info.staged.contains(f));
            let has_staged = !info.staged.is_empty();
            let (cwd_commit, cwd_stage) = (cwd.clone(), cwd.clone());
            let mut box_el = v_flex()
                .px(z(8.))
                .py(z(4.))
                .gap(z(6.))
                .child(
                    div()
                        .rounded(z(8.))
                        .border_1()
                        .border_color(p.border)
                        .bg(p.card)
                        .px(z(8.))
                        .py(z(4.))
                        .text_size(z(12.5))
                        .child(Textarea::new(&self.panels.commit_input).appearance(false)),
                )
                .child(
                    h_flex()
                        .gap(z(6.))
                        .items_center()
                        .child(
                            Button::new("chg-commit")
                                .primary()
                                .xsmall()
                                .label(commit_l)
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if !has_staged {
                                        this.panels.git_action_msg = Some((true, stage_needed.clone()));
                                        cx.notify();
                                        return;
                                    }
                                    let msg = this.panels.commit_input.read(cx).value().trim().to_string();
                                    if msg.is_empty() {
                                        this.panels.git_action_msg = Some((true, msg_needed.clone()));
                                        cx.notify();
                                        return;
                                    }
                                    if on_base && !this.panels.confirm_base_commit {
                                        this.panels.confirm_base_commit = true;
                                        this.panels.git_action_msg = Some((true, base_warn.clone()));
                                        cx.notify();
                                        return;
                                    }
                                    this.run_git_action(cwd_commit.clone(), "git", commit_args(&msg), committed_msg.clone(), true, window, cx);
                                })),
                        )
                        .child(
                            Button::new("chg-suggest")
                                .ghost()
                                .xsmall()
                                .label(suggest_l)
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send_review(
                                        sid,
                                        "Suggest a concise, clear git commit message (one subject line, optional short body) for the current changes in this repository. Reply with only the commit message.".into(),
                                        cx,
                                    );
                                })),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("chg-stage-toggle")
                                .ghost()
                                .xsmall()
                                .label(if all_staged { unstage_all_l } else { stage_all_l })
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let args: Vec<String> = if all_staged {
                                        vec!["reset".into(), "HEAD".into()]
                                    } else {
                                        vec!["add".into(), "-A".into()]
                                    };
                                    this.run_git_action(cwd_stage.clone(), "git", args, String::new(), false, window, cx);
                                })),
                        ),
                );
            if let Some((is_err, msg)) = &self.panels.git_action_msg {
                box_el = box_el.child(
                    div()
                        .px(z(8.))
                        .py(z(4.))
                        .rounded(z(6.))
                        .bg(if *is_err { p.red.opacity(0.1) } else { p.green.opacity(0.1) })
                        .text_size(z(11.5))
                        .text_color(if *is_err { p.red } else { p.green })
                        .child(msg.clone()),
                );
            }
            box_el
        });

        let status_banner = (files.is_empty())
            .then(|| self.panels.git_action_msg.clone())
            .flatten()
            .map(|(is_err, msg)| {
                div()
                    .mx(z(8.))
                    .px(z(8.))
                    .py(z(4.))
                    .rounded(z(6.))
                    .bg(if is_err { p.red.opacity(0.1) } else { p.green.opacity(0.1) })
                    .text_size(z(11.5))
                    .text_color(if is_err { p.red } else { p.green })
                    .child(msg)
            });

        // ---- File list with stage checkboxes --------------------------------------
        let mut list = v_flex().gap(z(2.)).p(z(8.));
        if loaded && files.is_empty() {
            list = list.child(div().p(z(12.)).text_size(z(13.)).text_color(p.subtle).child(self.i18n.t("changes-none")));
        }
        for (f, a, r) in &files {
            let fp = f.clone();
            let fp_stage = f.clone();
            let cwd_file = cwd.clone();
            let on = open.as_deref() == Some(f.as_str());
            let is_staged = info.staged.contains(f);
            let is_untracked = info.untracked.contains(f);
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("chg-{f}")))
                    .h(z(30.))
                    .px(z(8.))
                    .gap(z(8.))
                    .rounded(z(6.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.sel))
                    .hover(move |st| st.bg(p.hover))
                    .text_size(z(13.))
                    .child(
                        div()
                            .id(SharedString::from(format!("chg-stg-{f}")))
                            .size(z(15.))
                            .flex_none()
                            .rounded(z(4.))
                            .border_1()
                            .border_color(if is_staged { p.acc } else { p.border })
                            .when(is_staged, |d| d.bg(p.acc))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(is_staged, |d| d.child(crate::view::icon(ph!("check"), 10., gpui::white())))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let args: Vec<String> = if is_staged {
                                    vec!["restore".into(), "--staged".into(), "--".into(), fp_stage.clone()]
                                } else {
                                    vec!["add".into(), "--".into(), fp_stage.clone()]
                                };
                                this.run_git_action(cwd_file.clone(), "git", args, String::new(), false, window, cx);
                            })),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(f.clone()))
                    .when(is_untracked, |d| d.child(div().text_size(z(11.)).text_color(p.amber).child("U")))
                    .when(!is_untracked, |d| {
                        d.child(div().text_color(p.green).child(format!("+{a}")))
                            .child(div().text_color(p.red).child(format!("−{r}")))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.panels.change_open = if this.panels.change_open.as_deref() == Some(fp.as_str()) { None } else { Some(fp.clone()) };
                        cx.notify();
                    })),
            );
        }

        let diff_el = open.and_then(|f| {
            let (_, out) = self.panels.change_diff.as_ref().filter(|(d, _)| *d == f)?;
            let raw = out.clone();
            let select_mode = self.panels.diff_select_mode;
            let copy_l = self.i18n.t("changes-copy-diff");
            let mode_l = self.i18n.t(if select_mode { "changes-comment-mode" } else { "changes-select-text" });
            let raw_copy = raw.clone();
            let toolbar = h_flex()
                .px(z(10.))
                .pb(z(4.))
                .gap(z(6.))
                .items_center()
                .child(div().flex_1().min_w_0().truncate().text_size(z(11.5)).text_color(p.subtle).child(f.clone()))
                .child(
                    Button::new("chg-diff-mode")
                        .ghost()
                        .xsmall()
                        .label(mode_l)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.panels.diff_select_mode = !this.panels.diff_select_mode;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("chg-diff-copy")
                        .ghost()
                        .xsmall()
                        .icon(Icon::empty().path(ph!("copy-simple")))
                        .label(copy_l)
                        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(raw_copy.clone()))),
                );
            let body = if select_mode {
                let block = gpui::StyleRefinement::default().rounded(z(8.));
                div()
                    .px(z(8.))
                    .pb(z(12.))
                    .child(
                        TextView::markdown(SharedString::from(format!("chg-sel-{sid}-{f}")), fence_diff(&raw))
                            .style(TextViewStyle::default().code_block(block))
                            .selectable(true),
                    )
                    .into_any_element()
            } else {
                self.diff_lines(sid, &f, diff::parse(&raw), &p, cx)
            };
            Some(v_flex().w_full().child(toolbar).child(body).into_any_element())
        });

        let pending = self.panels.comments.get(&sid).map_or(0, Vec::len);
        let send = (pending > 0).then(|| {
            let label = self.i18n.ta("changes-send-review", &[("n", pending.into())]);
            div().px(z(8.)).pt(z(8.)).child(Button::new("chg-send-review").small().primary().label(label).on_click(cx.listener(move |this, _, _, cx| {
                let comments = this.panels.comments.remove(&sid).unwrap_or_default();
                this.panels.comment_edit = None;
                if !comments.is_empty() {
                    tracing::info!(sid, n = comments.len(), "send review comments");
                    this.send_review(sid, diff::review_prompt(&comments), cx);
                }
                cx.notify();
            })))
        });
        div()
            .id("changes")
            .size_full()
            .overflow_y_scroll()
            .child(header)
            .children(commit_box)
            .children(status_banner)
            .children(send)
            .child(list)
            .when_some(diff_el, gpui::ParentElement::child)
            .into_any_element()
    }

    /// The open file's diff, one row per line: "+" on hover, pending comments under their lines.
    fn diff_lines(&mut self, sid: u64, file: &str, lines: Vec<diff::DLine>, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let mono = cx.theme().mono_font_family.clone();
        let mut col = v_flex().px(z(12.)).pb(z(12.)).text_size(z(12.)).font_family(mono).bg(p.code_bg).rounded(z(8.)).py(z(6.));
        for (i, l) in lines.into_iter().enumerate() {
            let color = match l.kind {
                diff::Kind::Add => p.green,
                diff::Kind::Del => p.red,
                diff::Kind::Hunk => p.subtle,
                _ => p.muted,
            };
            let gid = SharedString::from(format!("chg-line-{i}"));
            let mut row = h_flex().id(gid.clone()).group(gid.clone()).items_start().gap(z(4.)).child(
                div().w(z(18.)).flex_none().when(l.commentable(), |d| {
                    let (file, l, tip) = (file.to_string(), l.clone(), self.i18n.t("changes-comment"));
                    let existing = self.panels.comments.get(&sid).and_then(|v| v.iter().find(|c| c.at(&file, &l)).cloned());
                    d.child(
                        div().id(SharedString::from(format!("chg-add-{i}"))).invisible().group_hover(gid.clone(), gpui::Styled::visible).cursor_pointer().text_color(p.acc).tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)).child("+").on_click(cx.listener(move |this, _, window, cx| {
                            let c = existing.clone().unwrap_or_else(|| diff::Comment { file: file.clone(), kind: l.kind, no: l.no, line: l.text.clone(), body: String::new() });
                            let ph = this.i18n.t("changes-comment-placeholder");
                            this.panels.comment_input.update(cx, |s, cx| {
                                s.set_placeholder(ph, window, cx);
                                s.set_value(c.body.clone(), window, cx);
                                s.focus(window, cx);
                            });
                            this.panels.comment_edit = Some(c);
                            cx.notify();
                        })),
                    )
                }),
            );
            row = row.child(div().flex_1().min_w_0().text_color(color).child(if l.text.is_empty() { " ".to_string() } else { l.text.clone() }));
            col = col.child(row);
            if !l.commentable() {
                continue;
            }
            let mine = |c: &diff::Comment| c.at(file, &l);
            if self.panels.comment_edit.as_ref().is_some_and(mine) {
                col = col.child(self.comment_editor(sid, &p, cx));
            } else if let Some(c) = self.panels.comments.get(&sid).and_then(|v| v.iter().find(|c| mine(c))).cloned() {
                col = col.child(self.comment_marker(sid, i, c, &p, cx));
            }
        }
        col.into_any_element()
    }

    fn comment_editor(&self, sid: u64, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let (save_t, cancel_t) = (self.i18n.t("changes-comment-save"), self.i18n.t("changes-comment-cancel"));
        v_flex()
            .ml(z(22.))
            .my(z(4.))
            .gap(z(6.))
            .child(div().rounded(z(8.)).border_1().border_color(p.border).bg(p.card).px(z(8.)).py(z(4.)).child(Textarea::new(&self.panels.comment_input).appearance(false)))
            .child(
                h_flex()
                    .gap(z(6.))
                    .child(Button::new("chg-comment-save").small().primary().label(save_t).on_click(cx.listener(move |this, _, _, cx| {
                        let body = this.panels.comment_input.read(cx).value().trim().to_string();
                        if let Some(mut c) = this.panels.comment_edit.take() {
                            let v = this.panels.comments.entry(sid).or_default();
                            v.retain(|o| !(o.file == c.file && o.kind == c.kind && o.no == c.no));
                            if !body.is_empty() {
                                c.body = body;
                                v.push(c);
                                v.sort_by(|a, b| (&a.file, a.no, a.kind as u8).cmp(&(&b.file, b.no, b.kind as u8)));
                            }
                        }
                        cx.notify();
                    })))
                    .child(Button::new("chg-comment-cancel").small().outline().label(cancel_t).on_click(cx.listener(|this, _, _, cx| {
                        this.panels.comment_edit = None;
                        cx.notify();
                    }))),
            )
            .into_any_element()
    }

    fn comment_marker(&self, sid: u64, i: usize, c: diff::Comment, p: &Pal, cx: &mut Context<Self>) -> AnyElement {
        let (edit, key) = (c.clone(), c.clone());
        h_flex()
            .ml(z(22.))
            .my(z(2.))
            .px(z(8.))
            .py(z(4.))
            .gap(z(8.))
            .rounded(z(6.))
            .border_l_2()
            .border_color(p.acc)
            .bg(p.hover)
            .font_family(cx.theme().font_family.clone())
            .child(
                div()
                    .id(SharedString::from(format!("chg-cm-{i}")))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .child(c.body)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.panels.comment_input.update(cx, |s, cx| {
                            s.set_value(edit.body.clone(), window, cx);
                            s.focus(window, cx);
                        });
                        this.panels.comment_edit = Some(edit.clone());
                        cx.notify();
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("chg-rm-{i}"))).ghost().xsmall().label("×").tooltip(self.i18n.t("changes-comment-remove")).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(v) = this.panels.comments.get_mut(&sid) {
                        v.retain(|o| !(o.file == key.file && o.kind == key.kind && o.no == key.no));
                    }
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    pub fn open_blast_radius(&mut self, cwd: PathBuf, files: Vec<(String, u64, u64)>, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.blast_busy {
            return;
        }
        self.panels.blast_busy = true;
        let wh = window.window_handle();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move {
                    let diff = git_out(&cwd, &["diff", "HEAD"]);
                    moe_core::blast_radius::analyze_blast_radius(&cwd, &files, &diff)
                })
                .await;
            let _ = wh.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.panels.blast_busy = false;
                    this.render_blast_radius_dialog(report, window, cx);
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn render_blast_radius_dialog(&mut self, report: moe_core::blast_radius::BlastReport, window: &mut Window, cx: &mut Context<Self>) {
        use moe_core::blast_radius::{RiskFlag, RiskLevel};

        let i = &self.i18n;
        let title = i.t("br-title");
        let risk_label = match report.risk_level {
            RiskLevel::Low => i.t("br-risk-low"),
            RiskLevel::Medium => i.t("br-risk-med"),
            RiskLevel::High => i.t("br-risk-high"),
        };
        let callers_label = i.ta("br-callers", &[("n", (report.total_callers as u64).into())]);
        let no_callers_lbl = i.t("br-no-callers");
        let audit_lbl = i.t("br-audit");
        let cancel_lbl = i.t("proj-cancel");
        let flag_labels: Vec<(RiskFlag, String)> = [
            (RiskFlag::DependencyChanged, i.t("br-flag-dep")),
            (RiskFlag::MigrationOrSchema, i.t("br-flag-schema")),
            (RiskFlag::AuthOrSecurity, i.t("br-flag-auth")),
            (RiskFlag::EnvOrConfig, i.t("br-flag-env")),
            (RiskFlag::TestsWeakened, i.t("br-flag-tests")),
        ]
        .into_iter()
        .collect();
        let entity = cx.entity();
        crate::view::open_dialog(window, cx, title, 780., move |_, cx| {
            let p = Pal::of(cx);
            let mono = cx.theme().mono_font_family.clone();
            let (risk_bg, risk_fg) = match report.risk_level {
                RiskLevel::Low => (p.green.opacity(if p.dark { 0.16 } else { 0.12 }), p.green),
                RiskLevel::Medium => (p.amber.opacity(if p.dark { 0.16 } else { 0.12 }), p.amber),
                RiskLevel::High => (p.red.opacity(if p.dark { 0.16 } else { 0.12 }), p.red),
            };
            let flag_name = |f: RiskFlag| -> String {
                flag_labels.iter().find(|(k, _)| *k == f).map(|(_, s)| s.clone()).unwrap_or_default()
            };
            let e_audit = entity.clone();
            let audit_prompt = report.audit_prompt();
            v_flex()
                .gap(z(12.))
                .child(
                    h_flex()
                        .w_full()
                        .gap(z(8.))
                        .flex_wrap()
                        .items_center()
                        .child(
                            div()
                                .px(z(8.))
                                .py(z(3.))
                                .rounded_full()
                                .bg(risk_bg)
                                .text_size(z(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(risk_fg)
                                .child(risk_label.clone()),
                        )
                        .child(div().text_size(z(12.5)).text_color(p.muted).child(callers_label.clone()))
                        .children(report.summary_flags.iter().map(|&rf| {
                            div()
                                .px(z(7.))
                                .py(z(2.))
                                .rounded(z(6.))
                                .border_1()
                                .border_color(p.line)
                                .bg(p.chrome)
                                .text_size(z(11.))
                                .text_color(p.text)
                                .child(flag_name(rf))
                        })),
                )
                .child(
                    div()
                        .id("br-node-list")
                        .max_h(z(420.))
                        .overflow_y_scroll()
                        .child(
                            v_flex().gap(z(8.)).children(report.nodes.iter().enumerate().map(|(idx, node)| {
                                let path_pick = node.path.clone();
                                let e_pick = entity.clone();
                                let syms_text = if node.symbols.is_empty() {
                                    String::new()
                                } else {
                                    format!(" · {}", node.symbols.join(", "))
                                };
                                v_flex()
                                    .id(("br-node", idx))
                                    .w_full()
                                    .p(z(10.))
                                    .gap(z(6.))
                                    .rounded(z(8.))
                                    .bg(p.chrome)
                                    .border_1()
                                    .border_color(p.line)
                                    .cursor_pointer()
                                    .hover(move |st| st.border_color(p.acc.opacity(0.5)))
                                    .on_click(move |_, window, cx| {
                                        let fp = path_pick.clone();
                                        window.close_dialog(cx);
                                        e_pick.update(cx, |m, cx| {
                                            m.panels.change_open = Some(fp);
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap(z(6.))
                                            .items_center()
                                            .child(div().font_family(mono.clone()).text_size(z(12.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(format!("{}{}", node.path, syms_text)))
                                            .child(div().flex_1())
                                            .child(div().font_family(mono.clone()).text_size(z(11.)).text_color(p.green).child(format!("+{}", node.added)))
                                            .child(div().font_family(mono.clone()).text_size(z(11.)).text_color(p.red).child(format!("-{}", node.removed))),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(z(6.))
                                            .flex_wrap()
                                            .items_center()
                                            .children(node.risks.iter().map(|&rf| {
                                                div()
                                                    .px(z(6.))
                                                    .py(z(1.))
                                                    .rounded_full()
                                                    .bg(p.red.opacity(if p.dark { 0.16 } else { 0.10 }))
                                                    .text_size(z(10.5))
                                                    .text_color(p.red)
                                                    .child(flag_name(rf))
                                            }))
                                            .when(node.callers.is_empty(), |d| {
                                                d.child(div().text_size(z(11.)).text_color(p.subtle).child(no_callers_lbl.clone()))
                                            })
                                            .children(node.callers.iter().map(|c| {
                                                div()
                                                    .px(z(6.))
                                                    .py(z(1.))
                                                    .rounded(z(5.))
                                                    .bg(p.fill)
                                                    .font_family(mono.clone())
                                                    .text_size(z(10.5))
                                                    .text_color(p.muted)
                                                    .child(format!("← {c}"))
                                            })),
                                    )
                            })),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap(z(8.))
                        .child(
                            Button::new("br-close")
                                .outline()
                                .small()
                                .label(cancel_lbl.clone())
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("br-audit")
                                .primary()
                                .small()
                                .icon(Icon::empty().path(ph!("shield")))
                                .label(audit_lbl.clone())
                                .on_click(move |_, window, cx| {
                                    let prompt = audit_prompt.clone();
                                    window.close_dialog(cx);
                                    e_audit.update(cx, |m, cx| {
                                        m.composer.update(cx, |st, cx| {
                                            st.set_value(prompt, window, cx);
                                            st.focus(window, cx);
                                        });
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                .into_any_element()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numstat_parses_counts_and_binaries() {
        assert_eq!(parse_numstat("3\t1\ta.rs\n-\t-\timg.png\nbad\n"), vec![("a.rs".into(), 3, 1), ("img.png".into(), 0, 0)]);
    }

    #[test]
    fn branch_status_parses_ahead_behind_staged_and_untracked() {
        let out = "## feat/x...origin/feat/x [ahead 2, behind 1]\nM  src/a.rs\n M src/b.rs\nA  src/c.rs\n?? notes.md\n";
        let (br, up, ahead, behind, staged, untracked) = parse_branch_status(out);
        assert_eq!((br.as_str(), up, ahead, behind), ("feat/x", true, 2, 1));
        assert!(staged.contains("src/a.rs") && staged.contains("src/c.rs") && !staged.contains("src/b.rs"));
        assert_eq!(untracked, vec!["notes.md"]);
    }

    #[test]
    fn git_and_pr_commands_never_force_push_and_match_remote() {
        assert_eq!(commit_args("feat: x"), vec!["commit", "-m", "feat: x"]);
        let p1 = push_args("feat/x", true);
        let p2 = push_args("feat/x", false);
        assert_eq!(p1, vec!["push"]);
        assert_eq!(p2, vec!["push", "-u", "origin", "feat/x"]);
        assert!(!p1.iter().any(|a| a.contains("force") || a == "-f"));
        assert!(!p2.iter().any(|a| a.contains("force") || a == "-f"));

        assert_eq!(pr_command("git@github.com:org/repo.git").map(|(b, _)| b), Some("gh"));
        assert_eq!(pr_command("https://gitlab.example.com/org/repo.git").map(|(b, _)| b), Some("glab"));
        assert_eq!(pr_command("https://git.internal.local/repo.git"), None);

        assert!(is_base_branch("main", None));
        assert!(is_base_branch("develop", None));
        assert!(is_base_branch("trunk", Some("trunk")));
        assert!(!is_base_branch("feat/abc", Some("develop")));
    }
}

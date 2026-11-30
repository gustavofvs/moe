use std::path::PathBuf;

use gpui::{Context, Window};

use super::*;

/// A project's icon as a local file (blocking).
fn resolve_icon(project: &std::path::Path) -> Option<PathBuf> {
    match moe_core::discover_icon(project)? {
        moe_core::ProjectIcon::File(f) => Some(f),
        moe_core::ProjectIcon::Remote(url) => {
            let dir = moe_db::cache_dir().join("icons");
            let name = format!("{:016x}.png", url.bytes().fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b))));
            let file = dir.join(name);
            if file.is_file() {
                return Some(file);
            }
            std::fs::create_dir_all(&dir).ok()?;
            #[cfg(unix)]
            let curl = "curl";
            #[cfg(windows)]
            let curl = "curl.exe";
            let mut cmd = std::process::Command::new(curl);
            cmd.args(["-fsSL", "--max-time", "10", "-o"]).arg(&file).arg(&url);
            crate::platform::configure_background_command(&mut cmd);
            let ok = cmd.status().is_ok_and(|s| s.success());
            if !ok {
                tracing::debug!(%url, "project avatar not downloaded");
                let _ = std::fs::remove_file(&file);
            }
            ok.then_some(file)
        }
    }
}

/// Local branches of a repo, current first.
pub fn local_branches(dir: &std::path::Path) -> Vec<(String, bool)> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["branch", "--format=%(HEAD)%(refname:short)", "--sort=-committerdate"]).output();
    let Ok(o) = out else { return vec![] };
    let mut v: Vec<(String, bool)> = String::from_utf8_lossy(&o.stdout).lines().map(|l| (l.trim_start_matches(['*', ' ']).to_string(), l.starts_with('*'))).filter(|(b, _)| !b.is_empty()).collect();
    v.sort_by_key(|(_, cur)| !cur);
    v
}

pub(super) fn git_changes(dir: &std::path::Path) -> Option<(u64, u64, usize)> {
    let run = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(dir).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let numstat = run(&["diff", "--numstat", "HEAD"]).or_else(|| run(&["diff", "--numstat"]))?;
    let (mut add, mut del, mut files) = (0, 0, 0);
    for l in numstat.lines() {
        let mut it = l.split('\t');
        add += it.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        del += it.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        files += 1;
    }
    // New files: count their lines, capped so a huge untracked tree stays cheap.
    for f in run(&["ls-files", "--others", "--exclude-standard"]).unwrap_or_default().lines().take(2000) {
        files += 1;
        if let Ok(meta) = std::fs::metadata(dir.join(f))
            && meta.len() < 2_000_000
            && let Ok(text) = std::fs::read_to_string(dir.join(f))
        {
            add += text.lines().count() as u64;
        }
    }
    Some((add, del, files))
}

/// `git worktree list --porcelain`, minus the main checkout.
fn list_worktrees(project: &std::path::Path) -> Vec<Worktree> {
    let Ok(out) = std::process::Command::new("git").args(["worktree", "list", "--porcelain"]).current_dir(project).output() else { return vec![] };
    if !out.status.success() {
        return vec![];
    }
    parse_worktrees(&String::from_utf8_lossy(&out.stdout), project)
}

fn parse_worktrees(text: &str, project: &std::path::Path) -> Vec<Worktree> {
    let mut v = vec![];
    for block in text.split("\n\n") {
        let path = block.lines().find_map(|l| l.strip_prefix("worktree ")).map(PathBuf::from);
        let branch = block.lines().find_map(|l| l.strip_prefix("branch refs/heads/")).map(str::to_string).or_else(|| block.lines().any(|l| l == "detached").then(|| "detached".into()));
        if let (Some(path), Some(branch)) = (path, branch)
            && path != project
            // Same folder through a symlink (/tmp vs /private/tmp) is still the main checkout.
            && !matches!((std::fs::canonicalize(&path), std::fs::canonicalize(project)), (Ok(a), Ok(b)) if a == b)
        {
            v.push(Worktree { path, branch });
        }
    }
    v
}

impl Moe {
    /// Adds a project folder (no-op when known, or a worker's worktree), remembers it, and finds
    /// its icon and worktrees right away (startup only does that for the projects it loaded).
    pub fn add_project(&mut self, p: PathBuf, cx: &mut Context<Self>) {
        if !self.projects.contains(&p) && !crate::orchestra::is_worker_worktree(&p) {
            tracing::info!(project = %p.display(), "project added");
            self.projects.push(p.clone());
            self.save_settings();
            self.discover_worktrees(p, cx);
        }
    }

    /// Finds the project's icon in the background (files first, then the GitHub owner's
    /// avatar, downloaded once into ~/Library/Caches/Moe/icons).
    pub fn discover_icon(&mut self, project: PathBuf, cx: &mut Context<Self>) {
        if self.project_icons.contains_key(&project) {
            return;
        }
        self.project_icons.insert(project.clone(), None);
        let p = project.clone();
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { resolve_icon(&p) }).await;
            this.update(cx, |this, cx| {
                tracing::debug!(project = %project.display(), icon = ?found, "project icon");
                this.project_icons.insert(project, found);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Finds the project's git worktrees in the background.
    pub fn discover_worktrees(&mut self, project: PathBuf, cx: &mut Context<Self>) {
        self.discover_icon(project.clone(), cx);
        let p = project.clone();
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { list_worktrees(&p) }).await;
            this.update(cx, |this, cx| {
                tracing::debug!(project = %project.display(), count = found.len(), "worktrees discovered");
                this.worktrees.insert(project, found);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the session folder in the OS file manager, Terminal or an editor.
    pub fn open_in(&self, app: Option<&str>) {
        let Some(s) = self.cur() else { return };
        if let Err(e) = crate::platform::open_in_app(&s.cwd, app) {
            tracing::warn!(?app, error = %e, "open in failed");
        }
    }

    /// Uncommitted changes of a folder, for the inspector (background).
    pub fn refresh_git(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let d = dir.clone();
            let stats = cx.background_executor().spawn(async move { git_changes(&d) }).await;
            this.update(cx, |this, cx| {
                match stats {
                    Some(st) => drop(this.git_changes.insert(dir, st)),
                    None => drop(this.git_changes.remove(&dir)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn commit_changes(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current else { return };
        self.send_user(id, "Commit the current changes: review the diff, group them sensibly, write clear commit messages, and commit. Do not push.".into(), vec![], cx);
    }

    /// Starts a session in a worktree folder (it becomes a project row's child).
    pub fn new_in(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.cwd = dir;
        self.current = None;
        self.board = None;
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Picks a project: new sessions start there; the chat shows the empty state for it.
    pub fn select_project(&mut self, p: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.collapsed.remove(&p);
        self.cwd = p;
        self.save_settings();
        self.new_session(window, cx);
    }

    /// Checks out `branch` in the project's main checkout (refused by git when local
    /// changes would be lost; the error shows in a notification).
    pub fn switch_branch(&mut self, project: PathBuf, branch: String, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::WindowExt as _;
        // git switch can take long on a big checkout (hooks, LFS): off the UI thread.
        let (p, br) = (project.clone(), branch.clone());
        let task = cx.background_executor().spawn(async move { std::process::Command::new("git").arg("-C").arg(&p).args(["switch", &br]).output() });
        cx.spawn_in(window, async move |this, cx| {
            let out = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match out {
                    Ok(o) if o.status.success() => {
                        tracing::info!(project = %project.display(), %branch, "branch switched");
                        window.push_notification(this.i18n.ta("branch-switched", &[("branch", branch.into())]), cx);
                        this.refresh_git(project.clone(), cx);
                        this.discover_worktrees(project, cx);
                    }
                    Ok(o) => {
                        let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                        tracing::warn!(project = %project.display(), %branch, %err, "branch switch refused");
                        window.push_notification(gpui_component::notification::Notification::error(err), cx);
                    }
                    Err(e) => tracing::error!(error = %e, "git not runnable"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The project's name in the sidebar: the user's, else its folder's.
    pub fn project_name(&self, project: &std::path::Path) -> String {
        self.project_names.get(&project.display().to_string()).cloned().unwrap_or_else(|| project.file_name().map_or_else(|| project.display().to_string(), |n| n.to_string_lossy().into_owned()))
    }

    /// The project's icon: the user's pick, else the discovered one.
    pub fn project_icon_file(&self, project: &std::path::Path) -> Option<PathBuf> {
        self.custom_icons.get(&project.display().to_string()).map(PathBuf::from).filter(|p| p.is_file()).or_else(|| self.project_icons.get(project).cloned().flatten())
    }

    /// Editar projeto: display name (saved on Salvar or Enter) and icon (applied at once).
    pub fn edit_project(&mut self, project: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::{IntoElement as _, ParentElement as _, Styled as _};
        use gpui_component::button::{Button, ButtonVariants as _};
        use gpui_component::{Sizable as _, WindowExt as _};
        let name = self.project_name(&project);
        let input = cx.new(|cx| {
            let mut s = gpui_component::input::InputState::new(window, cx);
            s.set_value(name, window, cx);
            s
        });
        let entity = cx.entity();
        let p = crate::theme::Pal::of(cx);
        let (t_title, t_name, t_icon, t_pick, t_auto, t_save, t_cancel) =
            (self.i18n.t("proj-edit"), self.i18n.t("proj-name"), self.i18n.t("proj-icon"), self.i18n.t("proj-icon-pick"), self.i18n.t("proj-icon-auto"), self.i18n.t("proj-save"), self.i18n.t("proj-cancel"));
        let save = {
            let (entity, input, project) = (entity.clone(), input.clone(), project.clone());
            move |window: &mut Window, cx: &mut gpui::App| {
                let v = input.read(cx).value().trim().to_string();
                let project = project.clone();
                entity.update(cx, |m, cx| m.rename_project(&project, &v, cx));
                window.close_dialog(cx);
            }
        };
        tracing::info!(project = %project.display(), "edit project");
        window.open_dialog(cx, move |d, _, cx| {
            let m = entity.read(cx);
            let icon = m.project_icon_file(&project);
            let (e1, e2, p1, p2) = (entity.clone(), entity.clone(), project.clone(), project.clone());
            let (s1, s2) = (save.clone(), save.clone());
            d.bg(p.content)
                .title(t_title.clone())
                .w(crate::theme::z(460.))
                .child(
                    gpui_component::v_flex()
                        .gap(crate::theme::z(14.))
                        .child(gpui_component::v_flex().gap(crate::theme::z(6.)).child(gpui::div().text_size(crate::theme::z(13.)).text_color(p.muted).child(t_name.clone())).child(gpui_component::input::Input::new(&input)))
                        .child(
                            gpui_component::v_flex().gap(crate::theme::z(6.)).child(gpui::div().text_size(crate::theme::z(13.)).text_color(p.muted).child(t_icon.clone())).child(
                                gpui_component::h_flex()
                                    .gap(crate::theme::z(10.))
                                    .child(match icon {
                                        Some(f) => gpui::img(f).size(crate::theme::z(36.)).rounded(crate::theme::z(8.)).into_any_element(),
                                        None => gpui::div().size(crate::theme::z(36.)).rounded(crate::theme::z(8.)).bg(p.fill).into_any_element(),
                                    })
                                    .child(Button::new("proj-icon-pick").small().label(t_pick.clone()).on_click(move |_, _, cx| e1.update(cx, |m, cx| m.pick_project_icon(p1.clone(), cx))))
                                    .child(Button::new("proj-icon-auto").small().ghost().label(t_auto.clone()).on_click(move |_, _, cx| e2.update(cx, |m, cx| m.set_project_icon(&p2, None, cx)))),
                            ),
                        ),
                )
                .footer(
                    gpui_component::h_flex()
                        .w_full()
                        .justify_end()
                        .gap(crate::theme::z(8.))
                        .child(Button::new("proj-cancel").ghost().label(t_cancel.clone()).on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("proj-save").primary().label(t_save.clone()).on_click(move |_, window, cx| s1(window, cx))),
                )
                .on_ok(move |_, window, cx| {
                    s2(window, cx);
                    true
                })
        });
    }

    pub fn rename_project(&mut self, project: &std::path::Path, name: &str, cx: &mut Context<Self>) {
        let key = project.display().to_string();
        let folder = project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.is_empty() || name == folder {
            self.project_names.remove(&key);
        } else {
            self.project_names.insert(key, name.to_string());
        }
        tracing::info!(project = %project.display(), name, "project renamed");
        self.save_settings();
        cx.notify();
    }

    fn pick_project_icon(&mut self, project: PathBuf, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(self.i18n.t("proj-icon-pick").into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(f) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.set_project_icon(&project, Some(f), cx)).ok();
            }
        })
        .detach();
    }

    pub fn set_project_icon(&mut self, project: &std::path::Path, icon: Option<PathBuf>, cx: &mut Context<Self>) {
        let key = project.display().to_string();
        match icon {
            Some(f) => self.custom_icons.insert(key, f.display().to_string()),
            None => self.custom_icons.remove(&key),
        };
        self.save_settings();
        cx.notify();
    }

    /// Takes the project out of the sidebar (its folder and sessions stay on disk).
    pub fn remove_project(&mut self, project: &std::path::Path, cx: &mut Context<Self>) {
        self.projects.retain(|p| p != project);
        self.save_settings();
        tracing::info!(project = %project.display(), "project removed from the sidebar");
        cx.notify();
    }

    pub fn toggle_project(&mut self, p: PathBuf, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&p) {
            self.collapsed.insert(p);
        }
        cx.notify();
    }

    pub fn pick_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(self.i18n.t("pick-folder").into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    tracing::info!(cwd = %p.display(), "folder picked");
                    this.add_project(p.clone(), cx);
                    this.cwd = p;
                    this.current = None;
                    this.save_settings();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktrees_skip_the_main_checkout() {
        let text = "worktree /r\nHEAD a\nbranch refs/heads/main\n\nworktree /r-wt\nHEAD b\nbranch refs/heads/fix/x\n\nworktree /r-d\nHEAD c\ndetached\n";
        let w = parse_worktrees(text, std::path::Path::new("/r"));
        assert_eq!(w, vec![Worktree { path: "/r-wt".into(), branch: "fix/x".into() }, Worktree { path: "/r-d".into(), branch: "detached".into() }]);
    }
}

//! Settings → Rules: view and edit CLAUDE.md / AGENTS.md as plain text, per project and global.
//! Pure file logic lives at the top (tested); the editor state and page are below.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use gpui::{Context, Entity, ParentElement as _, SharedString, Styled as _, Window, div, prelude::*, px};
use gpui_component::Disableable as _;
use gpui_component::button::Button;
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_component::{Icon, Sizable as _, h_flex, v_flex};
use moe_i18n::I18n;

use crate::ph;
use crate::settings_window::SettingsWindow;
use crate::theme::Pal;

pub struct RuleFile {
    pub path: PathBuf,
    /// "Global" or the project folder name.
    pub scope: Option<String>,
}

/// Global files first (`~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md`), then CLAUDE.md, AGENTS.md and `.moe/memory.md` of each project.
pub fn rule_files(home: &Path, projects: &[PathBuf]) -> Vec<RuleFile> {
    let global = [home.join(".claude/CLAUDE.md"), home.join(".codex/AGENTS.md")].map(|path| RuleFile { path, scope: None });
    let per_project = projects.iter().flat_map(|p| {
        let name = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
        ["CLAUDE.md", "AGENTS.md", ".moe/memory.md"].map(|f| RuleFile { path: p.join(f), scope: Some(name.clone()) })
    });
    global.into_iter().chain(per_project).collect()
}

/// `None` = the file does not exist.
pub fn read(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Saved {
    Done,
    /// The file on disk is no longer what was opened; nothing was written.
    Conflict,
}

/// Writes `text` (creating parent dirs). Unless `force`, refuses when the disk content differs from `opened`.
/// shortcut: compares content only (an mtime-only touch is not a conflict); upgrade if editors that rewrite equal content matter.
pub fn save(path: &Path, text: &str, opened: Option<&str>, force: bool) -> io::Result<Saved> {
    if !force && read(path)?.as_deref() != opened {
        return Ok(Saved::Conflict);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)?;
    Ok(Saved::Done)
}

/// Editor text and opened content for `path`: a draft keeps the content it was opened from
/// (so a change made on disk meanwhile is still a conflict on Save); otherwise the disk is read now.
fn open_file(path: &Path, draft: Option<(String, Option<String>)>) -> io::Result<(String, Option<String>)> {
    match draft {
        Some(d) => Ok(d),
        None => read(path).map(|disk| (disk.clone().unwrap_or_default(), disk)),
    }
}

#[derive(Default)]
pub struct Rules {
    selected: Option<PathBuf>,
    /// Path currently loaded into the editor, with the disk content it was opened from.
    loaded: Option<(PathBuf, Option<String>)>,
    editor: Option<Entity<TextareaState>>,
    /// Unsaved edits of files switched away from.
    /// (edited text, disk content it was opened from).
    drafts: HashMap<PathBuf, (String, Option<String>)>,
    conflict: bool,
    error: Option<String>,
}

fn home() -> PathBuf {
    moe_db::home_dir()
}

impl Rules {
    /// Loads the selected file into the editor when it changed; stashes edits of the previous one.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<SettingsWindow>) {
        let Some(sel) = self.selected.clone() else { return };
        if self.loaded.as_ref().is_some_and(|(p, _)| *p == sel) {
            return;
        }
        let editor = self.editor.get_or_insert_with(|| cx.new(|cx| TextareaState::new(window, cx).auto_grow(8, 28))).clone();
        if let Some((prev, disk)) = self.loaded.take() {
            let text = editor.read(cx).value().to_string();
            if Some(text.as_str()) != disk.as_deref().or(Some("")) {
                self.drafts.insert(prev, (text, disk));
            }
        }
        self.error = None;
        let (text, opened) = open_file(&sel, self.drafts.remove(&sel)).unwrap_or_else(|e| {
            tracing::warn!(path = %sel.display(), error = %e, "rules file unreadable");
            self.error = Some(e.to_string());
            (String::new(), None)
        });
        editor.update(cx, |s, cx| s.set_value(text, window, cx));
        self.loaded = Some((sel, opened));
        self.conflict = false;
    }

    fn text(&self, cx: &gpui::App) -> String {
        self.editor.as_ref().map(|e| e.read(cx).value().to_string()).unwrap_or_default()
    }

    fn dirty(&self, cx: &gpui::App) -> bool {
        self.loaded.as_ref().is_some_and(|(_, disk)| self.text(cx) != disk.as_deref().unwrap_or(""))
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<SettingsWindow>) {
        if let Some((path, _)) = self.loaded.take() {
            self.drafts.remove(&path);
            self.selected = Some(path);
        }
        self.error = None;
        self.sync(window, cx);
    }

    fn write(&mut self, force: bool, cx: &mut Context<SettingsWindow>) {
        let Some((path, disk)) = self.loaded.clone() else { return };
        let text = self.text(cx);
        match save(&path, &text, disk.as_deref(), force) {
            Ok(Saved::Done) => {
                tracing::info!(path = %path.display(), "rules file saved");
                self.loaded = Some((path, Some(text)));
                self.conflict = false;
                self.error = None;
            }
            Ok(Saved::Conflict) => self.conflict = true,
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "rules file not saved");
                self.error = Some(e.to_string());
            }
        }
        cx.notify();
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<SettingsWindow>) {
        if let (Some((_, disk)), Some(ed)) = (&self.loaded, &self.editor) {
            let text = disk.clone().unwrap_or_default();
            ed.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        self.conflict = false;
        self.error = None;
    }
}

pub fn page(w: &mut SettingsWindow, projects: &[PathBuf], i: &I18n, p: Pal, window: &mut Window, cx: &mut Context<SettingsWindow>) -> SettingPage {
    let files = rule_files(&home(), projects);
    let r = w.rules_mut();
    if r.selected.is_none() {
        r.selected = files.first().map(|f| f.path.clone());
    }
    r.sync(window, cx);
    let this = cx.entity();
    let home_dir = home();
    let short_path = |path: &Path| -> String {
        if let Ok(rel) = path.strip_prefix(&home_dir) {
            format!("~/{}", rel.display())
        } else {
            path.display().to_string()
        }
    };
    let options: Vec<(SharedString, SharedString)> = files
        .iter()
        .map(|f| {
            let label = match &f.scope {
                Some(s) => format!("{s} · {}", f.path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())),
                None => format!("{} · {}", i.t("set-rules-global"), short_path(&f.path)),
            };
            (SharedString::from(f.path.display().to_string()), SharedString::from(label))
        })
        .collect();
    let sel = r.selected.clone().unwrap_or_default();
    let exists = r.loaded.as_ref().is_some_and(|(_, d)| d.is_some());
    let (dirty, conflict, error) = (r.dirty(cx), r.conflict, r.error.clone());
    let editor = r.editor.clone();
    let t = |k: &str| SharedString::from(i.t(k));
    let (pick_this, pick_get) = (this.clone(), this.clone());
    let status = t(if exists { "set-rules-exists" } else { "set-rules-new" });
    let (save_t, discard_t, reload_t, over_t, conflict_t) = (t("set-rules-save"), t("set-rules-discard"), t("set-rules-reload"), t("set-rules-overwrite"), t("set-rules-conflict"));

    let picker = SettingItem::new(
        i.t("set-rules-file"),
        SettingField::dropdown(
            options,
            move |cx| SharedString::from(pick_get.read(cx).rules_selected()),
            move |v, cx| pick_this.update(cx, |s, cx| s.select_rule(PathBuf::from(v.as_ref()), cx)),
        ),
    )
    .description(i.t("set-rules-hint"));

    let body = SettingItem::render(move |_, _, _| {
        let this = this.clone();
        let mut col = v_flex().w_full().gap(px(10.));
        col = col.child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap(px(8.))
                .child(div().min_w_0().flex_1().truncate().text_size(px(12.)).text_color(p.muted).child(sel.display().to_string()))
                .child(div().flex_none().text_size(px(12.)).text_color(p.subtle).child(status.clone())),
        );
        if let Some(ed) = editor.clone() {
            col = col.child(div().w_full().p(px(8.)).rounded(px(8.)).border_1().border_color(p.line).bg(p.card).text_size(px(13.)).child(Textarea::new(&ed).appearance(false)));
        }
        if conflict {
            let (t1, t2) = (this.clone(), this.clone());
            col = col.child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.red.opacity(0.3))
                    .bg(p.red.opacity(0.08))
                    .text_size(px(12.))
                    .text_color(p.red)
                    .child(div().flex_1().child(conflict_t.clone()))
                    .child(Button::new("rules-reload").small().outline().label(reload_t.clone()).on_click(move |_, window, cx| t1.update(cx, |s, cx| s.rules_mut().reload(window, cx))))
                    .child(Button::new("rules-overwrite").small().outline().label(over_t.clone()).on_click(move |_, _, cx| t2.update(cx, |s, cx| s.rules_mut().write(true, cx)))),
            );
        }
        if let Some(e) = error.clone() {
            col = col.child(div().text_size(px(12.)).text_color(p.red).child(e));
        }
        let (t1, t2) = (this.clone(), this);
        col.child(
            h_flex()
                .gap(px(8.))
                .child(Button::new("rules-save").small().icon(Icon::empty().path(ph!("floppy-disk"))).label(save_t.clone()).disabled(!dirty && exists).on_click(move |_, _, cx| t1.update(cx, |s, cx| s.rules_mut().write(false, cx))))
                .child(Button::new("rules-discard").small().outline().label(discard_t.clone()).disabled(!dirty).on_click(move |_, window, cx| t2.update(cx, |s, cx| s.rules_mut().discard(window, cx)))),
        )
    });
    SettingPage::new(i.t("set-rules")).icon(Icon::empty().path(ph!("file-text"))).group(SettingGroup::new().item(picker).item(body))
}

impl Rules {
    pub fn selected(&self) -> String {
        self.selected.as_ref().map(|p| p.display().to_string()).unwrap_or_default()
    }
    pub fn select(&mut self, path: PathBuf) {
        self.selected = Some(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("moe-rules-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn lists_global_then_per_project() {
        let f = rule_files(Path::new("/h"), &[PathBuf::from("/w/app"), PathBuf::from("/w/lib")]);
        let paths: Vec<_> = f.iter().map(|f| f.path.as_path()).collect();
        assert_eq!(
            paths,
            [
                Path::new("/h").join(".claude/CLAUDE.md"),
                Path::new("/h").join(".codex/AGENTS.md"),
                Path::new("/w/app").join("CLAUDE.md"),
                Path::new("/w/app").join("AGENTS.md"),
                Path::new("/w/app").join(".moe/memory.md"),
                Path::new("/w/lib").join("CLAUDE.md"),
                Path::new("/w/lib").join("AGENTS.md"),
                Path::new("/w/lib").join(".moe/memory.md"),
            ]
        );
        assert_eq!((f[0].scope.clone(), f[2].scope.clone()), (None, Some("app".into())));
    }

    #[test]
    fn draft_keeps_original_opened_content() {
        let d = tmp("draft");
        let p = d.join("CLAUDE.md");
        save(&p, "v1", None, false).unwrap();
        let draft = Some(("edited".to_string(), Some("v1".to_string())));
        std::fs::write(&p, "outside").unwrap();
        let (text, opened) = open_file(&p, draft).unwrap();
        assert_eq!((text.as_str(), opened.as_deref()), ("edited", Some("v1")));
        assert_eq!(save(&p, &text, opened.as_deref(), false).unwrap(), Saved::Conflict);
        assert_eq!(open_file(&p, None).unwrap(), ("outside".to_string(), Some("outside".to_string())));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn save_creates_parents_and_detects_conflict() {
        let d = tmp("save");
        let p = d.join("a/b/CLAUDE.md");
        assert_eq!(read(&p).unwrap(), None);
        assert_eq!(save(&p, "one", None, false).unwrap(), Saved::Done);
        assert_eq!(read(&p).unwrap().as_deref(), Some("one"));
        // changed on disk since opened (opened as "one")
        std::fs::write(&p, "other").unwrap();
        assert_eq!(save(&p, "two", Some("one"), false).unwrap(), Saved::Conflict);
        assert_eq!(read(&p).unwrap().as_deref(), Some("other"));
        assert_eq!(save(&p, "two", Some("one"), true).unwrap(), Saved::Done);
        assert_eq!(read(&p).unwrap().as_deref(), Some("two"));
        // opened as missing but created meanwhile
        let q = d.join("new.md");
        std::fs::write(&q, "x").unwrap();
        assert_eq!(save(&q, "y", None, false).unwrap(), Saved::Conflict);
        let _ = std::fs::remove_dir_all(&d);
    }
}

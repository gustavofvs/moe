//! Playbook Extractor & Runner dialogs (`/save-playbook` and `/playbook`).

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{Context, FontWeight, SharedString, Window, div, prelude::*};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use gpui_component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};

use crate::app::Moe;
use crate::ph;
use crate::playbook::{Playbook, delete_playbook, extract_from_transcript, list_playbooks, render_playbook, save_playbook};
use crate::theme::{Pal, z};

impl Moe {
    /// Extracts a parameterized Playbook draft from the active session and lets the user edit & save it.
    pub fn open_playbook_extractor(
        &mut self,
        project: PathBuf,
        default_name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = match self.cur() {
            Some(s) => extract_from_transcript(default_name.as_deref().unwrap_or(&s.title), &s.t.items),
            None => Playbook {
                name: default_name.unwrap_or_else(|| "Custom Workflow".into()),
                description: String::new(),
                variables: vec!["target".into()],
                files: vec![],
                verify_commands: vec![],
                prompt_template: "Apply workflow to: {{target}}".into(),
            },
        };

        let name_in = cx.new(|cx| InputState::new(window, cx));
        name_in.update(cx, |s, cx| s.set_value(draft.name.clone(), window, cx));
        let desc_in = cx.new(|cx| InputState::new(window, cx));
        desc_in.update(cx, |s, cx| s.set_value(draft.description.clone(), window, cx));
        let tpl_in = cx.new(|cx| TextareaState::new(window, cx).auto_grow(5, 12));
        tpl_in.update(cx, |s, cx| s.set_value(draft.prompt_template.clone(), window, cx));

        let (title, n_lbl, d_lbl, t_lbl, save_lbl, cancel_lbl, saved_lbl) = (
            self.i18n.t("pb-extract-title"),
            self.i18n.t("pb-name"),
            self.i18n.t("pb-desc"),
            self.i18n.t("pb-template"),
            self.i18n.t("pb-save"),
            self.i18n.t("proj-cancel"),
            self.i18n.t("pb-saved"),
        );
        let entity = cx.entity();
        crate::view::open_dialog(window, cx, title, 660., move |_, cx| {
            let p = Pal::of(cx);
            let e = entity.clone();
            let proj = project.clone();
            let (ni, di, ti) = (name_in.clone(), desc_in.clone(), tpl_in.clone());
            let base_pb = draft.clone();
            let saved_t = saved_lbl.clone();
            v_flex()
                .gap(z(10.))
                .child(
                    v_flex()
                        .gap(z(4.))
                        .child(div().text_size(z(12.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(n_lbl.clone()))
                        .child(Input::new(&ni).small()),
                )
                .child(
                    v_flex()
                        .gap(z(4.))
                        .child(div().text_size(z(12.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(d_lbl.clone()))
                        .child(Input::new(&di).small()),
                )
                .child(
                    v_flex()
                        .gap(z(4.))
                        .child(div().text_size(z(12.)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(t_lbl.clone()))
                        .child(
                            div()
                                .w_full()
                                .p(z(8.))
                                .rounded(z(8.))
                                .border_1()
                                .border_color(p.line)
                                .bg(p.card)
                                .child(Textarea::new(&ti).appearance(false)),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap(z(8.))
                        .child(
                            Button::new("pb-ext-cancel")
                                .outline()
                                .small()
                                .label(cancel_lbl.clone())
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("pb-ext-save")
                                .primary()
                                .small()
                                .icon(Icon::empty().path(ph!("file-text")))
                                .label(save_lbl.clone())
                                .on_click(move |_, window, cx| {
                                    let name = ni.read(cx).value().trim().to_string();
                                    let desc = di.read(cx).value().trim().to_string();
                                    let tpl = ti.read(cx).value().trim().to_string();
                                    if name.is_empty() || tpl.is_empty() {
                                        return;
                                    }
                                    let mut pb = base_pb.clone();
                                    pb.name = name;
                                    pb.description = desc;
                                    pb.prompt_template = tpl;
                                    window.close_dialog(cx);
                                    let proj2 = proj.clone();
                                    let st = saved_t.clone();
                                    e.update(cx, |m, cx| match save_playbook(&proj2, &pb) {
                                        Ok(path) => {
                                            m.notify(
                                                "pb-saved",
                                                moe_plugins::wit_ui::Notification {
                                                    title: st,
                                                    body: Some(path.display().to_string()),
                                                    color: moe_plugins::wit_ui::Color::Green,
                                                    progress: moe_plugins::wit_ui::Progress::None,
                                                    sticky: false,
                                                    buttons: vec![],
                                                },
                                            );
                                            cx.notify();
                                        }
                                        Err(err) => {
                                            m.notify(
                                                "pb-err",
                                                moe_plugins::wit_ui::Notification {
                                                    title: err,
                                                    body: None,
                                                    color: moe_plugins::wit_ui::Color::Red,
                                                    progress: moe_plugins::wit_ui::Progress::None,
                                                    sticky: false,
                                                    buttons: vec![],
                                                },
                                            );
                                            cx.notify();
                                        }
                                    });
                                }),
                        ),
                )
                .into_any_element()
        });
    }

    /// Lists saved `.moe/playbooks/*.toml` workflows, lets user fill `{{target}}`, and inserts into composer.
    pub fn open_playbook_picker(&mut self, project: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let items = list_playbooks(&project);
        let ph_target = self.i18n.t("pb-target-ph");
        let target_in = cx.new(|cx| InputState::new(window, cx).placeholder(ph_target));
        let (title, run_lbl, empty_lbl, cancel_lbl) = (
            self.i18n.t("pb-picker-title"),
            self.i18n.t("pb-run"),
            self.i18n.t("pb-empty"),
            self.i18n.t("proj-cancel"),
        );
        let entity = cx.entity();
        crate::view::open_dialog(window, cx, title, 660., move |_, cx| {
            let p = Pal::of(cx);
            let mono = cx.theme().mono_font_family.clone();
            let ti = target_in.clone();
            v_flex()
                .gap(z(10.))
                .when(!items.is_empty(), |d| d.child(Input::new(&ti).small()))
                .when(items.is_empty(), |d| {
                    d.child(div().py(z(16.)).text_size(z(13.)).text_color(p.muted).child(empty_lbl.clone()))
                })
                .when(!items.is_empty(), |d| {
                    d.child(
                        div()
                            .id("pb-list-scroll")
                            .max_h(z(380.))
                            .overflow_y_scroll()
                            .child(v_flex().gap(z(8.)).children(items.iter().enumerate().map(|(idx, (path, pb))| {
                                let pb_run = pb.clone();
                                let path_del = path.clone();
                                let e_run = entity.clone();
                                let e_del = entity.clone();
                                let ti_run = ti.clone();
                                let proj_del = project.clone();
                                h_flex()
                                    .id(SharedString::from(format!("pb-row-{idx}")))
                                    .w_full()
                                    .p(z(10.))
                                    .gap(z(10.))
                                    .items_center()
                                    .rounded(z(8.))
                                    .bg(p.chrome)
                                    .border_1()
                                    .border_color(p.line)
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(z(3.))
                                            .child(div().text_size(z(13.5)).font_weight(FontWeight::MEDIUM).text_color(p.text).child(pb.name.clone()))
                                            .child(div().text_size(z(12.)).text_color(p.muted).truncate().child(pb.description.clone()))
                                            .when(!pb.verify_commands.is_empty(), |d| {
                                                d.child(div().font_family(mono.clone()).text_size(z(11.)).text_color(p.subtle).truncate().child(pb.verify_commands.join(" · ")))
                                            }),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!("pb-run-{idx}")))
                                            .primary()
                                            .xsmall()
                                            .label(run_lbl.clone())
                                            .on_click(move |_, window, cx| {
                                                let target = ti_run.read(cx).value().trim().to_string();
                                                let prompt = render_playbook(&pb_run, &HashMap::from([("target".into(), target)]));
                                                window.close_dialog(cx);
                                                e_run.update(cx, |m, cx| {
                                                    m.composer.update(cx, |st, cx| {
                                                        st.set_value(prompt, window, cx);
                                                        st.focus(window, cx);
                                                    });
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!("pb-del-{idx}")))
                                            .ghost()
                                            .xsmall()
                                            .icon(Icon::empty().path(ph!("x")))
                                            .on_click(move |_, window, cx| {
                                                let _ = delete_playbook(&path_del);
                                                window.close_dialog(cx);
                                                let p2 = proj_del.clone();
                                                e_del.update(cx, |m, cx| m.open_playbook_picker(p2, window, cx));
                                            }),
                                    )
                            }))),
                    )
                })
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .child(
                            Button::new("pb-pick-close")
                                .outline()
                                .small()
                                .label(cancel_lbl.clone())
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        ),
                )
                .into_any_element()
        });
    }
}

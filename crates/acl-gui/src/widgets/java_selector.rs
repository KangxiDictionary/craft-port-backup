// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;

use acl_common::Language;
use acl_core::java::{JavaInstallation, JavaSource};
use libadwaita::prelude::*;
use relm4::{ComponentParts, SimpleComponent, prelude::*};

use crate::t;

#[derive(Debug, Clone, Copy)]
pub struct JavaSelectorInit {
    pub allow_remove: bool,
}

#[derive(Debug)]
pub enum JavaSelectorInput {
    Sync {
        java_list: Vec<JavaInstallation>,
        selected: Option<JavaInstallation>,
        language: Language,
    },
    /// Only updates the subtitle; requires Sync to update the selected state.
    UpdateSelected(Option<JavaInstallation>),
    SetExpanded(bool),
}

#[derive(Debug)]
pub enum JavaSelectorOutput {
    Select(Option<PathBuf>),
    RequestRemove(JavaInstallation),
}

#[derive(Debug, PartialEq, Eq)]
struct JavaRowsSnapshot {
    java_list: Vec<JavaInstallation>,
    selected_path: Option<PathBuf>,
    language: Language,
}

pub struct JavaSelectorRow {
    expander: adw::ExpanderRow,
    rows: Vec<adw::ActionRow>,
    snapshot: Option<JavaRowsSnapshot>,
    selected: Option<JavaInstallation>,
    allow_remove: bool,
}

impl JavaSelectorRow {
    fn summary(&self) -> String {
        match &self.selected {
            None => t!("settings-java-auto-detect", "Auto-detect (Recommended)"),
            Some(j) => {
                let vendor = j.info.vendor.as_deref().unwrap_or("Java");
                format!("{vendor} {}", j.info.version)
            }
        }
    }

    fn rebuild_rows(
        &mut self,
        java_list: Vec<JavaInstallation>,
        selected: Option<JavaInstallation>,
        language: Language,
        sender: &ComponentSender<Self>,
    ) {
        let valid_selected = selected.filter(|def| java_list.iter().any(|j| j.path == def.path));
        let snapshot = JavaRowsSnapshot {
            selected_path: valid_selected.as_ref().map(|j| j.path.clone()),
            java_list,
            language,
        };

        if self.snapshot.as_ref() == Some(&snapshot) {
            return;
        }

        self.selected = valid_selected;

        for row in self.rows.drain(..) {
            self.expander.remove(&row);
        }

        let auto_check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .active(snapshot.selected_path.is_none())
            .build();

        let auto_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(t!("settings-java-auto-detect", "Auto-detect (Recommended)"))
            .subtitle(t!(
                "settings-java-runtime-subtitle",
                "Automatically match based on game version"
            ))
            .activatable_widget(&auto_check)
            .build();
        auto_row.add_prefix(&auto_check);

        let sender_c = sender.clone();
        auto_check.connect_toggled(move |btn| {
            if btn.is_active() {
                let _ = sender_c.output(JavaSelectorOutput::Select(None));
            }
        });

        self.expander.add_row(&auto_row);
        self.rows.push(auto_row);

        for java in &snapshot.java_list {
            let is_selected = snapshot.selected_path.as_deref() == Some(java.path.as_path());
            let check = gtk::CheckButton::builder()
                .valign(gtk::Align::Center)
                .group(&auto_check)
                .active(is_selected)
                .build();

            let vendor = java.info.vendor.as_deref().unwrap_or("Java");
            let title = format!("{vendor} {}", java.info.version);
            let subtitle = java.path.display().to_string();

            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&title)
                .subtitle(&subtitle)
                .subtitle_lines(1)
                .activatable_widget(&check)
                .build();
            row.add_prefix(&check);

            let sender_c = sender.clone();
            let path = java.path.clone();
            check.connect_toggled(move |btn| {
                if btn.is_active() {
                    let _ = sender_c.output(JavaSelectorOutput::Select(Some(path.clone())));
                }
            });

            if self.allow_remove {
                // Do not show a delete button for Discovered; differentiate tooltips for Imported and Managed
                let remove_tooltip = match java.source {
                    JavaSource::Imported => {
                        Some(t!("settings-java-remove-tooltip", "Remove from list"))
                    }
                    JavaSource::Managed => Some(t!(
                        "settings-java-delete-tooltip",
                        "Delete managed Java runtime"
                    )),
                    JavaSource::Discovered => None,
                };

                if let Some(tooltip) = remove_tooltip {
                    let delete_btn = gtk::Button::builder()
                        .icon_name("user-trash-symbolic")
                        .valign(gtk::Align::Center)
                        .css_classes(["flat"])
                        .tooltip_text(&tooltip)
                        .build();

                    let sender_c = sender.clone();
                    let java_c = java.clone();
                    delete_btn.connect_clicked(move |_| {
                        let _ = sender_c.output(JavaSelectorOutput::RequestRemove(java_c.clone()));
                    });
                    row.add_suffix(&delete_btn);
                }
            }

            self.expander.add_row(&row);
            self.rows.push(row);
        }

        self.snapshot = Some(snapshot);
    }
}

#[relm4::component(pub)]
impl SimpleComponent for JavaSelectorRow {
    type Init = JavaSelectorInit;
    type Input = JavaSelectorInput;
    type Output = JavaSelectorOutput;

    view! {
        #[root]
        adw::ExpanderRow {
            set_use_markup: false,
            #[watch]
            set_title: &t!("settings-java-runtime-title", "Java Runtime"),
            #[watch]
            set_subtitle: &model.summary(),
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        _sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let model = Self {
            expander: root.clone(),
            rows: Vec::new(),
            snapshot: None,
            selected: None,
            allow_remove: init.allow_remove,
        };

        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            JavaSelectorInput::Sync {
                java_list,
                selected,
                language,
            } => {
                self.rebuild_rows(java_list, selected, language, &sender);
            }

            JavaSelectorInput::UpdateSelected(selected) => {
                if let Some(snap) = &mut self.snapshot {
                    snap.selected_path = selected.as_ref().map(|j| j.path.clone());
                }
                self.selected = selected;
            }
            JavaSelectorInput::SetExpanded(expanded) => {
                self.expander.set_expanded(expanded);
            }
        }
    }
}

// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::t;
use craftport_core::{
    LauncherConfig,
    java::{JavaInstallation, JavaSource, ManagedJavaVersion, download::JavaProvider},
};
use gtk::prelude::*;
use libadwaita::prelude::*;
use relm4::ComponentParts;
use relm4::SimpleComponent;
use relm4::{SharedState, prelude::*};

const DISPLAY_ORDER: [ManagedJavaVersion; 4] = [
    ManagedJavaVersion::Java25,
    ManagedJavaVersion::Java21,
    ManagedJavaVersion::Java17,
    ManagedJavaVersion::Java8,
];

struct JavaRow {
    version: ManagedJavaVersion,
    row: adw::ActionRow,
    status_label: gtk::Label,
    installed_icon: gtk::Image,
    download_button: gtk::Button,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct JavaVersionStatus {
    has_temurin: bool,
    has_zulu: bool,
    has_external: bool,
}

impl JavaVersionStatus {
    fn detect(
        javas: &[JavaInstallation],
        runtimes_dir: &Path,
        version: ManagedJavaVersion,
    ) -> Self {
        let temurin_dir = runtimes_dir.join(JavaProvider::Temurin.as_str());
        let zulu_dir = runtimes_dir.join(JavaProvider::Zulu.as_str());
        let mut status = Self::default();

        for java in javas
            .iter()
            .filter(|j| j.info.major_version == version.major())
        {
            match java.source {
                JavaSource::Managed if java.path.starts_with(&temurin_dir) => {
                    status.has_temurin = true;
                }
                JavaSource::Managed if java.path.starts_with(&zulu_dir) => {
                    status.has_zulu = true;
                }
                JavaSource::Managed | JavaSource::Discovered | JavaSource::Imported => {
                    status.has_external = true;
                }
            }
        }

        status
    }

    fn has_provider(self, provider: JavaProvider) -> bool {
        match provider {
            JavaProvider::Temurin => self.has_temurin,
            JavaProvider::Zulu => self.has_zulu,
        }
    }

    fn label(self) -> Option<String> {
        let mut sources = Vec::with_capacity(3);
        if self.has_temurin {
            sources.push("Temurin".to_string());
        }
        if self.has_zulu {
            sources.push("Zulu".to_string());
        }
        if self.has_external {
            sources.push(t!("download-java-source-external", "External"));
        }

        if sources.is_empty() {
            None
        } else {
            Some(t!(
                "download-java-status-installed",
                "Installed ({sources})",
                sources = sources.join(" · ")
            ))
        }
    }
}

pub struct JavaInit {
    pub config: Arc<SharedState<LauncherConfig>>,
    pub runtimes_dir: PathBuf,
}

#[derive(Debug)]
pub enum JavaInput {
    SelectProvider(JavaProvider),
    Install(ManagedJavaVersion),
    Refresh,
}

#[derive(Debug)]
pub enum JavaOutput {
    InstallJava {
        version: ManagedJavaVersion,
        provider: JavaProvider,
    },
}

pub struct JavaPage {
    config: Arc<SharedState<LauncherConfig>>,
    runtimes_dir: PathBuf,
    provider: JavaProvider,
    rows: Vec<JavaRow>,
}

impl JavaPage {
    fn version_subtitle(version: ManagedJavaVersion) -> String {
        match version {
            ManagedJavaVersion::Java25 => {
                t!("download-java-subtitle-25", "Minecraft 26.1+")
            }
            ManagedJavaVersion::Java21 => {
                t!("download-java-subtitle-21", "Minecraft 1.20.5 – 1.21.x")
            }
            ManagedJavaVersion::Java17 => {
                t!("download-java-subtitle-17", "Minecraft 1.17 – 1.20.4")
            }
            ManagedJavaVersion::Java8 => {
                t!("download-java-subtitle-8", "Minecraft 1.16.5 and earlier")
            }
        }
    }

    /// Avoids boilerplate Relm4 code; since this structure is simple and fixed, a `FactoryComponent` is unnecessary.
    fn refresh_rows(&self) {
        let cfg = self.config.read();

        for item in &self.rows {
            let status =
                JavaVersionStatus::detect(&cfg.java_list, &self.runtimes_dir, item.version);
            let installed_current = status.has_provider(self.provider);

            item.row.set_subtitle(&Self::version_subtitle(item.version));

            match status.label() {
                Some(text) => {
                    item.status_label.set_label(&text);
                    item.status_label.set_visible(true);
                    item.status_label.set_css_classes(if installed_current {
                        &["caption", "success"]
                    } else {
                        &["caption", "dim-label"]
                    });
                }
                None => {
                    item.status_label.set_visible(false);
                }
            }

            item.installed_icon.set_visible(installed_current);
            item.installed_icon.set_tooltip_text(Some(&t!(
                "download-java-installed-tooltip",
                "Already installed from this source"
            )));

            item.download_button.set_visible(!installed_current);
            item.download_button
                .set_label(&t!("download-java-button-download", "Download"));
        }
    }
}

#[relm4::component(pub)]
impl SimpleComponent for JavaPage {
    type Init = JavaInit;
    type Input = JavaInput;
    type Output = JavaOutput;

    view! {
        #[root]
        adw::PreferencesPage {
            #[name = "java_group"]
            adw::PreferencesGroup {
                #[watch]
                set_title: &t!("download-java-group-title", "Java Runtime"),
                #[watch]
                set_description: Some(&t!(
                    "download-java-group-description",
                    "Download and manage LTS Java runtimes for Minecraft"
                )),

                #[wrap(Some)]
                set_header_suffix = &adw::ToggleGroup {
                    set_valign: gtk::Align::Center,
                    connect_active_name_notify[sender] => move |group| {
                        let provider = match group.active_name().as_deref() {
                            Some("zulu") => JavaProvider::Zulu,
                            _ => JavaProvider::Temurin,
                        };
                        sender.input(JavaInput::SelectProvider(provider));
                    },

                    #[wrap(Clone::clone)]
                    add = &adw::Toggle {
                        set_name: Some(JavaProvider::Temurin.as_str()),
                        set_label: Some(JavaProvider::Temurin.title()),
                    },

                    #[wrap(Clone::clone)]
                    add = &adw::Toggle {
                        set_name: Some(JavaProvider::Zulu.as_str()),
                        set_label: Some(JavaProvider::Zulu.title()),
                    },

                    set_active_name: Some(JavaProvider::Temurin.as_str()),

                }
            },

        },
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        init.config
            .subscribe(sender.input_sender(), |_| JavaInput::Refresh);

        let mut model = JavaPage {
            config: init.config,
            runtimes_dir: std::fs::canonicalize(&init.runtimes_dir).unwrap_or(init.runtimes_dir),
            provider: JavaProvider::Temurin,
            rows: Vec::with_capacity(DISPLAY_ORDER.len()),
        };

        let widgets = view_output!();

        for version in DISPLAY_ORDER {
            let row = adw::ActionRow::builder()
                .title(format!("Java {}", version.major()))
                .build();

            let suffix = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            suffix.set_valign(gtk::Align::Center);

            let status_label = gtk::Label::new(None);
            let installed_icon = gtk::Image::builder()
                .icon_name("object-select-symbolic")
                .css_classes(["success"])
                .valign(gtk::Align::Center)
                .build();

            let download_button = gtk::Button::builder().valign(gtk::Align::Center).build();

            let sender_c = sender.clone();
            download_button.connect_clicked(move |_| {
                sender_c.input(JavaInput::Install(version));
            });

            suffix.append(&status_label);
            suffix.append(&installed_icon);
            suffix.append(&download_button);
            row.add_suffix(&suffix);
            widgets.java_group.add(&row);

            model.rows.push(JavaRow {
                version,
                row,
                status_label,
                installed_icon,
                download_button,
            });
        }

        model.refresh_rows();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            JavaInput::SelectProvider(provider) => {
                self.provider = provider;
                self.refresh_rows();
            }
            JavaInput::Install(version) => {
                let _ = sender.output(JavaOutput::InstallJava {
                    version,
                    provider: self.provider,
                });
            }

            JavaInput::Refresh => {
                self.refresh_rows();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_core::java::JavaInfo;

    fn mock_java(path: &str, major: u32, source: JavaSource) -> JavaInstallation {
        JavaInstallation {
            path: PathBuf::from(path),
            info: JavaInfo {
                version: format!("{major}.0.1"),
                major_version: major,
                vendor: Some("MockVendor".to_string()),
                is_64bit: true,
                arch: None,
            },
            source,
        }
    }

    #[test]
    fn test_java_version_status_empty_and_major_filter() {
        let runtimes_dir = Path::new("/data/runtimes");
        let javas = vec![mock_java(
            "/data/runtimes/temurin/17/bin/java",
            17,
            JavaSource::Managed,
        )];

        let status = JavaVersionStatus::detect(&javas, runtimes_dir, ManagedJavaVersion::Java21);
        assert_eq!(status, JavaVersionStatus::default());
        assert!(!status.has_provider(JavaProvider::Temurin));
        assert!(!status.has_provider(JavaProvider::Zulu));
        assert_eq!(status.label(), None);
    }

    #[test]
    fn test_java_version_status_detect_providers_and_external() {
        let runtimes_dir = Path::new("/data/runtimes");
        let javas = vec![
            mock_java(
                "/data/runtimes/temurin/21/bin/java",
                21,
                JavaSource::Managed,
            ),
            mock_java("/data/runtimes/zulu/21/bin/java", 21, JavaSource::Managed),
            mock_java("/usr/lib/jvm/java-21/bin/java", 21, JavaSource::Discovered),
            mock_java("/opt/custom/jdk-17/bin/java", 17, JavaSource::Imported),
            mock_java("/other/managed/jdk-8/bin/java", 8, JavaSource::Managed),
        ];

        let status21 = JavaVersionStatus::detect(&javas, runtimes_dir, ManagedJavaVersion::Java21);
        assert!(status21.has_provider(JavaProvider::Temurin));
        assert!(status21.has_provider(JavaProvider::Zulu));
        assert!(status21.has_external);
        assert_eq!(
            status21.label(),
            Some("Installed (\u{2068}Temurin · Zulu · External\u{2069})".to_string())
        );

        let status17 = JavaVersionStatus::detect(&javas, runtimes_dir, ManagedJavaVersion::Java17);
        assert!(!status17.has_provider(JavaProvider::Temurin));
        assert!(!status17.has_provider(JavaProvider::Zulu));
        assert!(status17.has_external);
        assert_eq!(
            status17.label(),
            Some("Installed (\u{2068}External\u{2069})".to_string())
        );

        // Managed runtime outside known provider subdirectories is classified as External.
        let status8 = JavaVersionStatus::detect(&javas, runtimes_dir, ManagedJavaVersion::Java8);
        assert!(!status8.has_provider(JavaProvider::Temurin));
        assert!(!status8.has_provider(JavaProvider::Zulu));
        assert!(status8.has_external);
        assert_eq!(
            status8.label(),
            Some("Installed (\u{2068}External\u{2069})".to_string())
        );
    }
}

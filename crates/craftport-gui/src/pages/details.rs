// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Project details page shown when a resource is clicked in the browser.

use std::path::PathBuf;
use std::sync::Arc;

use craftport_core::{manager::InstanceManager, resources::installed_projects};
use craftport_minecraft::AssetItemData;
use craftport_minecraft::details::{self, ProjectDetails};
use gtk::gdk;
use libadwaita::prelude::*;
use relm4::{ComponentParts, SharedState, prelude::*};
use tracing::warn;

use crate::icon_cache::IconCache;
use crate::pages::LoadState;
use crate::pages::download::browser::format_downloads;
use crate::t;

/// How many gallery images the page shows.
const MAX_GALLERY_IMAGES: usize = 3;

pub struct DetailsPage {
    mgr: Arc<SharedState<InstanceManager>>,
    client: reqwest::Client,
    cache_dir: PathBuf,
    icon_cache: Arc<IconCache>,
    /// Whether the project is already installed in the opened instance.
    installed: bool,
    item: Option<AssetItemData>,
    instance: Option<String>,
    details: Option<ProjectDetails>,
    state: LoadState,
    request_id: u64,
    icon_texture: Option<gtk::gdk::Texture>,
    gallery_box: gtk::Box,
    gallery: Vec<gdk::Texture>,
}

pub struct DetailsInit {
    pub mgr: Arc<SharedState<InstanceManager>>,
    pub client: reqwest::Client,
    pub cache_dir: PathBuf,
    pub icon_cache: Arc<IconCache>,
}

#[derive(Debug)]
pub enum DetailsInput {
    /// Open the page for a project.
    Open {
        item: Box<AssetItemData>,
        instance: Option<String>,
    },
    Retry,
    Install,
    IconLoaded(Option<gtk::gdk::Texture>),
    GalleryImage(gtk::gdk::Texture),
}

#[derive(Debug)]
pub enum DetailsOutput {
    Install {
        item: Box<AssetItemData>,
        instance: Option<String>,
    },
    ShowToast(String),
}

#[derive(Debug)]
pub enum DetailsCmdOutput {
    Loaded {
        request_id: u64,
        result: Result<ProjectDetails, String>,
    },
}

impl DetailsPage {
    fn title(&self) -> String {
        self.details
            .as_ref()
            .map(|details| details.title.clone())
            .or_else(|| self.item.as_ref().map(|item| item.title.clone()))
            .unwrap_or_default()
    }

    fn author_line(&self) -> String {
        let author = self
            .details
            .as_ref()
            .map(|details| details.author.as_str())
            .filter(|author| !author.trim().is_empty())
            .or_else(|| {
                self.item
                    .as_ref()
                    .map(|item| item.author.as_str())
                    .filter(|author| !author.trim().is_empty())
            })
            .unwrap_or_default();

        if author.is_empty() {
            String::new()
        } else {
            t!("details-by", "by {author}", author = author)
        }
    }

    fn categories_line(&self) -> String {
        let categories = self
            .details
            .as_ref()
            .map(|details| details.categories.clone())
            .or_else(|| {
                self.item
                    .as_ref()
                    .map(|item| item.display_categories.clone())
            })
            .unwrap_or_default();

        categories.join(" · ")
    }

    fn meta_line(&self) -> String {
        let mut parts = Vec::new();

        let downloads = self
            .details
            .as_ref()
            .and_then(|details| details.downloads)
            .or_else(|| self.item.as_ref().map(|item| item.downloads));

        if let Some(downloads) = downloads {
            parts.push(t!(
                "details-downloads",
                "{count} downloads",
                count = format_downloads(downloads)
            ));
        }

        if let Some(followers) = self
            .details
            .as_ref()
            .and_then(|details| details.followers)
            .filter(|followers| *followers > 0)
        {
            parts.push(t!(
                "details-followers",
                "{count} followers",
                count = format_downloads(followers)
            ));
        }

        if let Some(license) = self
            .details
            .as_ref()
            .and_then(|details| details.license.as_deref())
            .filter(|license| !license.trim().is_empty())
        {
            parts.push(t!(
                "details-license",
                "License: {license}",
                license = license
            ));
        }

        if let Some(host) = self.item.as_ref().map(|item| item.host.display_name()) {
            parts.push(host.to_string());
        }

        parts.join(" · ")
    }

    fn summary(&self) -> String {
        self.details
            .as_ref()
            .map(|details| details.summary.clone())
            .or_else(|| self.item.as_ref().map(|item| item.description.clone()))
            .unwrap_or_default()
    }

    fn description(&self) -> String {
        self.details
            .as_ref()
            .map(|details| details.description.clone())
            .unwrap_or_default()
    }

    fn website_url(&self) -> Option<String> {
        self.details
            .as_ref()
            .and_then(|details| details.website_url.clone())
            .or_else(|| self.item.as_ref().and_then(|item| item.website_url.clone()))
    }

    fn open(
        &mut self,
        item: Box<AssetItemData>,
        instance: Option<String>,
        sender: &ComponentSender<Self>,
    ) {
        self.item = Some(*item);
        self.instance = instance;
        self.installed = self
            .instance
            .as_deref()
            .and_then(|id| self.mgr.read().instance(id).cloned())
            .and_then(|instance| {
                let item = self.item.as_ref()?;
                let dir = instance.asset_dir(item.project_type)?;
                Some(installed_projects(&dir).contains(&(item.host, item.project_id.clone())))
            })
            .unwrap_or(false);
        self.details = None;
        self.icon_texture = None;
        self.gallery.clear();
        while let Some(child) = self.gallery_box.first_child() {
            self.gallery_box.remove(&child);
        }
        self.state = LoadState::Loading;
        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;

        let Some(item) = self.item.clone() else {
            return;
        };
        let client = self.client.clone();
        let cache_dir = self.cache_dir.clone();

        sender.oneshot_command(async move {
            let result = details::fetch(&client, &cache_dir, item.host, &item.project_id, false)
                .await
                .map_err(|err| err.to_string());

            DetailsCmdOutput::Loaded { request_id, result }
        });
    }

    fn load_images(&mut self, sender: &ComponentSender<Self>) {
        let details = self.details.clone().unwrap_or_default();
        let icon_url = details
            .icon_url
            .clone()
            .or_else(|| self.item.as_ref().and_then(|item| item.icon_url.clone()));

        let icon_cache = Arc::clone(&self.icon_cache);
        let sender_icon = sender.clone();
        let request_id = self.request_id;
        gtk::glib::spawn_future_local(async move {
            let texture = match icon_url {
                Some(url) => {
                    let cache = Arc::clone(&icon_cache);
                    relm4::spawn(async move { cache.load(&url).await })
                        .await
                        .ok()
                        .flatten()
                }
                None => None,
            };
            let _ = request_id;
            sender_icon.input(DetailsInput::IconLoaded(texture));
        });

        let urls: Vec<String> = details
            .gallery
            .into_iter()
            .take(MAX_GALLERY_IMAGES)
            .collect();

        // Download the screenshots concurrently and show each one as soon as it
        // is decoded, instead of waiting for the whole gallery.
        for url in urls {
            let client = self.client.clone();
            let sender_gallery = sender.clone();
            gtk::glib::spawn_future_local(async move {
                if let Ok(Some(texture)) =
                    relm4::spawn(async move { load_gallery(&client, &url).await }).await
                {
                    sender_gallery.input(DetailsInput::GalleryImage(texture));
                }
            });
        }
    }
}

#[relm4::component(pub)]
impl Component for DetailsPage {
    type Init = DetailsInit;
    type Output = DetailsOutput;
    type Input = DetailsInput;
    type CommandOutput = DetailsCmdOutput;

    view! {
        #[root]
        adw::ToolbarView {
            add_top_bar = &adw::HeaderBar {
                set_show_start_title_buttons: false,
                set_show_end_title_buttons: false,

                pack_end = &gtk::Button {
                    add_css_class: "suggested-action",
                    #[watch]
                    set_visible: model.item.is_some() && !model.installed,
                    #[watch]
                    set_sensitive: model.state == LoadState::Ready,

                    connect_clicked => DetailsInput::Install,

                    adw::ButtonContent {
                        set_icon_name: "folder-download-symbolic",
                        #[watch]
                        set_label: &t!("details-install", "Install"),
                    },
                },
            },

            #[wrap(Some)]
            set_content = &gtk::Stack {
                set_transition_type: gtk::StackTransitionType::Crossfade,
                set_transition_duration: 150,

                add_named[Some("loading")] = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 12,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,

                    adw::Spinner {
                        set_width_request: 32,
                        set_height_request: 32,
                    },

                    gtk::Label {
                        add_css_class: "dim-label",
                        #[watch]
                        set_label: &t!("details-loading", "Loading project page…"),
                    },
                },

                add_named[Some("error")] = &adw::StatusPage {
                    set_icon_name: Some("network-error-symbolic"),

                    #[watch]
                    set_title: &t!("details-error-title", "Could not load the project page"),

                    #[wrap(Some)]
                    set_child = &gtk::Button {
                        set_halign: gtk::Align::Center,
                        add_css_class: "pill",
                        set_label: &t!("download-button-retry", "Retry"),
                        connect_clicked => DetailsInput::Retry,
                    },
                },

                add_named[Some("content")] = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,

                    adw::Clamp {
                        set_maximum_size: 760,
                        set_margin_start: 24,
                        set_margin_end: 24,
                        set_margin_top: 24,
                        set_margin_bottom: 32,

                        gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 18,

                            gtk::Box {
                                set_spacing: 18,

                                gtk::Image {
                                    set_pixel_size: 72,
                                    set_valign: gtk::Align::Start,
                                    add_css_class: "project-icon",
                                    #[watch]
                                    set_paintable: model.icon_texture.as_ref(),
                                },

                                gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    set_spacing: 4,
                                    set_hexpand: true,

                                    gtk::Label {
                                        set_halign: gtk::Align::Start,
                                        set_wrap: true,
                                        add_css_class: "title-1",
                                        #[watch]
                                        set_label: &model.title(),
                                    },

                                    gtk::Label {
                                        set_halign: gtk::Align::Start,
                                        add_css_class: "dim-label",
                                        #[watch]
                                        set_label: &model.author_line(),
                                        #[watch]
                                        set_visible: !model.author_line().is_empty(),
                                    },

                                    gtk::Label {
                                        set_halign: gtk::Align::Start,
                                        add_css_class: "dim-label",
                                        add_css_class: "caption",
                                        set_wrap: true,
                                        #[watch]
                                        set_label: &model.categories_line(),
                                        #[watch]
                                        set_visible: !model.categories_line().is_empty(),
                                    },
                                },
                            },

                            gtk::Label {
                                set_halign: gtk::Align::Start,
                                add_css_class: "dim-label",
                                set_wrap: true,
                                #[watch]
                                set_label: &model.meta_line(),
                                #[watch]
                                set_visible: !model.meta_line().is_empty(),
                            },

                            gtk::Label {
                                set_halign: gtk::Align::Start,
                                set_wrap: true,
                                set_xalign: 0.0,
                                #[watch]
                                set_label: &model.summary(),
                                #[watch]
                                set_visible: !model.summary().is_empty(),
                            },

                            #[local_ref]
                            gallery_box -> gtk::Box {
                                set_orientation: gtk::Orientation::Vertical,
                                set_spacing: 8,
                            },

                            gtk::Separator {},

                            gtk::Label {
                                set_halign: gtk::Align::Start,
                                set_wrap: true,
                                set_selectable: true,
                                set_xalign: 0.0,
                                #[watch]
                                set_label: &model.description(),
                                #[watch]
                                set_visible: !model.description().is_empty(),
                            },

                            gtk::LinkButton {
                                set_halign: gtk::Align::Start,
                                add_css_class: "pill",
                                #[watch]
                                set_label: &t!("details-open-website", "Open Project Page"),
                                #[watch]
                                set_visible: model.website_url().is_some(),
                                #[watch]
                                set_uri: model.website_url().as_deref().unwrap_or_default(),
                            },
                        },
                    },
                },

                #[watch]
                set_visible_child_name: model.content_page(),
            },
        },
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let gallery_box = gtk::Box::new(gtk::Orientation::Vertical, 8);

        let model = DetailsPage {
            mgr: init.mgr,
            client: init.client,
            cache_dir: init.cache_dir,
            icon_cache: init.icon_cache,
            installed: false,
            item: None,
            instance: None,
            details: None,
            state: LoadState::Idle,
            request_id: 0,
            icon_texture: None,
            gallery_box,
            gallery: Vec::new(),
        };

        let gallery_box = &model.gallery_box;
        let widgets = view_output!();

        let _ = sender;
        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match msg {
            DetailsInput::Open { item, instance } => {
                self.open(item, instance, &sender);
            }
            DetailsInput::Retry => {
                if let Some(item) = self.item.clone() {
                    let instance = self.instance.clone();
                    self.open(Box::new(item), instance, &sender);
                }
            }
            DetailsInput::Install => {
                if let Some(item) = self.item.clone() {
                    let _ = sender.output(DetailsOutput::Install {
                        item: Box::new(item),
                        instance: self.instance.clone(),
                    });
                }
            }
            DetailsInput::IconLoaded(texture) => {
                self.icon_texture = texture;
            }
            DetailsInput::GalleryImage(texture) => {
                let image = gtk::Picture::for_paintable(&texture);
                image.set_content_fit(gtk::ContentFit::Contain);
                let width = 480;
                let height = if texture.width() > 0 {
                    (texture.height() as f64 * f64::from(width) / f64::from(texture.width()))
                        .round()
                        .max(1.0) as i32
                } else {
                    270
                };
                image.set_size_request(width, height);
                image.set_halign(gtk::Align::Start);
                image.add_css_class("gallery-image");
                self.gallery_box.append(&image);
                self.gallery.push(texture);
            }
        }
    }

    fn update_cmd(
        &mut self,
        msg: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match msg {
            DetailsCmdOutput::Loaded { request_id, result } => {
                if request_id != self.request_id {
                    return;
                }

                match result {
                    Ok(details) => {
                        self.details = Some(details);
                        self.state = LoadState::Ready;
                        self.load_images(&sender);
                    }
                    Err(err) => {
                        warn!("Failed to load project details: {err}");
                        self.state = LoadState::Error(err);
                    }
                }
            }
        }
    }
}

/// Load a gallery image at its original aspect ratio.
///
/// `IconCache` crops images to square icons, which is wrong for screenshots.
async fn load_gallery(client: &reqwest::Client, url: &str) -> Option<gdk::Texture> {
    let bytes = crate::cache::download_bytes(
        client,
        url,
        12 * 1024 * 1024,
        std::time::Duration::from_secs(30),
    )
    .await;
    let bytes = bytes?;
    let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (width, height) = image.dimensions();

    Some(
        gdk::MemoryTexture::new(
            width as i32,
            height as i32,
            gdk::MemoryFormat::R8g8b8a8,
            &gtk::glib::Bytes::from_owned(image.into_raw()),
            width as usize * 4,
        )
        .upcast(),
    )
}

impl DetailsPage {
    fn content_page(&self) -> &'static str {
        match self.state {
            LoadState::Idle | LoadState::Loading => "loading",
            LoadState::Error(_) => "error",
            LoadState::Ready => "content",
        }
    }
}

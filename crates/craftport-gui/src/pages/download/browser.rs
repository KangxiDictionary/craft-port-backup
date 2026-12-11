// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use craftport_core::{LauncherConfig, ModLoader, manager::InstanceManager};
use craftport_minecraft::{
    AssetFilterState, AssetItemData, ProjectHost, ProjectType, SearchIndex, VERSION_MANIFEST_URL,
    VersionManifest, curseforge, modrinth,
};
use gtk::{
    glib::{self, BoxedAnyObject},
    pango,
    prelude::*,
};

use relm4::{
    Component, ComponentParts, ComponentSender, RelmWidgetExt, SharedState, adw, tokio,
    typed_view::list::{RelmListItem, TypedListView},
};
use tracing::{debug, error, info, warn};

use crate::{
    i18n::LocalizeError,
    icon_cache::{CacheLookup, IconCache},
    icons::PageIcon,
    pages::LoadState,
    t,
};

const MIN_PAGE_SIZE: u32 = 10;
/// CurseForge rejects pages above 50, and larger requests are more likely to
/// trip either platform's rate limits.
const MAX_PAGE_SIZE: u32 = 50;
const CURSEFORGE_MAX_RESULTS: u32 = 10_000;

/// Label shown in the game version drop-down for "no filter".
fn all_versions_label() -> String {
    t!("download-browser-all-versions", "All versions")
}

#[derive(Clone)]
pub struct AssetRowItem {
    data: AssetItemData,
    icon_cache: Arc<IconCache>,
    selected: Rc<RefCell<HashSet<String>>>,
    installed: Rc<RefCell<HashSet<(ProjectHost, String)>>>,
    /// Live checkboxes, so a selection change never has to rebuild the list
    /// (rebuilding would reset the scroll position).
    checkboxes: Rc<RefCell<HashMap<String, gtk::CheckButton>>>,
    sender: ComponentSender<BrowserPage>,
    compact: bool,
}

pub struct AssetRowWidgets {
    icon: gtk::Image,
    /// There's no need to use a generation count and fight the Rust borrow checker.
    icon_task: Option<glib::JoinHandle<()>>,
    check: gtk::CheckButton,
    title: gtk::Label,
    author: gtk::Label,
    description: gtk::Label,
    categories: gtk::Label,
    installed: gtk::Box,
    installed_label: gtk::Label,
    downloads: gtk::Label,

    /// Project id currently bound to this recycled row widget.
    bound_project: Rc<RefCell<Option<String>>>,

    /// Suppresses signal callbacks while `bind()` is synchronizing widget state.
    is_binding: Rc<Cell<bool>>,

    /// Ensures signals are connected only once per widget slot.
    initialized: bool,
}

pub(crate) fn format_downloads(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}K", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

impl RelmListItem for AssetRowItem {
    type Root = gtk::Box;
    type Widgets = AssetRowWidgets;

    fn setup(_list_item: &gtk::ListItem) -> (Self::Root, Self::Widgets) {
        relm4::view! {
            root = gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 12,
                set_margin_all: 10,

                // Multi-selection checkbox. Clicking anywhere on the row toggles it.
                #[name = "check"]
                gtk::CheckButton {
                    set_valign: gtk::Align::Center,
                    set_can_focus: false,
                },

                // Left: project icon (64x64)
                #[name = "icon"]
                gtk::Image {
                    set_icon_name: Some(PageIcon::Mods.name()),
                    set_pixel_size: 64,
                    set_valign: gtk::Align::Center,
                    set_overflow: gtk::Overflow::Hidden,
                    add_css_class: "project-icon",
                },

                // Middle: Title + Author /Introduction /Category Tags
                gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 4,
                    set_hexpand: true,
                    set_valign: gtk::Align::Center,

                    // First line: title + author
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 8,

                        #[name = "title"]
                        gtk::Label {
                            set_halign: gtk::Align::Start,
                            add_css_class: "heading",
                            set_ellipsize: pango::EllipsizeMode::End,
                        },

                        #[name = "author"]
                        gtk::Label {
                            set_halign: gtk::Align::Start,
                            set_valign: gtk::Align::Baseline,
                            add_css_class: "dim-label",
                            add_css_class: "caption",
                            set_ellipsize: pango::EllipsizeMode::End,
                        },

                        // Shown when the resource is already installed in the bound instance.
                        #[name = "installed"]
                        gtk::Box {
                            set_halign: gtk::Align::Start,
                            set_valign: gtk::Align::Center,
                            set_spacing: 4,
                            add_css_class: "installed-badge",
                            set_visible: false,

                            gtk::Image {
                                set_icon_name: Some("object-select-symbolic"),
                                set_pixel_size: 12,
                            },

                            #[name = "installed_label"]
                            gtk::Label {
                                add_css_class: "caption",
                            },
                        },

                    },

                    // Second line: Single line introduction (beyond automatic ellipses)
                    #[name = "description"]
                    gtk::Label {
                        set_halign: gtk::Align::Start,
                        set_ellipsize: pango::EllipsizeMode::End,
                        set_lines: 1,
                        add_css_class: "dim-label",
                    },

                    // The third line: classification and loader tags (for example: fabric · optimization)
                    #[name = "categories"]
                    gtk::Label {
                        set_halign: gtk::Align::Start,
                        set_ellipsize: pango::EllipsizeMode::End,
                        add_css_class: "caption",
                        add_css_class: "accent",
                    },

                },

                // Right: download volume + right arrow
                gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 6,
                    set_valign: gtk::Align::Center,

                    gtk::Image {
                        set_icon_name: Some("folder-download-symbolic"),
                        add_css_class: "dim-label",
                    },

                    #[name = "downloads"]
                    gtk::Label {
                        add_css_class: "dim-label",
                        add_css_class: "caption",
                        add_css_class: "numeric",
                    },

                    gtk::Image {
                        set_icon_name: Some("go-next-symbolic"),
                        add_css_class: "dim-label",
                        set_margin_start: 4,
                    },

                },

            }
        }

        (
            root,
            AssetRowWidgets {
                icon,
                icon_task: None,
                check,
                title,
                author,
                description,
                categories,
                installed,
                installed_label,
                downloads,
                bound_project: Rc::new(RefCell::new(None)),
                is_binding: Rc::new(Cell::new(false)),
                initialized: false,
            },
        )
    }

    fn bind(&mut self, widgets: &mut Self::Widgets, _root: &mut Self::Root) {
        if !widgets.initialized {
            widgets.initialized = true;

            widgets.check.connect_toggled({
                let sender = self.sender.clone();
                let bound_project = Rc::clone(&widgets.bound_project);
                let is_binding = Rc::clone(&widgets.is_binding);

                move |button| {
                    if is_binding.get() {
                        return;
                    }

                    if let Some(project_id) = bound_project.borrow().clone() {
                        sender.input(BrowserInput::ToggleSelect {
                            project_id,
                            selected: button.is_active(),
                        });
                    }
                }
            });
        }

        widgets.is_binding.set(true);
        *widgets.bound_project.borrow_mut() = Some(self.data.project_id.clone());
        self.checkboxes
            .borrow_mut()
            .insert(self.data.project_id.clone(), widgets.check.clone());

        widgets.title.set_label(&self.data.title);
        // Hide if there is no author (does this actually happen?)
        if self.data.author.is_empty() {
            widgets.author.set_visible(false);
        } else {
            widgets.author.set_visible(true);
            widgets
                .author
                .set_label(&format!("by {}", self.data.author));
        }

        widgets.description.set_label(&self.data.description);

        if self.data.display_categories.is_empty() {
            widgets.categories.set_visible(false);
        } else {
            widgets.categories.set_visible(true);
            widgets
                .categories
                .set_label(&self.data.display_categories.join(" · "));
        }

        let is_installed = self
            .installed
            .borrow()
            .contains(&(self.data.host, self.data.project_id.clone()));

        widgets.installed.set_visible(is_installed);
        widgets
            .installed_label
            .set_label(&t!("download-browser-installed", "Installed"));

        widgets
            .downloads
            .set_label(&format_downloads(self.data.downloads));

        widgets
            .check
            .set_active(self.selected.borrow().contains(&self.data.project_id));

        let placeholder_icon = PageIcon::Mods.name();

        if let Some(url) = self.data.icon_url.as_deref().filter(|u| !u.is_empty()) {
            match self.icon_cache.get(url) {
                CacheLookup::Hit(tex) => widgets.icon.set_paintable(Some(&tex)),
                CacheLookup::Failed => widgets.icon.set_icon_name(Some(placeholder_icon)),
                CacheLookup::Miss => {
                    widgets.icon.set_icon_name(Some(placeholder_icon));
                    let cache = Arc::clone(&self.icon_cache);
                    let url = url.to_string();
                    let icon_weak = widgets.icon.downgrade();

                    widgets.icon_task = Some(glib::spawn_future_local(async move {
                        let texture = relm4::spawn(async move { cache.load(&url).await })
                            .await
                            .ok()
                            .flatten();

                        if let (Some(icon), Some(tex)) = (icon_weak.upgrade(), texture) {
                            icon.set_paintable(Some(&tex));
                        }
                    }));
                }
            }
        } else {
            // placeholder icon
            widgets.icon.set_icon_name(Some(placeholder_icon));
        }

        if self.compact {
            widgets.description.set_visible(false);
            widgets.categories.set_visible(false);
            widgets.icon.set_pixel_size(32);
        } else {
            widgets.icon.set_pixel_size(64);
        }

        widgets.is_binding.set(false);
    }

    fn unbind(&mut self, widgets: &mut Self::Widgets, _root: &mut Self::Root) {
        if let Some(handle) = widgets.icon_task.take() {
            handle.abort();
        }
        if let Some(project_id) = widgets.bound_project.borrow_mut().take() {
            self.checkboxes.borrow_mut().remove(&project_id);
        }
        widgets.icon.set_icon_name(Some(PageIcon::Mods.name()));
    }
}

pub struct BrowserPage {
    config: Arc<SharedState<LauncherConfig>>,
    client: reqwest::Client,
    cache_dir: PathBuf,
    filter: AssetFilterState,
    total_hits: u32,
    list_view: TypedListView<AssetRowItem, gtk::SingleSelection>,
    page_adjustment: gtk::Adjustment,
    page_button: gtk::MenuButton,
    state: LoadState,
    /// Page change in flight; the list stays visible and the clicked button spins.
    paging: Option<PageDirection>,
    request_id: u64,
    icon_cache: Arc<IconCache>,
    /// Whether rows use the compact layout.
    compact: bool,

    /// Items selected for installation, in selection order.
    selected: Vec<AssetItemData>,
    selected_ids: Rc<RefCell<HashSet<String>>>,
    /// Last loaded page, used to resolve a toggled project id back to its data.
    current_items: Vec<AssetItemData>,
    /// Projects already present in the instance the browser is bound to.
    installed: Rc<RefCell<HashSet<(ProjectHost, String)>>>,

    /// Game versions offered in the filter drop-down (`None` = all versions).
    version_choices: Vec<String>,
    version_model: gtk::StringList,

    /// Instances the selection can be inspected against ("installed" badges).
    mgr: Arc<SharedState<InstanceManager>>,
    instance_model: gtk::StringList,
    instance_ids: Vec<String>,
    /// `None` means "no instance selected".
    target_instance: Option<String>,

    /// Live checkboxes keyed by project id.
    checkboxes: Rc<RefCell<HashMap<String, gtk::CheckButton>>>,

    selection_label: gtk::Label,
    selection_announced: bool,
    /// Anchor for Shift+Up/Down range selection.
    range_anchor: Option<usize>,
    sender: ComponentSender<BrowserPage>,
}

/// Which pagination button started the current page load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageDirection {
    Prev,
    Next,
}

/// Instance the browser is bound to, including the filters it implies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetInstance {
    pub id: String,
    pub game_version: String,
    pub loader: Option<String>,
}

pub struct BrowserInit {
    pub project_type: ProjectType,
    pub installed_events: tokio::sync::broadcast::Sender<crate::install::InstalledResource>,
    pub config: Arc<SharedState<LauncherConfig>>,
    pub mgr: Arc<SharedState<InstanceManager>>,
    pub client: reqwest::Client,
    pub cache_dir: PathBuf,
    pub icon_cache: Arc<IconCache>,
}

#[derive(Debug)]
pub enum BrowserInput {
    HostChanged(ProjectHost),
    QueryChanged(String),
    LoaderChanged(Option<String>),
    GameVersionChanged(usize),
    SortChanged(SearchIndex),
    FirstPage,
    PrevPage,
    NextPage,
    LastPage,
    GoToPage,
    /// Keyboard: toggle selection of the current row.
    KeyboardToggle,
    /// Keyboard: open details of the current row.
    KeyboardOpen,
    /// Keyboard: move the current row by this many places.
    KeyboardMove(i32),
    /// Keyboard: extend the selection range by this many places.
    KeyboardRange(i32),
    /// Keyboard: select every row on the current page.
    KeyboardSelectAll,
    /// Keyboard: clear the selection.
    KeyboardClear,
    /// Keyboard: move focus from the search field back to the list.
    KeyboardFocusList,
    /// Keyboard: scroll the list to its top or bottom.
    KeyboardScroll(bool),
    RefreshForce,
    ToggleSelect {
        project_id: String,
        selected: bool,
    },
    /// A row was activated: open the resource on the review page.
    OpenItem(String),
    /// The "install for instance" selector changed (index 0 = none).
    TargetInstanceChanged(usize),
    /// Programmatically select the target instance (e.g. opened from an
    /// instance page).
    SelectTargetInstance(Option<TargetInstance>),
    /// The instance list changed.
    InstancesUpdated,
    ClearSelection,
    CommitSelection,
    /// Update the "installed" badges for the instance the browser is bound to.
    SetInstalled(HashSet<(ProjectHost, String)>),
    EnsureLoaded,
    Refresh,
}

#[derive(Debug, Clone)]
pub enum BrowserOutput {
    /// The user confirmed a selection and wants to review/install it.
    Install {
        items: Vec<AssetItemData>,
        /// Instance the user picked in the browser, if any.
        instance: Option<String>,
    },
    /// A row was activated: show the project details page.
    OpenDetails {
        item: AssetItemData,
        instance: Option<String>,
    },
    ShowToast(String),
    /// Selection changed; used to hide the bottom navigation bar.
    SelectionChanged(bool),
}

#[derive(Debug)]
pub enum BrowserCmdOutput {
    SearchLoaded {
        request_id: u64,
        result: Result<(Vec<AssetItemData>, u32), String>,
    },
    VersionsLoaded {
        result: Result<Vec<String>, String>,
    },
    /// A resource was installed successfully; clear its selection if it belongs
    /// to the instance this browser is bound to.
    ResourceInstalled(crate::install::InstalledResource),
}

impl BrowserPage {
    fn is_loading(&self) -> bool {
        self.state.is_loading()
    }

    fn content_page(&self) -> &'static str {
        if self.paging.is_some() && !self.list_view.is_empty() {
            return "list";
        }

        let is_empty = self.list_view.is_empty();
        self.state.content_page(is_empty)
    }

    fn error_message(&self) -> &str {
        self.state.error_message()
    }

    fn has_selection(&self) -> bool {
        !self.selected.is_empty()
    }

    /// The row keyboard actions operate on.
    fn current_position(&self) -> Option<usize> {
        if self.current_items.is_empty() {
            return None;
        }

        let selected = self.list_view.selection_model.selected();
        let position = if selected == gtk::INVALID_LIST_POSITION {
            0
        } else {
            selected as usize
        };

        (position < self.current_items.len()).then_some(position)
    }

    /// Scroll the list to the top after a page or filter change. The idle
    /// callback runs once the new rows have been allocated, so the adjustment
    /// is not restored by the list view afterwards.
    fn scroll_to_top(&self) {
        // The list is wrapped in a box together with the pager, so the
        // scrolled window owns the adjustment the user actually moves.
        let Some(scrolled) = self
            .list_view
            .view
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_then(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
        else {
            return;
        };

        let adjustment = scrolled.vadjustment();
        let view = self.list_view.view.clone();

        // Wait for the new rows to be laid out before measuring the start.
        let adjustment_start = adjustment.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(16), move || {
            let start = adjustment_start.value();

            if start <= 0.5 {
                adjustment_start.set_value(0.0);
                return;
            }

            let started = std::time::Instant::now();
            let duration = std::time::Duration::from_millis(240);
            let adjustment_anim = adjustment_start.clone();
            let view_anim = view.clone();

            gtk::glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
                let progress = (started.elapsed().as_secs_f64() / duration.as_secs_f64()).min(1.0);
                // Ease out so the last rows visibly settle instead of jumping.
                let eased = 1.0 - (1.0 - progress).powi(3);
                adjustment_anim.set_value(start * (1.0 - eased));

                if progress >= 1.0 {
                    adjustment_anim.set_value(0.0);
                    view_anim.scroll_to(0, gtk::ListScrollFlags::NONE, None);
                    gtk::glib::ControlFlow::Break
                } else {
                    gtk::glib::ControlFlow::Continue
                }
            });
        });

        // The page may finish allocating after the animation; make sure the
        // final position is still the top.
        let adjustment_check = adjustment.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(450), move || {
            if adjustment_check.value() > 0.5 {
                adjustment_check.set_value(0.0);
            }
        });
    }

    fn announce_selection(&mut self, sender: &ComponentSender<Self>) {
        let selected = self.has_selection();

        if selected != self.selection_announced {
            self.selection_announced = selected;
            let _ = sender.output(BrowserOutput::SelectionChanged(selected));
        }
    }

    fn clamp_total_hits(host: ProjectHost, total_count: u32) -> u32 {
        match host {
            ProjectHost::Modrinth => total_count,
            ProjectHost::CurseForge => total_count.min(CURSEFORGE_MAX_RESULTS),
        }
    }

    fn spawn_search(
        &mut self,
        sender: &ComponentSender<Self>,
        offset: u32,
        force_refresh: bool,
        page: Option<PageDirection>,
    ) {
        self.paging = page;
        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;

        self.state = LoadState::Loading;
        // Since the bottom navigation bar is hidden during loading and error states,
        // incorrect page numbers won't be displayed, so there's no need to wait until completion to update.
        self.filter.offset = offset;
        self.sync_page_adjustment();
        let client = self.client.clone();
        let cache_dir = self.cache_dir.clone();
        let download_source = self.config.read().download_source;
        let filter = self.filter.clone();

        sender.oneshot_command(async move {
            let result = match filter.host {
                ProjectHost::Modrinth => {
                    let params = modrinth::SearchParams::from(&filter);
                    modrinth::SearchResponse::fetch_with_cache(
                        &client,
                        &params,
                        &cache_dir,
                        download_source,
                        force_refresh,
                    )
                    .await
                    .map(|resp| {
                        let items = resp.hits.into_iter().map(AssetItemData::from).collect();
                        (
                            items,
                            Self::clamp_total_hits(ProjectHost::Modrinth, resp.total_hits),
                        )
                    })
                    .map_err(|e| e.to_i18n())
                }
                ProjectHost::CurseForge => {
                    let params = curseforge::SearchParams::from(&filter);
                    curseforge::SearchResponse::fetch_with_cache(
                        &client,
                        &params,
                        &cache_dir,
                        force_refresh,
                    )
                    .await
                    .map(|resp| {
                        let items = resp.data.into_iter().map(AssetItemData::from).collect();
                        let total_hits = Self::clamp_total_hits(
                            ProjectHost::CurseForge,
                            resp.pagination.total_count,
                        );
                        (items, total_hits)
                    })
                    .map_err(|e| e.to_i18n())
                }
            };

            BrowserCmdOutput::SearchLoaded { request_id, result }
        });
    }

    /// Load the Minecraft versions used by the filter drop-down.
    fn spawn_version_list(&self, sender: &ComponentSender<Self>) {
        let client = self.client.clone();
        let cache_dir = self.cache_dir.clone();
        let download_source = self.config.read().download_source;

        sender.oneshot_command(async move {
            let result = VersionManifest::fetch_with_cache(
                &client,
                VERSION_MANIFEST_URL,
                &cache_dir,
                download_source,
                false,
            )
            .await
            .map(|manifest| {
                manifest
                    .versions
                    .into_iter()
                    .filter(|version| {
                        matches!(
                            version.version_type,
                            craftport_minecraft::VersionType::Release
                        )
                    })
                    .map(|version| version.id)
                    .collect::<Vec<_>>()
            })
            .map_err(|err| err.to_i18n());

            BrowserCmdOutput::VersionsLoaded { result }
        });
    }

    fn page_size(&self) -> u32 {
        self.filter.limit.max(1)
    }

    fn current_page(&self) -> u32 {
        (self.filter.offset / self.page_size()).saturating_add(1)
    }

    fn total_pages(&self) -> u32 {
        if self.total_hits == 0 {
            return 0;
        }

        self.total_hits.div_ceil(self.page_size())
    }

    fn sync_page_adjustment(&self) {
        let total = self.total_pages().max(1);
        self.page_adjustment.set_upper(total as f64);
        self.page_adjustment
            .set_value(self.current_page().min(total) as f64);
    }

    fn current_page_display(&self) -> String {
        if self.total_hits == 0 {
            return "0 / 0".to_string();
        }

        format!("{} / {}", self.current_page(), self.total_pages())
    }

    fn can_go_prev(&self) -> bool {
        !self.is_loading() && self.filter.offset > 0
    }

    fn can_go_next(&self) -> bool {
        !self.is_loading() && self.filter.offset.saturating_add(self.filter.limit) < self.total_hits
    }

    fn selection_summary(&self) -> String {
        t!(
            "download-browser-selection-count",
            "{count} selected",
            count = self.selected.len()
        )
    }

    /// Drop every selected item and uncheck the visible rows.
    fn clear_selection(&mut self) {
        self.selected.clear();
        self.selected_ids.borrow_mut().clear();

        let checkboxes: Vec<gtk::CheckButton> =
            self.checkboxes.borrow().values().cloned().collect();
        for checkbox in checkboxes {
            checkbox.set_active(false);
        }

        self.selection_label.set_label(&self.selection_summary());
    }

    /// Drop a single item from the selection (used after a successful install).
    fn remove_selected(&mut self, host: ProjectHost, project_id: &str) -> bool {
        let before = self.selected.len();
        self.selected
            .retain(|item| !(item.host == host && item.project_id == project_id));
        self.selected_ids.borrow_mut().remove(project_id);

        let checkbox = self.checkboxes.borrow().get(project_id).cloned();
        if let Some(checkbox) = checkbox {
            checkbox.set_active(false);
        }

        self.selection_label.set_label(&self.selection_summary());
        self.selected.len() != before
    }

    /// Rebuild the virtual list from `current_items` so the checkboxes match the
    /// selection set again.
    fn rebuild_list(&mut self) {
        self.list_view.clear();
        self.checkboxes.borrow_mut().clear();
        self.list_view
            .extend_from_iter(self.current_items.iter().map(|data| AssetRowItem {
                data: data.clone(),
                icon_cache: Arc::clone(&self.icon_cache),
                selected: Rc::clone(&self.selected_ids),
                installed: Rc::clone(&self.installed),
                checkboxes: Rc::clone(&self.checkboxes),
                sender: self.sender.clone(),
                compact: self.compact,
            }));
    }

    /// Index of the selected install target in the drop-down (0 = none).
    fn selected_instance_index(&self) -> u32 {
        match self.target_instance.as_deref() {
            None => 0,
            Some(id) => self
                .instance_ids
                .iter()
                .position(|candidate| candidate == id)
                .map_or(0, |index| index.saturating_add(1) as u32),
        }
    }

    /// Rebuild the "install for instance" choices, keeping the current selection
    /// when that instance still exists.
    fn refresh_instances(&mut self) {
        let mgr = self.mgr.read();
        let mut labels = vec![t!("download-browser-instance-none", "No instance")];
        let mut ids = Vec::new();
        let needs_loader = self.supports_loader();

        for instance in &mgr.instances {
            // A vanilla instance cannot load mods, so it is not a useful target
            // for the mod / modpack browser.
            if needs_loader && instance.config.mod_loader == ModLoader::Vanilla {
                continue;
            }

            labels.push(instance.config.name.clone());
            ids.push(instance.id().to_string());
        }

        drop(mgr);

        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();

        if self.instance_model.n_items() as usize != labels.len()
            || !(0..self.instance_model.n_items()).all(|index| {
                self.instance_model
                    .string(index)
                    .is_some_and(|value| value.as_str() == refs[index as usize])
            })
        {
            self.instance_model
                .splice(0, self.instance_model.n_items(), &refs);
        }

        self.instance_ids = ids;

        if let Some(target) = self.target_instance.as_deref()
            && !self.instance_ids.iter().any(|id| id == target)
        {
            self.target_instance = None;
        }
    }

    /// Apply the instance's game version and loader as browse filters.
    ///
    /// Returns whether the filters changed (and a new search is needed).
    /// Whether resources of the current type are filtered by mod loader.
    fn supports_loader(&self) -> bool {
        matches!(
            self.filter.project_type,
            ProjectType::Mod | ProjectType::Modpack
        )
    }

    /// Build the binding for an instance id.
    fn lookup_target(&self, id: &str) -> Option<TargetInstance> {
        self.mgr.read().instance(id).map(|instance| TargetInstance {
            id: id.to_string(),
            game_version: instance.config.game_version.clone(),
            loader: instance
                .config
                .mod_loader
                .as_modrinth_loader()
                .map(str::to_string),
        })
    }

    /// Select an install target and keep the browse filters in sync.
    fn select_target(&mut self, sender: &ComponentSender<Self>, target: Option<TargetInstance>) {
        // Accept an explicit binding even before the instance list has been
        // read; it comes from the application, which already resolved it.
        let target = target.filter(|target| {
            self.instance_ids.is_empty()
                || self.instance_ids.iter().any(|known| known == &target.id)
        });

        let target_changed =
            self.target_instance.as_deref() != target.as_ref().map(|target| target.id.as_str());

        // Resource packs and shaders have no loader facet; sending one would
        // filter their search results down to almost nothing.
        let loader = target.as_ref().and_then(|target| {
            if self.supports_loader() {
                target.loader.clone()
            } else {
                None
            }
        });
        let version = target.as_ref().map(|target| target.game_version.clone());

        let filters_changed = self.filter.game_version != version || self.filter.loader != loader;

        self.filter.game_version = version;
        self.filter.loader = loader;
        self.target_instance = target.map(|target| target.id);

        if target_changed {
            debug!("Browser target changed: {:?}", self.target_instance);
            // Selections belong to the instance they were made for.
            self.clear_selection();
            self.refresh_installed();
        }

        if filters_changed {
            self.spawn_search(sender, 0, false, None);
        }
    }

    /// Recompute the "installed" badges for the selected target instance.
    fn refresh_installed(&mut self) {
        let installed = self
            .target_instance
            .as_deref()
            .and_then(|id| {
                self.mgr.read().instance(id).map(|instance| {
                    craftport_core::resources::installed_projects(&instance.mods_dir())
                })
            })
            .unwrap_or_default();

        *self.installed.borrow_mut() = installed;
        self.rebuild_list();
    }

    /// Index of the current game version filter in the drop-down model.
    fn selected_version_index(&self) -> u32 {
        match self.filter.game_version.as_deref() {
            None => 0,
            Some(version) => self
                .version_choices
                .iter()
                .position(|candidate| candidate == version)
                .map_or(0, |index| index.saturating_add(1) as u32),
        }
    }
}

#[relm4::component(pub)]
impl Component for BrowserPage {
    type Init = BrowserInit;
    type Input = BrowserInput;
    type Output = BrowserOutput;
    type CommandOutput = BrowserCmdOutput;

    view! {
        #[root]
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,

            // Top search and filter bar
            adw::Clamp {
                set_maximum_size: 720,
                set_margin_top: 24,
                set_margin_start: 12,
                set_margin_end: 12,

                gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 12,
                    // Host switcher + Search entry + Refresh button

                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 8,

                        gtk::SearchEntry {
                            set_hexpand: true,
                            set_search_delay: 800,
                            #[watch]
                            set_placeholder_text: Some(&t!("download-browser-search-projects","Search projects...")),
                            connect_search_changed[sender] => move |entry| {
                                sender.input(BrowserInput::QueryChanged(entry.text().to_string()));
                            },
                            connect_activate[sender] => move |entry| {
                                sender.input(BrowserInput::QueryChanged(entry.text().to_string()));
                            },
                        },

                        adw::ToggleGroup {
                            connect_active_name_notify[sender] => move |group| {
                                let host = match group.active_name().as_deref() {
                                    Some("curseforge") => ProjectHost::CurseForge,
                                    _ => ProjectHost::Modrinth,
                                };
                                sender.input(BrowserInput::HostChanged(host));
                            },

                            #[wrap(Clone::clone)]
                            add = &adw::Toggle {
                                set_name: Some("modrinth"),
                                set_label: Some("Modrinth"),
                            },

                            #[wrap(Clone::clone)]
                            add = &adw::Toggle {
                                set_name: Some("curseforge"),
                                set_label: Some("CurseForge"),
                            },

                            set_active_name: Some("modrinth"),

                        },

                        gtk::Button {
                            set_icon_name: "view-refresh-symbolic",
                            #[watch]
                            set_tooltip_text: Some(&t!("download-browser-refresh-list","Refresh list")),
                            #[watch]
                            set_sensitive: !model.is_loading(),
                            connect_clicked => BrowserInput::RefreshForce,
                        },

                    },

                    // Sort / game version / loader / instance selectors, evenly
                    // spread across the same width as the search row.
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 8,
                        set_homogeneous: true,
                        set_hexpand: true,
                        gtk::DropDown {
                            #[watch]
                            #[block_signal(sort_handler)]
                            set_model: Some(&gtk::StringList::new(&[
                                &t!("download-browser-sort-relevance", "Relevance"),
                                &t!("download-browser-sort-downloads", "Downloads"),
                                &t!("download-browser-sort-follows", "Follows"),
                                &t!("download-browser-sort-newest", "Newest"),
                                &t!("download-browser-sort-updated", "Updated"),
                            ])),

                            #[watch]
                            #[block_signal(sort_handler)]
                            set_selected: match model.filter.sort_by {
                                SearchIndex::Relevance => 0,
                                SearchIndex::Downloads => 1,
                                SearchIndex::Follows => 2,
                                SearchIndex::Newest => 3,
                                SearchIndex::Updated => 4,
                            },

                            connect_selected_notify[sender] => move |dd| {
                                let sort = match dd.selected() {
                                    1 => SearchIndex::Downloads,
                                    2 => SearchIndex::Follows,
                                    3 => SearchIndex::Newest,
                                    4 => SearchIndex::Updated,
                                    _ => SearchIndex::Relevance,
                                };
                                sender.input(BrowserInput::SortChanged(sort));
                            } @sort_handler,
                        },

                        gtk::DropDown {
                            #[watch]
                            #[block_signal(version_handler)]
                            set_model: Some(&model.version_model),

                            #[watch]
                            #[block_signal(version_handler)]
                            set_selected: model.selected_version_index(),

                            #[watch]
                            set_tooltip_text: Some(&t!(
                                "download-browser-game-version-tooltip",
                                "Filter by Minecraft version"
                            )),

                            connect_selected_notify[sender] => move |dd| {
                                sender.input(BrowserInput::GameVersionChanged(dd.selected() as usize));
                            } @version_handler,
                        },

                        gtk::DropDown {
                            #[watch]
                            #[block_signal(loader_handler)]
                            set_model: Some(&gtk::StringList::new(&[
                                &t!("download-browser-loader-all", "All Loaders"),
                                "Fabric",
                                "Forge",
                                "NeoForge",
                                "Quilt",
                            ])),

                            #[watch]
                            #[block_signal(loader_handler)]
                            set_selected: match model.filter.loader.as_deref() {
                                Some("fabric") => 1,
                                Some("forge") => 2,
                                Some("neoforge") => 3,
                                Some("quilt") => 4,
                                _ => 0,
                            },

                            #[watch]
                            set_visible: matches!(model.filter.project_type, ProjectType::Mod | ProjectType::Modpack),
                            connect_selected_notify[sender] => move |dd| {
                                let loader = match dd.selected() {
                                    1 => Some("fabric".to_string()),
                                    2 => Some("forge".to_string()),
                                    3 => Some("neoforge".to_string()),
                                    4 => Some("quilt".to_string()),
                                    _ => None,
                                };
                                sender.input(BrowserInput::LoaderChanged(loader));
                            } @loader_handler,
                        },

                        // Which instance the "installed" badges refer to.
                        gtk::DropDown {
                            #[watch]
                            #[block_signal(instance_handler)]
                            set_model: Some(&model.instance_model),

                            #[watch]
                            #[block_signal(instance_handler)]
                            set_selected: model.selected_instance_index(),

                            #[watch]
                            set_visible: !matches!(model.filter.project_type, ProjectType::Modpack),

                            #[watch]
                            set_tooltip_text: Some(&t!(
                                "download-browser-instance-tooltip",
                                "Show which resources are already installed in this instance"
                            )),

                            connect_selected_notify[sender] => move |dd| {
                                let index = dd.selected();
                                if index != gtk::INVALID_LIST_POSITION {
                                    sender.input(BrowserInput::TargetInstanceChanged(index as usize));
                                }
                            } @instance_handler,
                        },

                    },

                },

            },

            // Middle: Content area (loading / empty / error / virtualized project list)
            gtk::Stack {
                set_vexpand: true,
                set_transition_type: gtk::StackTransitionType::Crossfade,
                set_transition_duration: 150,

                add_named[Some("loading")] = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    set_spacing: 12,

                    adw::Spinner {
                        set_width_request: 32,
                        set_height_request: 32,
                    },

                    gtk::Label {
                        add_css_class: "dim-label",
                        #[watch]
                        set_label: &t!("download-browser-loading", "Searching projects..."),
                    },
                },

                add_named[Some("empty")] = &adw::StatusPage {
                    add_css_class: "compact",
                    set_icon_name: Some("edit-find-symbolic"),
                    #[watch]
                    set_title: &t!("download-browser-empty-title", "No Results Found"),
                    #[watch]
                    set_description: Some(&t!(
                        "download-browser-empty-description",
                        "Try a different search term or filter"
                    )),
                },

                add_named[Some("error")] = &adw::StatusPage {
                    add_css_class: "compact",
                    set_icon_name: Some("network-error-symbolic"),
                    #[watch]
                    set_title: &t!("download-browser-error-title", "Failed to Load Projects"),
                    #[watch]
                    set_description: Some(&gtk::glib::markup_escape_text(model.error_message())),

                    #[wrap(Some)]
                    set_child = &gtk::Button {
                        set_halign: gtk::Align::Center,
                        add_css_class: "pill",
                        add_css_class: "suggested-action",
                        #[watch]
                        set_label: &t!("download-button-retry", "Retry"),
                        connect_clicked => BrowserInput::RefreshForce,
                    },
                },

                add_named[Some("list")] = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    set_margin_top: 12,
                    set_margin_bottom: 12,

                    #[name = "list_clamp"]
                    adw::Clamp {
                        set_maximum_size: 720,
                        set_margin_start: 12,
                        set_margin_end: 12,

                        #[name = "list_box"]
                        gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,

                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_halign: gtk::Align::Center,
                        set_spacing: 6,
                        set_margin_top: 8,
                        set_margin_bottom: 8,

                        gtk::Button {
                            add_css_class: "flat",
                            set_icon_name: "go-first-symbolic",
                            set_tooltip_text: Some(&t!("download-browser-first-page", "First page")),
                            #[watch]
                            set_sensitive: model.paging.is_none() && model.can_go_prev(),
                            connect_clicked => BrowserInput::FirstPage,
                        },

                        gtk::Button {
                            #[watch]
                            set_sensitive: model.paging.is_none() && model.can_go_prev(),
                            connect_clicked => BrowserInput::PrevPage,

                            gtk::Stack {
                                add_named[Some("icon")] = &gtk::Image {
                                    set_icon_name: Some("go-previous-symbolic"),
                                },

                                add_named[Some("spinner")] = &adw::Spinner {
                                    set_width_request: 16,
                                    set_height_request: 16,
                                },

                                // Set after adding the children so the initial
                                // evaluation does not warn about missing names.
                                #[watch]
                                set_visible_child_name: if model.paging == Some(PageDirection::Prev) {
                                    "spinner"
                                } else {
                                    "icon"
                                },
                            },
                        },

                        #[name = "page_button"]
                        gtk::MenuButton {
                            add_css_class: "flat",
                            #[watch]
                            set_label: &model.current_page_display(),
                            set_tooltip_text: Some(&t!("download-browser-go-to-page", "Go to page")),
                            #[watch]
                            set_sensitive: model.total_hits > 0,

                            #[wrap(Some)]
                            set_popover = &gtk::Popover {
                                gtk::Box {
                                    set_orientation: gtk::Orientation::Horizontal,
                                    set_spacing: 6,
                                    set_margin_top: 6,
                                    set_margin_bottom: 6,
                                    set_margin_start: 6,
                                    set_margin_end: 6,

                                    gtk::SpinButton {
                                        set_adjustment: &model.page_adjustment,
                                        set_numeric: true,
                                        set_digits: 0,
                                        set_width_chars: 4,
                                        connect_activate[sender] => move |_| {
                                            sender.input(BrowserInput::GoToPage);
                                        },
                                    },

                                    gtk::Button {
                                        set_label: &t!("download-browser-go", "Go"),
                                        add_css_class: "suggested-action",
                                        connect_clicked[sender] => move |_| {
                                            sender.input(BrowserInput::GoToPage);
                                        },
                                    },
                                },
                            },
                        },

                        gtk::Button {
                            #[watch]
                            set_sensitive: model.paging.is_none() && model.can_go_next(),
                            connect_clicked => BrowserInput::NextPage,

                            gtk::Stack {
                                add_named[Some("icon")] = &gtk::Image {
                                    set_icon_name: Some("go-next-symbolic"),
                                },

                                add_named[Some("spinner")] = &adw::Spinner {
                                    set_width_request: 16,
                                    set_height_request: 16,
                                },

                                #[watch]
                                set_visible_child_name: if model.paging == Some(PageDirection::Next) {
                                    "spinner"
                                } else {
                                    "icon"
                                },
                            },
                        },

                        gtk::Button {
                            add_css_class: "flat",
                            set_icon_name: "go-last-symbolic",
                            set_tooltip_text: Some(&t!("download-browser-last-page", "Last page")),
                            #[watch]
                            set_sensitive: model.paging.is_none() && model.can_go_next(),
                            connect_clicked => BrowserInput::LastPage,
                        },
                    },
                        },
                    },
                },

                #[watch]
                set_visible_child_name: model.content_page(),
            },
            // Bottom: contextual selection bar (GNOME HIG: contextual action bar)
            #[name = "action_bar"]
            gtk::ActionBar {
                #[watch]
                set_revealed: model.has_selection(),
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        init.config
            .subscribe(sender.input_sender(), |_| BrowserInput::Refresh);

        {
            let mut installed = init.installed_events.subscribe();
            sender.command(move |out, shutdown| {
                shutdown
                    .register(async move {
                        loop {
                            match installed.recv().await {
                                Ok(event) => {
                                    if out
                                        .send(BrowserCmdOutput::ResourceInstalled(event))
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                    continue;
                                }
                                Err(_) => break,
                            }
                        }
                    })
                    .drop_on_shutdown()
            });
        }
        init.mgr
            .subscribe(sender.input_sender(), |_| BrowserInput::InstancesUpdated);

        let checkboxes: Rc<RefCell<HashMap<String, gtk::CheckButton>>> =
            Rc::new(RefCell::new(HashMap::new()));

        let list_view: TypedListView<AssetRowItem, gtk::SingleSelection> = TypedListView::new();
        list_view.selection_model.set_autoselect(false);
        list_view.selection_model.set_can_unselect(true);
        list_view.view.add_css_class("navigation-sidebar");
        list_view.view.set_single_click_activate(true);
        list_view.view.set_vexpand(false);
        list_view.view.set_valign(gtk::Align::Start);

        // Activating a row opens the resource; the checkbox is the multi-select
        // control. Neither rebuilds the list, so the scroll position survives.
        list_view.view.connect_activate({
            let sender = sender.clone();

            move |view, position| {
                let project_id = view
                    .model()
                    .and_then(|model| model.item(position))
                    .and_then(|object| object.downcast::<BoxedAnyObject>().ok())
                    .and_then(|boxed| {
                        boxed
                            .try_borrow::<AssetRowItem>()
                            .ok()
                            .map(|row| row.data.project_id.clone())
                    });

                if let Some(project_id) = project_id {
                    sender.input(BrowserInput::OpenItem(project_id));
                }
            }
        });

        let filter = AssetFilterState {
            host: ProjectHost::Modrinth,
            project_type: init.project_type,
            query: String::new(),
            game_version: None,
            loader: None,
            category: None,
            sort_by: SearchIndex::Relevance,
            offset: 0,
            limit: init
                .config
                .read()
                .download_page_size
                .clamp(MIN_PAGE_SIZE, MAX_PAGE_SIZE),
        };

        let version_model = gtk::StringList::new(&[&all_versions_label()]);

        let compact = init.config.read().compact_resource_lists;

        let mut model = Self {
            config: init.config,
            mgr: Arc::clone(&init.mgr),
            client: init.client,
            cache_dir: init.cache_dir,
            filter,
            total_hits: 0,
            list_view,
            page_adjustment: gtk::Adjustment::new(1.0, 1.0, 1.0, 1.0, 10.0, 0.0),
            page_button: gtk::MenuButton::new(),
            state: LoadState::Idle,
            paging: None,
            request_id: 0,
            icon_cache: init.icon_cache,
            compact,
            selected: Vec::new(),
            selected_ids: Rc::new(RefCell::new(HashSet::new())),
            current_items: Vec::new(),
            installed: Rc::new(RefCell::new(HashSet::new())),
            version_choices: Vec::new(),
            version_model,
            instance_model: gtk::StringList::new(&[&t!(
                "download-browser-instance-none",
                "No instance"
            )]),
            instance_ids: Vec::new(),
            target_instance: None,
            checkboxes,
            selection_label: gtk::Label::new(None),
            selection_announced: false,
            range_anchor: None,
            sender: sender.clone(),
        };

        model.refresh_instances();

        let widgets = view_output!();

        // Attach virtualized list view into the scrollable clamp
        model.page_button = widgets.page_button.clone();
        widgets.list_box.prepend(&model.list_view.view);

        let key_root = root.clone();
        let focus_root = root.clone();
        let key_config = Arc::clone(&model.config);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let sender = sender.clone();

            move |_, key, _, state| {
                if !key_config.read().keyboard_shortcuts {
                    return gtk::glib::Propagation::Proceed;
                }

                let focus = focus_root
                    .root()
                    .and_then(|root| root.downcast::<gtk::Window>().ok())
                    .and_then(|window| gtk::prelude::GtkWindowExt::focus(&window))
                    .filter(|_| focus_root.is_mapped());

                let text_input = crate::widgets::shortcuts::is_text_input(focus.as_ref());
                let empty_input = crate::widgets::shortcuts::text_input_is_empty(focus.as_ref());

                if text_input && key == gtk::gdk::Key::Escape {
                    sender.input(BrowserInput::KeyboardFocusList);
                    return gtk::glib::Propagation::Stop;
                }

                if text_input && !empty_input {
                    return gtk::glib::Propagation::Proceed;
                }

                let button = crate::widgets::shortcuts::is_button(focus.as_ref());
                let shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
                let ctrl = state.contains(gtk::gdk::ModifierType::CONTROL_MASK);

                match key {
                    gtk::gdk::Key::space if !button => {
                        sender.input(BrowserInput::KeyboardToggle);
                    }
                    gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter if !button => {
                        sender.input(BrowserInput::KeyboardOpen);
                    }
                    gtk::gdk::Key::Up if shift => sender.input(BrowserInput::KeyboardRange(-1)),
                    gtk::gdk::Key::Down if shift => sender.input(BrowserInput::KeyboardRange(1)),
                    gtk::gdk::Key::Up => sender.input(BrowserInput::KeyboardMove(-1)),
                    gtk::gdk::Key::Down => sender.input(BrowserInput::KeyboardMove(1)),
                    gtk::gdk::Key::Left => sender.input(BrowserInput::PrevPage),
                    gtk::gdk::Key::Right => sender.input(BrowserInput::NextPage),
                    gtk::gdk::Key::Home if ctrl => sender.input(BrowserInput::FirstPage),
                    gtk::gdk::Key::End if ctrl => sender.input(BrowserInput::LastPage),
                    gtk::gdk::Key::Home => sender.input(BrowserInput::KeyboardScroll(false)),
                    gtk::gdk::Key::End => sender.input(BrowserInput::KeyboardScroll(true)),
                    gtk::gdk::Key::a if ctrl => sender.input(BrowserInput::KeyboardSelectAll),
                    gtk::gdk::Key::Escape => sender.input(BrowserInput::KeyboardClear),
                    _ => return gtk::glib::Propagation::Proceed,
                }

                gtk::glib::Propagation::Stop
            }
        });
        key_root.add_controller(keys);

        // Contextual action bar contents
        model.selection_label.add_css_class("numeric");
        widgets.action_bar.pack_start(&model.selection_label);

        let install_button =
            gtk::Button::with_label(&t!("download-browser-install-selected", "Review"));
        install_button.add_css_class("suggested-action");
        install_button.connect_clicked({
            let sender = sender.clone();
            move |_| sender.input(BrowserInput::CommitSelection)
        });
        widgets.action_bar.pack_end(&install_button);

        let clear_button =
            gtk::Button::with_label(&t!("download-browser-clear-selection", "Clear"));
        clear_button.add_css_class("flat");
        clear_button.connect_clicked({
            let sender = sender.clone();
            move |_| sender.input(BrowserInput::ClearSelection)
        });
        widgets.action_bar.pack_end(&clear_button);

        model.spawn_version_list(&sender);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match msg {
            BrowserInput::HostChanged(host) => {
                if self.filter.host != host {
                    self.filter.host = host;
                    self.total_hits = 0;
                    self.list_view.clear();
                    self.spawn_search(&sender, 0, false, None);
                }
            }
            BrowserInput::QueryChanged(query) => {
                let query = query.trim().to_string();
                if self.filter.query != query {
                    self.filter.query = query;
                    self.spawn_search(&sender, 0, false, None);
                }
            }
            BrowserInput::LoaderChanged(loader) => {
                if self.filter.loader != loader {
                    self.filter.loader = loader;
                    self.spawn_search(&sender, 0, false, None);
                }
            }
            BrowserInput::GameVersionChanged(index) => {
                let version = index
                    .checked_sub(1)
                    .and_then(|index| self.version_choices.get(index))
                    .cloned();

                if self.filter.game_version != version {
                    self.filter.game_version = version;
                    self.spawn_search(&sender, 0, false, None);
                }
            }
            BrowserInput::SortChanged(sort) => {
                if self.filter.sort_by != sort {
                    self.filter.sort_by = sort;
                    self.spawn_search(&sender, 0, false, None);
                }
            }
            BrowserInput::KeyboardToggle => {
                if let Some(position) = self.current_position()
                    && let Some(item) = self.current_items.get(position)
                {
                    let selected = !self.selected_ids.borrow().contains(&item.project_id);
                    self.range_anchor = Some(position);
                    sender.input(BrowserInput::ToggleSelect {
                        project_id: item.project_id.clone(),
                        selected,
                    });
                }
            }
            BrowserInput::KeyboardOpen => {
                if let Some(position) = self.current_position()
                    && let Some(item) = self.current_items.get(position)
                {
                    sender.input(BrowserInput::OpenItem(item.project_id.clone()));
                }
            }
            BrowserInput::KeyboardMove(delta) => {
                let Some(position) = self.current_position() else {
                    return;
                };

                let count = self.current_items.len();

                if count == 0 {
                    return;
                }

                let target = (position as i32 + delta).clamp(0, count as i32 - 1) as u32;
                self.list_view.selection_model.set_selected(target);
                self.range_anchor = None;
                self.list_view.view.grab_focus();
                self.list_view
                    .view
                    .scroll_to(target, gtk::ListScrollFlags::FOCUS, None);
            }
            BrowserInput::KeyboardRange(delta) => {
                let Some(current) = self.current_position() else {
                    return;
                };

                let count = self.current_items.len();

                if count == 0 {
                    return;
                }

                let anchor = self.range_anchor.unwrap_or(current);
                let target = (current as i32 + delta).clamp(0, count as i32 - 1) as usize;
                let start = anchor.min(target);
                let end = anchor.max(target);
                let items: Vec<_> = self.current_items[start..=end].to_vec();

                for item in items {
                    if !self.selected_ids.borrow().contains(&item.project_id) {
                        sender.input(BrowserInput::ToggleSelect {
                            project_id: item.project_id,
                            selected: true,
                        });
                    }
                }

                self.list_view.selection_model.set_selected(target as u32);
                self.list_view.view.grab_focus();
                self.range_anchor = Some(anchor);
            }
            BrowserInput::KeyboardSelectAll => {
                let items = self.current_items.clone();

                for item in items {
                    if !self.selected_ids.borrow().contains(&item.project_id) {
                        sender.input(BrowserInput::ToggleSelect {
                            project_id: item.project_id,
                            selected: true,
                        });
                    }
                }
            }
            BrowserInput::KeyboardClear => {
                self.range_anchor = None;
                self.clear_selection();
            }
            BrowserInput::KeyboardFocusList => {
                self.list_view.view.grab_focus();
            }
            BrowserInput::KeyboardScroll(to_bottom) => {
                if let Some(scrolled) = self
                    .list_view
                    .view
                    .ancestor(gtk::ScrolledWindow::static_type())
                    .and_then(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
                {
                    let adjustment = scrolled.vadjustment();
                    let target = if to_bottom {
                        adjustment.upper() - adjustment.page_size()
                    } else {
                        0.0
                    };
                    adjustment.set_value(target.max(0.0));
                }
            }
            BrowserInput::FirstPage => {
                if self.can_go_prev() && self.paging.is_none() {
                    self.spawn_search(&sender, 0, false, None);
                }
            }
            BrowserInput::PrevPage => {
                if self.can_go_prev() && self.paging.is_none() {
                    let target_offset = self.filter.offset.saturating_sub(self.page_size());
                    self.spawn_search(&sender, target_offset, false, Some(PageDirection::Prev));
                }
            }
            BrowserInput::NextPage => {
                if self.can_go_next() && self.paging.is_none() {
                    let target_offset = self.filter.offset.saturating_add(self.page_size());
                    self.spawn_search(&sender, target_offset, false, Some(PageDirection::Next));
                }
            }
            BrowserInput::LastPage => {
                if self.can_go_next() && self.paging.is_none() {
                    let target_offset = self.total_pages().saturating_sub(1) * self.page_size();
                    self.spawn_search(&sender, target_offset, false, None);
                }
            }
            BrowserInput::GoToPage => {
                self.page_button.popdown();

                let target_page =
                    (self.page_adjustment.value() as u32).clamp(1, self.total_pages().max(1));

                if target_page != self.current_page() && !self.is_loading() {
                    let target_offset = (target_page - 1) * self.page_size();
                    self.spawn_search(&sender, target_offset, false, None);
                } else {
                    self.sync_page_adjustment();
                }
            }
            BrowserInput::RefreshForce => {
                self.spawn_search(&sender, self.filter.offset, true, None);
            }
            BrowserInput::ToggleSelect {
                project_id,
                selected,
            } => {
                if selected {
                    if let Some(item) = self
                        .current_items
                        .iter()
                        .find(|item| item.project_id == project_id)
                    {
                        let mut ids = self.selected_ids.borrow_mut();

                        if !ids.contains(&item.project_id) {
                            ids.insert(item.project_id.clone());
                            drop(ids);
                            self.selected.push(item.clone());
                        }
                    }
                } else {
                    self.selected_ids.borrow_mut().remove(&project_id);
                    self.selected.retain(|item| item.project_id != project_id);
                }

                if let Some(check) = self.checkboxes.borrow().get(&project_id)
                    && check.is_active() != selected
                {
                    check.set_active(selected);
                }

                self.selection_label.set_label(&self.selection_summary());
            }
            BrowserInput::OpenItem(project_id) => {
                let Some(item) = self
                    .current_items
                    .iter()
                    .find(|item| item.project_id == project_id)
                    .cloned()
                else {
                    return;
                };

                let _ = sender.output(BrowserOutput::OpenDetails {
                    item,
                    instance: self.target_instance.clone(),
                });
            }
            BrowserInput::TargetInstanceChanged(index) => {
                let target = index
                    .checked_sub(1)
                    .and_then(|index| self.instance_ids.get(index))
                    .and_then(|id| self.lookup_target(id));

                self.select_target(&sender, target);
            }
            BrowserInput::SelectTargetInstance(instance) => {
                self.select_target(&sender, instance);
            }
            BrowserInput::InstancesUpdated => {
                self.refresh_instances();

                match self.target_instance.clone() {
                    Some(id) if self.instance_ids.contains(&id) => self.refresh_installed(),
                    _ => self.select_target(&sender, None),
                }
            }
            BrowserInput::ClearSelection => {
                self.clear_selection();
            }
            BrowserInput::CommitSelection => {
                if self.selected.is_empty() {
                    return;
                }

                // Keep the selection so the action bar and the checkboxes stay
                // in sync when the user comes back from the review page.
                let items = self.selected.clone();

                let _ = sender.output(BrowserOutput::Install {
                    items,
                    instance: self.target_instance.clone(),
                });
            }
            BrowserInput::SetInstalled(installed) => {
                *self.installed.borrow_mut() = installed;
                self.rebuild_list();
            }
            BrowserInput::EnsureLoaded => {
                if matches!(self.state, LoadState::Idle | LoadState::Error(_)) {
                    self.spawn_search(&sender, self.filter.offset, false, None);
                }
            }
            BrowserInput::Refresh => {
                let (compact, page_size) = {
                    let config = self.config.read();
                    (
                        config.compact_resource_lists,
                        config
                            .download_page_size
                            .clamp(MIN_PAGE_SIZE, MAX_PAGE_SIZE),
                    )
                };

                if compact != self.compact {
                    self.compact = compact;
                    self.rebuild_list();
                }

                if page_size != self.filter.limit {
                    self.filter.limit = page_size;
                    self.filter.offset = 0;
                    self.sync_page_adjustment();

                    if !matches!(self.state, LoadState::Idle) {
                        self.spawn_search(&sender, 0, false, None);
                    }
                }
            }
        }

        self.announce_selection(&sender);
    }

    fn update_cmd(
        &mut self,
        msg: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match msg {
            BrowserCmdOutput::SearchLoaded { request_id, result } => {
                // Ignore the expired old request results, keep state as loading and wait for the latest request to return
                if request_id != self.request_id {
                    return;
                }

                self.paging = None;

                match result {
                    Ok((items, total_hits)) => {
                        self.state = LoadState::Ready;
                        self.total_hits = total_hits;
                        self.current_items = items;
                        self.range_anchor = None;
                        self.sync_page_adjustment();
                        self.rebuild_list();

                        if !self.current_items.is_empty() {
                            self.list_view.selection_model.set_selected(0);
                        }

                        self.scroll_to_top();
                    }
                    Err(err) => {
                        error!("Failed to search projects: {err}");
                        let msg = t!(
                            "download-browser-error-search-projects",
                            "Failed to search projects: {err}",
                            err = err
                        );
                        self.state = LoadState::Error(msg.clone());
                        let _ = sender.output(BrowserOutput::ShowToast(msg));
                    }
                }
            }
            BrowserCmdOutput::ResourceInstalled(event) => {
                if self.target_instance.as_deref() == Some(event.instance_id.as_str())
                    && self.remove_selected(event.host, &event.project_id)
                {
                    info!(
                        "Installed resource {:?}/{}; cleared its selection",
                        event.host, event.project_id
                    );
                }
            }
            BrowserCmdOutput::VersionsLoaded { result } => match result {
                Ok(versions) => {
                    let label = all_versions_label();
                    self.version_model
                        .splice(0, self.version_model.n_items(), &[label.as_str()]);

                    let refs: Vec<&str> = versions.iter().map(String::as_str).collect();
                    self.version_model.splice(1, 0, &refs);
                    self.version_choices = versions;
                }
                Err(err) => warn!("Failed to load Minecraft versions for the filter: {err}"),
            },
        }

        self.announce_selection(&sender);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_downloads() {
        assert_eq!(format_downloads(0), "0");
        assert_eq!(format_downloads(999), "999");
        assert_eq!(format_downloads(1_000), "1.0K");
        assert_eq!(format_downloads(1_540), "1.5K");
        assert_eq!(format_downloads(999_949), "999.9K");
        assert_eq!(format_downloads(1_000_000), "1.0M");
        assert_eq!(format_downloads(45_670_000), "45.7M");
    }

    #[test]
    fn test_clamp_total_hits() {
        // Modrinth total hits should never be clamped.
        for total in [0, 1, 9_999, 10_000, 10_001, 150_000, u32::MAX] {
            assert_eq!(
                BrowserPage::clamp_total_hits(ProjectHost::Modrinth, total),
                total
            );
        }

        // CurseForge total hits should be capped at CURSEFORGE_MAX_RESULTS (10,000).
        assert_eq!(BrowserPage::clamp_total_hits(ProjectHost::CurseForge, 0), 0);
        assert_eq!(
            BrowserPage::clamp_total_hits(ProjectHost::CurseForge, 9_999),
            9_999
        );
        assert_eq!(
            BrowserPage::clamp_total_hits(ProjectHost::CurseForge, CURSEFORGE_MAX_RESULTS),
            CURSEFORGE_MAX_RESULTS
        );
        assert_eq!(
            BrowserPage::clamp_total_hits(ProjectHost::CurseForge, 10_001),
            CURSEFORGE_MAX_RESULTS
        );
        assert_eq!(
            BrowserPage::clamp_total_hits(ProjectHost::CurseForge, 150_000),
            CURSEFORGE_MAX_RESULTS
        );
        assert_eq!(
            BrowserPage::clamp_total_hits(ProjectHost::CurseForge, u32::MAX),
            CURSEFORGE_MAX_RESULTS
        );
    }
}

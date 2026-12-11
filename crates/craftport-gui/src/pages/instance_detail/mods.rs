// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

// 20 lines of core logic, 200 lines of babysitting the UI. Desktop dev is pure pain.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use craftport_common::string::format_bytes;
use craftport_core::{
    LauncherConfig, ModLoader, jarmeta,
    manager::InstanceManager,
    mods::{BatchModResult, ModEntry},
};
use craftport_minecraft::ResourceMetadata;
use gtk::{
    glib::{self},
    pango,
    prelude::*,
};

use libadwaita::prelude::*;
use relm4::{
    Component, ComponentParts, ComponentSender, SharedState, adw,
    typed_view::list::{RelmListItem, TypedListView},
};
use tracing::{error, warn};

use crate::{
    i18n::LocalizeError,
    icon_cache::{CacheLookup, IconCache},
    icons::PageIcon,
    pages::LoadState,
    t,
};

/// File name without the `.disabled` suffix; icon and name caches use it so a
/// mod keeps its icon when it is enabled or disabled.
fn base_file_name(file_name: &str) -> &str {
    file_name
        .strip_suffix(craftport_minecraft::DISABLED_SUFFIX)
        .unwrap_or(file_name)
}

/// Handles of the widgets of a bound mod row, used to update a row in place
/// when its mod is enabled or disabled without rebuilding the list.
#[derive(Clone)]
struct DeferredRowWidgets {
    title: gtk::Label,
    switch: gtk::Switch,
    is_binding: Rc<Cell<bool>>,
    bound_file: Rc<RefCell<Option<String>>>,
}

type RowTitleRegistry = Rc<RefCell<HashMap<String, DeferredRowWidgets>>>;

/// Name shown for a mod row, regardless of whether the file is enabled,
/// disabled, managed by the launcher or only carries metadata in its jar.
fn display_title(
    entry: &ModEntry,
    metadata: &HashMap<String, ResourceMetadata>,
    jar_names: &HashMap<String, String>,
) -> String {
    let base = base_file_name(&entry.file_name);

    metadata
        .get(base)
        .or_else(|| metadata.get(&entry.file_name))
        .map(|document| document.name.clone())
        .or_else(|| jar_names.get(base).cloned())
        .unwrap_or_else(|| entry.display_name.clone())
}

#[derive(Clone)]
pub struct ModRowItem {
    pub entry: ModEntry,
    sender: ComponentSender<ModsPage>,
    selection_toggle: gtk::ToggleButton,
    selected: Rc<RefCell<HashSet<String>>>,
    /// Live checkboxes so keyboard selection does not need a list rebuild.
    checkboxes: Rc<RefCell<HashMap<String, gtk::CheckButton>>>,
    /// Live switches, used to undo the visual toggle when a confirmation is cancelled.
    switches: Rc<RefCell<HashMap<String, gtk::Switch>>>,
    /// Provenance metadata keyed by recorded file name.
    metadata: Rc<RefCell<HashMap<String, ResourceMetadata>>>,
    /// Display names read from the jar of unmanaged mods.
    jar_names: Rc<RefCell<HashMap<String, String>>>,
    /// Textures decoded from icons embedded in the jars.
    textures: Rc<RefCell<HashMap<String, gtk::gdk::Texture>>>,
    icon_cache: Arc<IconCache>,
    /// Live title labels keyed by the file name they are bound to, used to
    /// update a row in place when a mod is enabled or disabled.
    row_titles: RowTitleRegistry,
    compact: bool,
    locked: bool,
    /// Scroll position captured when the row was pressed, so a click that
    /// focuses a partially visible row can be undone.
    scroll_anchor: Rc<Cell<f64>>,
    adjustment: gtk::Adjustment,
}

pub struct ModRowWidgets {
    /// Checkbox for multi-select mode (hidden in single-select mode).
    check: gtk::CheckButton,
    icon: gtk::Image,
    icon_task: Option<glib::JoinHandle<()>>,
    title: gtk::Label,
    subtitle: gtk::Label,

    /// Switch to enable or disable the mod.
    switch: gtk::Switch,
    delete_btn: gtk::Button,

    /// File name currently bound to this recycled row widget.
    /// Use Rc to share ownership across closures.
    bound_file: Rc<RefCell<Option<String>>>,

    /// Suppresses signal callbacks while `bind()` is synchronizing widget state.
    is_binding: Rc<Cell<bool>>,

    /// Ensures signals and property bindings are connected only once per widget slot.
    initialized: bool,
}

impl RelmListItem for ModRowItem {
    type Root = gtk::Box;
    type Widgets = ModRowWidgets;

    fn setup(_list_item: &gtk::ListItem) -> (Self::Root, Self::Widgets) {
        relm4::view! {
            root = gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 12,
                add_css_class: "mod-row",

                #[name = "check"]
                gtk::CheckButton {
                    set_valign: gtk::Align::Center,
                    set_visible: false,
                    set_can_focus: false,
                    set_can_target: false,
                },

                #[name = "icon"]
                gtk::Image {
                    set_pixel_size: 32,
                    set_valign: gtk::Align::Center,
                    set_icon_name: Some(PageIcon::Mods.name()),
                },

                gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 2,
                    set_hexpand: true,
                    set_valign: gtk::Align::Center,

                    #[name = "title"]
                    gtk::Label {
                        set_halign: gtk::Align::Start,
                        set_ellipsize: pango::EllipsizeMode::End,
                    },

                    #[name = "subtitle"]
                    gtk::Label {
                        set_halign: gtk::Align::Start,
                        set_ellipsize: pango::EllipsizeMode::End,
                        add_css_class: "dim-label",
                        add_css_class: "caption",
                    },
                },

                #[name = "switch"]
                gtk::Switch {
                    set_valign: gtk::Align::Center,
                    // Don't let a click focus the row; the list would scroll
                    // the partially visible row into view.
                    set_focus_on_click: false,
                },

                #[name = "delete_btn"]
                gtk::Button {
                    set_icon_name: "user-trash-symbolic",
                    set_valign: gtk::Align::Center,
                    set_focus_on_click: false,
                    add_css_class: "flat",
                },

            },
        }

        (
            root,
            ModRowWidgets {
                check,
                icon,
                icon_task: None,
                title,
                subtitle,
                switch,
                delete_btn,
                bound_file: Rc::new(RefCell::new(None)),
                is_binding: Rc::new(Cell::new(false)),
                initialized: false,
            },
        )
    }

    fn bind(&mut self, widgets: &mut Self::Widgets, root: &mut Self::Root) {
        if !widgets.initialized {
            widgets.initialized = true;

            // Capture phase runs before the row is focused, so this records the
            // scroll position the user actually clicked at.
            let press = gtk::GestureClick::new();
            press.set_propagation_phase(gtk::PropagationPhase::Capture);
            {
                let adjustment = self.adjustment.clone();
                let anchor = Rc::clone(&self.scroll_anchor);
                press.connect_pressed(move |_, _, _, _| {
                    anchor.set(adjustment.value());
                });
            }
            root.add_controller(press);

            let click = gtk::GestureClick::new();
            click.set_button(gtk::gdk::BUTTON_PRIMARY);
            click.connect_pressed({
                let selection_toggle = self.selection_toggle.clone();
                let check = widgets.check.clone();
                move |gesture, _, _, _| {
                    if selection_toggle.is_active() {
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                        check.set_active(!check.is_active());
                    }
                }
            });
            root.add_controller(click);

            // Toggle checkbox vs switch/delete visibility automatically with selection mode.
            self.selection_toggle
                .bind_property("active", &widgets.check, "visible")
                .sync_create()
                .build();
            self.selection_toggle
                .bind_property("active", &widgets.switch, "visible")
                .invert_boolean()
                .sync_create()
                .build();
            self.selection_toggle
                .bind_property("active", &widgets.delete_btn, "visible")
                .invert_boolean()
                .sync_create()
                .build();

            widgets.check.connect_toggled({
                let sender = self.sender.clone();
                let bound_file = Rc::clone(&widgets.bound_file);
                let is_binding = Rc::clone(&widgets.is_binding);

                move |btn| {
                    if is_binding.get() {
                        return;
                    }

                    if let Some(file_name) = bound_file.borrow().clone() {
                        sender.input(ModsInput::ToggleSelect {
                            file_name,
                            selected: btn.is_active(),
                        });
                    }
                }
            });

            self.checkboxes
                .borrow_mut()
                .insert(self.entry.file_name.clone(), widgets.check.clone());
            self.switches
                .borrow_mut()
                .insert(self.entry.file_name.clone(), widgets.switch.clone());

            // Don't update the UI directly here. Let the binding phase handle all UI updates
            // so an error won't leave the UI in a wrong state.
            widgets.switch.connect_state_set({
                let sender = self.sender.clone();
                let bound_file = Rc::clone(&widgets.bound_file);
                let is_binding = Rc::clone(&widgets.is_binding);

                move |_, enabled| {
                    if is_binding.get() {
                        return glib::Propagation::Proceed;
                    }

                    if let Some(file_name) = bound_file.borrow().clone() {
                        sender.input(ModsInput::SetModEnabled { file_name, enabled });
                    }

                    glib::Propagation::Stop
                }
            });

            if self.locked {
                let tooltip = t!(
                    "instance-mods-locked-running",
                    "Enabled when the game started; cannot be disabled while it runs"
                );
                widgets.switch.set_sensitive(false);
                widgets.switch.set_tooltip_text(Some(&tooltip));
                widgets.delete_btn.set_sensitive(false);
                widgets.delete_btn.set_tooltip_text(Some(&tooltip));
            }

            widgets.delete_btn.connect_clicked({
                let sender = self.sender.clone();
                let bound_file = Rc::clone(&widgets.bound_file);
                move |_| {
                    if let Some(file_name) = bound_file.borrow().clone() {
                        sender.input(ModsInput::RequestDelete(vec![file_name]));
                    }
                }
            });
        }

        widgets.is_binding.set(true);
        *widgets.bound_file.borrow_mut() = Some(self.entry.file_name.clone());

        let file_name = self.entry.file_name.clone();
        self.row_titles.borrow_mut().insert(
            file_name.clone(),
            DeferredRowWidgets {
                title: widgets.title.clone(),
                switch: widgets.switch.clone(),
                is_binding: Rc::clone(&widgets.is_binding),
                bound_file: Rc::clone(&widgets.bound_file),
            },
        );

        let disabled_name = self
            .entry
            .file_name
            .strip_suffix(".disabled")
            .map(str::to_string);

        // Metadata is looked up by recorded file name, then by the name without
        // the `.disabled` suffix.
        let provenance = {
            let metadata = self.metadata.borrow();
            disabled_name
                .as_deref()
                .and_then(|name| metadata.get(name).cloned())
                .or_else(|| metadata.get(&file_name).cloned())
        };

        let base_name = base_file_name(&file_name);

        let title = display_title(
            &self.entry,
            &self.metadata.borrow(),
            &self.jar_names.borrow(),
        );
        widgets
            .icon
            .set_pixel_size(if self.compact { 24 } else { 32 });
        widgets.subtitle.set_visible(!self.compact);
        widgets.title.set_label(&title);
        if self.entry.enabled {
            widgets.title.remove_css_class("dim-label");
        } else {
            widgets.title.add_css_class("dim-label");
        }

        widgets.subtitle.set_label(&match provenance.as_ref() {
            Some(document) => format!(
                "{} · {} · {}",
                document.version_number,
                document.provider.display_name(),
                format_bytes(self.entry.size)
            ),
            None => format!(
                "{} · {}",
                self.entry.file_name,
                format_bytes(self.entry.size)
            ),
        });

        if let Some(handle) = widgets.icon_task.take() {
            handle.abort();
        }

        let icon_url = provenance
            .as_ref()
            .and_then(|document| document.icon_url.clone());

        let texture = self.textures.borrow().get(base_name).cloned();
        if let Some(texture) = texture {
            widgets.icon.set_paintable(Some(&texture));
        } else if let Some(url) = icon_url {
            match self.icon_cache.get(&url) {
                CacheLookup::Hit(texture) => widgets.icon.set_paintable(Some(&texture)),
                CacheLookup::Failed => widgets.icon.set_icon_name(Some(PageIcon::Mods.name())),
                CacheLookup::Miss => {
                    widgets.icon.set_icon_name(Some(PageIcon::Mods.name()));
                    let cache = Arc::clone(&self.icon_cache);
                    let icon_weak = widgets.icon.downgrade();

                    widgets.icon_task = Some(glib::spawn_future_local(async move {
                        let texture = relm4::spawn(async move { cache.load(&url).await })
                            .await
                            .ok()
                            .flatten();

                        if let (Some(icon), Some(texture)) = (icon_weak.upgrade(), texture) {
                            icon.set_paintable(Some(&texture));
                        }
                    }));
                }
            }
        } else {
            widgets.icon.set_icon_name(Some(PageIcon::Mods.name()));
        }

        let is_selected = self.selected.borrow().contains(&self.entry.file_name);
        widgets.check.set_active(is_selected);

        widgets.switch.set_active(self.entry.enabled);
        widgets.switch.set_state(self.entry.enabled);

        widgets
            .delete_btn
            .set_tooltip_text(Some(&t!("instance-mods-tooltip-delete", "Delete mod")));

        widgets.is_binding.set(false);
    }

    fn unbind(&mut self, widgets: &mut Self::Widgets, _root: &mut Self::Root) {
        if let Some(handle) = widgets.icon_task.take() {
            handle.abort();
        }

        if let Some(file_name) = widgets.bound_file.borrow().clone() {
            self.row_titles.borrow_mut().remove(&file_name);
        }

        *widgets.bound_file.borrow_mut() = None;
        widgets.icon.set_icon_name(Some(PageIcon::Mods.name()));
    }
}

/// Sort order of the installed mod list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModSort {
    #[default]
    NameAsc,
    NameDesc,
    SizeAsc,
    SizeDesc,
}

impl ModSort {
    pub fn title(self) -> String {
        match self {
            Self::NameAsc => t!("instance-mods-sort-name-asc", "Name (A–Z)"),
            Self::NameDesc => t!("instance-mods-sort-name-desc", "Name (Z–A)"),
            Self::SizeAsc => t!("instance-mods-sort-size-asc", "Size (smallest first)"),
            Self::SizeDesc => t!("instance-mods-sort-size-desc", "Size (largest first)"),
        }
    }
}

/// Everything the mod list needs, produced by one background scan.
#[derive(Debug)]
pub struct ModsSnapshot {
    pub entries: Vec<ModEntry>,
    pub metadata: HashMap<String, ResourceMetadata>,
    /// Display names read from jars without provenance metadata.
    pub jar_names: HashMap<String, String>,
    /// Icons embedded in jars, decoded into textures by the UI thread.
    pub jar_icons: HashMap<String, Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModStatusFilter {
    #[default]
    All,
    Enabled,
    Disabled,
}

impl ModStatusFilter {
    pub fn from_toggle_name(name: Option<&str>) -> Self {
        match name {
            Some("enabled") => Self::Enabled,
            Some("disabled") => Self::Disabled,
            _ => Self::All,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }

    pub fn title(self) -> String {
        match self {
            Self::All => t!("instance-mods-filter-all", "All"),
            Self::Enabled => t!("instance-mods-filter-enabled", "Enabled"),
            Self::Disabled => t!("instance-mods-filter-disabled", "Disabled"),
        }
    }

    pub fn matches(self, enabled: bool) -> bool {
        match self {
            Self::All => true,
            Self::Enabled => enabled,
            Self::Disabled => !enabled,
        }
    }
}

#[derive(Debug, Default)]
struct ModFilterState {
    query: String,
    status: ModStatusFilter,
}

/// Mods enabled when the currently running game was launched.
pub type RunningMods = Arc<SharedState<Option<(String, HashSet<String>)>>>;

pub struct ModsInit {
    pub config: Arc<SharedState<LauncherConfig>>,
    pub instances: Arc<SharedState<InstanceManager>>,
    pub icon_cache: Arc<IconCache>,
    pub game_running: Arc<SharedState<bool>>,
    pub running_mods: RunningMods,
}

/// Mod operation waiting for the "game is running" confirmation.
#[derive(Debug, Clone)]
pub enum PendingModAction {
    Toggle { file_name: String, enabled: bool },
    BatchToggle { names: Vec<String>, enabled: bool },
}

#[derive(Debug)]
pub enum ModsInput {
    ToggleSelect {
        file_name: String,
        selected: bool,
    },
    ToggleSelectAll,
    DeleteSelected,
    /// Single-row toggle & delete confirmation flow.
    SetModEnabled {
        file_name: String,
        enabled: bool,
    },
    SetSelectedEnabled(bool),
    SelectionModeChanged(bool),
    RequestDelete(Vec<String>),
    ConfirmDelete(Vec<String>),

    /// Switch to another instance (resets search, filter, and selection).
    SetCurrentInstance(String),
    /// Re-scan the current instance's `mods/` directory.
    Reload,
    /// Re-render localized labels after a language change.
    Refresh,

    /// Search & status filter bar.
    SearchChanged(String),
    FilterChanged(ModStatusFilter),
    /// Sort order of the list changed.
    SortChanged(ModSort),
    /// The "download mods" action was activated.
    RequestDownload,
    /// The "check for updates" action was activated.
    RequestUpdates,

    /// Local `.jar` / `.jar.disabled` import (file dialog or drag-and-drop).
    OpenImportDialog,
    ImportFiles(Vec<PathBuf>),
    /// Files dropped on the page, possibly not mods.
    DropFiles(Vec<PathBuf>),
    /// Import dropped files after the user confirmed them.
    ConfirmDropFiles(Vec<PathBuf>),
    /// Run a toggle after the user confirmed it while the game is running.
    PerformAction(PendingModAction),
    /// Activate a row: open the mod's project page.
    ActivateMod(u32),
    /// Check updates only for the selected mods.
    CheckSelectedUpdates,
    /// Keyboard: toggle selection of the current row.
    KeyboardToggle,
    /// Keyboard: open the current row's project page.
    KeyboardOpen,
    /// Keyboard: move the current row by this many places.
    KeyboardMove(i32),
    /// Keyboard: extend selection by this many places.
    KeyboardRange(i32),
    /// Keyboard: select all visible mods.
    KeyboardSelectAll,
    /// Keyboard: clear the selection.
    KeyboardClear,
    /// Keyboard: move focus from the search field back to the list.
    KeyboardFocusList,
    /// Keyboard: scroll the list to top or bottom.
    KeyboardScroll(bool),
}

#[derive(Debug)]
pub enum ModsOutput {
    ShowToast(String),
    /// Open the download centre for the current instance.
    OpenDownload,
    /// Check the current instance's mods for updates.
    OpenUpdates,
    /// Multi-select mode was enabled or disabled.
    SelectionModeChanged(bool),
    /// Check updates only for the selected files.
    CheckSelectedUpdates {
        instance_id: Option<String>,
        files: Vec<String>,
    },
    /// Open the project page of an installed mod.
    OpenProject {
        host: craftport_minecraft::ProjectHost,
        project_id: String,
        title: String,
        icon_url: Option<String>,
        instance: Option<String>,
    },
}

#[derive(Debug)]
pub enum ModsCmdOutput {
    ModsLoaded {
        request_id: u64,
        result: Result<ModsSnapshot, String>,
    },

    ModToggled {
        request_id: u64,
        file_name: String,
        result: Result<ModEntry, String>,
    },

    BatchToggled {
        request_id: u64,
        enabled: bool,
        result: BatchModResult,
    },

    Deleted {
        request_id: u64,
        result: BatchModResult,
    },

    Imported {
        request_id: u64,
        result: BatchModResult,
    },

    ShowLoading {
        request_id: u64,
    },
}

pub struct ModsPage {
    config: Arc<SharedState<LauncherConfig>>,
    instances: Arc<SharedState<InstanceManager>>,
    current: Option<String>,
    mod_list: TypedListView<ModRowItem, gtk::SingleSelection>,
    /// Keyboard cursor, kept separately from the selection model so rebuilding
    /// the rows does not lose it.
    key_cursor: Rc<std::cell::Cell<u32>>,
    /// Anchor for Shift+Up/Down range selection.
    range_anchor: Option<u32>,
    filter_state: Rc<RefCell<ModFilterState>>,
    selection_toggle: gtk::ToggleButton,
    selected: Rc<RefCell<HashSet<String>>>,
    checkboxes: Rc<RefCell<HashMap<String, gtk::CheckButton>>>,
    switches: Rc<RefCell<HashMap<String, gtk::Switch>>>,
    /// Provenance metadata of the installed resources, keyed by file name.
    metadata: Rc<RefCell<HashMap<String, ResourceMetadata>>>,
    /// Display names read from jars without provenance metadata.
    jar_names: Rc<RefCell<HashMap<String, String>>>,
    /// Icons embedded in jars, decoded once per scan.
    textures: Rc<RefCell<HashMap<String, gtk::gdk::Texture>>>,
    icon_cache: Arc<IconCache>,
    game_running: Arc<SharedState<bool>>,
    running_mods: RunningMods,
    compact: bool,
    row_titles: RowTitleRegistry,
    scroll_anchor: Rc<Cell<f64>>,
    /// Current sort order of the list.
    sort: ModSort,
    /// Scroll adjustment of the list, kept in sync manually so replacing a row
    /// does not move the viewport.
    adjustment: gtk::Adjustment,
    /// "All" radio of the filter section, used to reset the menu.
    filter_all: gtk::CheckButton,
    state: LoadState,
    /// Indicates a file operation is in progress (not loading).
    busy: bool,
    request_id: u64,
}

impl ModsPage {
    fn matches_mod_entry(entry: &ModEntry, query: &str, status: ModStatusFilter) -> bool {
        if !status.matches(entry.enabled) {
            return false;
        }

        let query = query.trim();
        if query.is_empty() {
            return true;
        }

        let query = query.to_lowercase();
        entry.display_name.to_lowercase().contains(&query)
            || entry.file_name.to_lowercase().contains(&query)
    }

    fn is_busy(&self) -> bool {
        self.busy || self.state.is_loading()
    }

    fn is_vanilla(&self) -> bool {
        let Some(id) = self.current.as_deref() else {
            return false;
        };

        self.instances
            .read()
            .instance(id)
            .is_some_and(|ins| ins.config.mod_loader == ModLoader::Vanilla)
    }

    fn error_message(&self) -> &str {
        self.state.error_message()
    }

    fn content_page(&self) -> &'static str {
        match &self.state {
            // Under 150ms: keep blank for now, don't show the spinner yet
            LoadState::Idle => "idle",
            // Still scanning after 150ms: show the spinner now
            LoadState::Loading => "loading",
            LoadState::Error(_) => "error",
            LoadState::Ready => {
                if self.mod_list.is_empty() {
                    "empty"
                } else if self.mod_list.selection_model.n_items() == 0 {
                    "no-match"
                } else {
                    "list"
                }
            }
        }
    }

    fn visible_file_names(&self) -> Vec<String> {
        let state = self.filter_state.borrow();
        (0..self.mod_list.len())
            .filter_map(|i| self.mod_list.get(i))
            .filter_map(|item| {
                let entry = &item.borrow().entry;
                Self::matches_mod_entry(entry, &state.query, state.status)
                    .then(|| entry.file_name.clone())
            })
            .collect()
    }

    fn has_visible_mods(&self) -> bool {
        self.mod_list.selection_model.n_items() > 0
    }

    fn has_selection(&self) -> bool {
        !self.selected.borrow().is_empty()
    }

    fn filter_locked_for_delete(
        &self,
        names: Vec<String>,
        sender: &ComponentSender<Self>,
    ) -> Vec<String> {
        let before = names.len();
        let names: Vec<String> = names
            .into_iter()
            .filter(|name| !self.is_locked(name))
            .collect();

        if names.len() != before {
            let _ = sender.output(ModsOutput::ShowToast(t!(
                "instance-mods-locked-delete-toast",
                "Mods enabled when the game started cannot be deleted while it runs"
            )));
        }

        names
    }

    /// Whether this file was enabled when the currently running game started.
    fn is_locked(&self, file_name: &str) -> bool {
        if !*self.game_running.read() {
            return false;
        }

        let Some(current) = self.current.as_deref() else {
            return false;
        };

        self.running_mods
            .read()
            .as_ref()
            .is_some_and(|(instance_id, enabled)| {
                instance_id == current && enabled.contains(file_name)
            })
    }

    /// Put a switch back to the mod's on-disk state before asking for
    /// confirmation; GTK has already drawn the attempted toggle.
    fn restore_switch(&self, file_name: &str) {
        let enabled = (0..self.mod_list.len()).find_map(|index| {
            self.mod_list
                .get(index)
                .filter(|item| item.borrow().entry.file_name == file_name)
                .map(|item| item.borrow().entry.enabled)
        });

        if let Some(enabled) = enabled
            && let Some(switch) = self.switches.borrow().get(file_name)
            && switch.is_active() != enabled
        {
            switch.set_active(enabled);
        }
    }

    fn all_visible_selected(&self) -> bool {
        let visible = self.visible_file_names();
        if visible.is_empty() {
            return false;
        }
        let selected = self.selected.borrow();
        visible.iter().all(|name| selected.contains(name))
    }

    fn select_all_label(&self) -> String {
        if self.all_visible_selected() {
            t!("instance-mods-action-deselect-all", "Deselect All")
        } else {
            t!("instance-mods-action-select-all", "Select All")
        }
    }

    fn selected_count_label(&self) -> String {
        let count = self.selected.borrow().len();
        t!(
            "instance-mods-selected-count",
            "{count} selected",
            count = count
        )
    }

    fn mods_dir(&self) -> Option<PathBuf> {
        let id = self.current.as_deref()?;
        self.instances.read().instance(id).map(|ins| ins.mods_dir())
    }

    fn row_item(&self, entry: ModEntry, sender: &ComponentSender<Self>) -> ModRowItem {
        let locked = self.is_locked(&entry.file_name);

        ModRowItem {
            entry,
            sender: sender.clone(),
            selection_toggle: self.selection_toggle.clone(),
            selected: Rc::clone(&self.selected),
            checkboxes: Rc::clone(&self.checkboxes),
            switches: Rc::clone(&self.switches),
            metadata: Rc::clone(&self.metadata),
            jar_names: Rc::clone(&self.jar_names),
            textures: Rc::clone(&self.textures),
            icon_cache: Arc::clone(&self.icon_cache),
            compact: self.compact,
            locked,
            row_titles: Rc::clone(&self.row_titles),
            scroll_anchor: Rc::clone(&self.scroll_anchor),
            adjustment: self.adjustment.clone(),
        }
    }

    fn set_entries(&mut self, entries: Vec<ModEntry>, sender: &ComponentSender<Self>) {
        let sort = self.sort;

        // Sort by the name the row shows, not by the file name.
        let keyed: Vec<(String, ModEntry)> = {
            let metadata = self.metadata.borrow();
            let jar_names = self.jar_names.borrow();

            let mut keyed: Vec<(String, ModEntry)> = entries
                .into_iter()
                .map(|entry| (display_title(&entry, &metadata, &jar_names), entry))
                .collect();

            keyed.sort_by(|(a_name, a), (b_name, b)| match sort {
                ModSort::NameAsc => a_name.to_lowercase().cmp(&b_name.to_lowercase()),
                ModSort::NameDesc => b_name.to_lowercase().cmp(&a_name.to_lowercase()),
                ModSort::SizeAsc => a.size.cmp(&b.size).then_with(|| a_name.cmp(b_name)),
                ModSort::SizeDesc => b.size.cmp(&a.size).then_with(|| a_name.cmp(b_name)),
            });

            keyed
        };

        self.mod_list.clear();
        self.checkboxes.borrow_mut().clear();
        self.switches.borrow_mut().clear();

        for (_, entry) in keyed {
            let item = self.row_item(entry, sender);
            self.mod_list.append(item);
        }

        let count = self.mod_list.len();

        if count == 0 {
            self.key_cursor.set(0);
        } else if self.key_cursor.get() >= count {
            self.key_cursor.set(count - 1);
        }
    }

    fn rebuild_list(&mut self, sender: &ComponentSender<Self>) {
        let entries: Vec<ModEntry> = (0..self.mod_list.len())
            .filter_map(|i| self.mod_list.get(i).map(|item| item.borrow().entry.clone()))
            .collect();
        self.set_entries(entries, sender);
    }

    fn spawn_load(&mut self, sender: &ComponentSender<Self>) {
        let Some(mods_dir) = self.mods_dir() else {
            return;
        };

        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;
        self.busy = true;

        sender.oneshot_command(async move {
            let result = relm4::tokio::task::spawn_blocking(move || {
                let entries =
                    craftport_core::mods::list_mods(&mods_dir).map_err(|err| err.to_i18n())?;

                // Provenance metadata is read next to the files, so the rows can
                // show the installed version and provider.
                let metadata: HashMap<String, ResourceMetadata> =
                    craftport_core::resources::installed_metadata(&mods_dir)
                        .into_iter()
                        .map(|document| (document.filename.clone(), document))
                        .collect();

                // Jars without (complete) metadata still carry a display name
                // and often an icon; read those from the archive.
                let mut jar_names = HashMap::new();
                let mut jar_icons = HashMap::new();

                for entry in &entries {
                    let document = metadata.get(&entry.file_name).or_else(|| {
                        entry
                            .file_name
                            .strip_suffix(".disabled")
                            .and_then(|name| metadata.get(name))
                    });

                    let has_name = document.is_some_and(|document| !document.name.is_empty());
                    let has_icon = document.is_some_and(|document| document.icon_url.is_some());

                    if has_name && has_icon {
                        continue;
                    }

                    match jarmeta::read_mod_info(&entry.path) {
                        Ok(Some(info)) => {
                            if !has_name && let Some(name) = info.name {
                                jar_names
                                    .insert(base_file_name(&entry.file_name).to_string(), name);
                            }
                            if !has_icon && let Some(icon) = info.icon {
                                jar_icons
                                    .insert(base_file_name(&entry.file_name).to_string(), icon);
                            }
                        }
                        Ok(None) => {}
                        Err(err) => warn!(
                            "Failed to read metadata from {}: {err}",
                            entry.path.display()
                        ),
                    }
                }

                Ok(ModsSnapshot {
                    entries,
                    metadata,
                    jar_names,
                    jar_icons,
                })
            })
            .await;

            let result = match result {
                Ok(res) => res,
                Err(err) => Err(err.to_string()),
            };

            ModsCmdOutput::ModsLoaded { request_id, result }
        });
        // Only show the loading spinner if loading takes over 150ms, to avoid flickering when mods load too fast.
        if self.state != LoadState::Ready {
            sender.oneshot_command(async move {
                relm4::tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                ModsCmdOutput::ShowLoading { request_id }
            });
        }
    }

    fn spawn_toggle_mod(
        &mut self,
        sender: &ComponentSender<Self>,
        file_name: String,
        enabled: bool,
    ) {
        let Some(mods_dir) = self.mods_dir() else {
            return;
        };

        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;
        self.busy = true;

        sender.oneshot_command(async move {
            let target_name = file_name.clone();
            let result = relm4::tokio::task::spawn_blocking(move || {
                craftport_core::mods::set_mod_enabled(&mods_dir, &target_name, enabled)
                    .map_err(|err| err.to_i18n())
            })
            .await;

            let result = match result {
                Ok(res) => res,
                Err(err) => Err(err.to_string()),
            };

            ModsCmdOutput::ModToggled {
                request_id,
                file_name,
                result,
            }
        });
    }

    fn spawn_batch_toggle(
        &mut self,
        sender: &ComponentSender<Self>,
        file_names: Vec<String>,
        enabled: bool,
    ) {
        let Some(mods_dir) = self.mods_dir() else {
            return;
        };

        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;
        self.busy = true;

        sender.oneshot_command(async move {
            let result = relm4::tokio::task::spawn_blocking(move || {
                craftport_core::mods::set_mods_enabled(&mods_dir, &file_names, enabled)
            })
            .await
            .unwrap_or_else(|err| {
                error!("Background batch mod toggle task failed: {err}");
                BatchModResult {
                    succeeded: Vec::new(),
                    skipped: Vec::new(),
                    failed: Vec::new(),
                }
            });

            ModsCmdOutput::BatchToggled {
                request_id,
                enabled,
                result,
            }
        });
    }

    fn spawn_delete(&mut self, sender: &ComponentSender<Self>, file_names: Vec<String>) {
        let Some(mods_dir) = self.mods_dir() else {
            return;
        };

        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;
        self.busy = true;

        sender.oneshot_command(async move {
            let result = relm4::tokio::task::spawn_blocking(move || {
                craftport_core::mods::delete_mods(&mods_dir, &file_names)
            })
            .await
            .unwrap_or_else(|err| {
                error!("Background mod delete task failed: {err}");
                BatchModResult {
                    succeeded: Vec::new(),
                    skipped: Vec::new(),
                    failed: Vec::new(),
                }
            });

            ModsCmdOutput::Deleted { request_id, result }
        });
    }

    fn spawn_import(&mut self, sender: &ComponentSender<Self>, paths: Vec<PathBuf>) {
        let Some(mods_dir) = self.mods_dir() else {
            return;
        };

        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;
        self.busy = true;

        sender.oneshot_command(async move {
            let result = relm4::tokio::task::spawn_blocking(move || {
                craftport_core::mods::import_mods(&mods_dir, &paths)
            })
            .await
            .unwrap_or_else(|err| {
                error!("Background mod import task failed: {err}");
                BatchModResult {
                    succeeded: Vec::new(),
                    skipped: Vec::new(),
                    failed: Vec::new(),
                }
            });

            ModsCmdOutput::Imported { request_id, result }
        });
    }

    fn perform_action(&mut self, action: PendingModAction, sender: &ComponentSender<Self>) {
        match action {
            PendingModAction::Toggle { file_name, enabled } => {
                self.spawn_toggle_mod(sender, file_name, enabled);
            }
            PendingModAction::BatchToggle { names, enabled } => {
                self.spawn_batch_toggle(sender, names, enabled);
            }
        }
    }

    fn present_delete_dialog(
        &self,
        names: Vec<String>,
        sender: &ComponentSender<Self>,
        root: &gtk::Stack,
        warn_running: bool,
    ) {
        let body = if names.len() == 1 {
            t!(
                "instance-mods-delete-dialog-body-single",
                "Are you sure you want to delete \"{name}\"?",
                name = names[0]
            )
        } else {
            t!(
                "instance-mods-delete-dialog-body-multiple",
                "Are you sure you want to delete {count} selected mods?",
                count = names.len()
            )
        };

        let body = if warn_running {
            format!(
                "{body}\n\n{}",
                t!(
                    "instance-mods-delete-running-warning",
                    "Minecraft is running; deleting files now may crash it."
                )
            )
        } else {
            body
        };

        let dialog = adw::AlertDialog::builder()
            .heading(t!("instance-mods-delete-dialog-heading", "Delete Mods"))
            .body(body)
            .default_response("cancel")
            .close_response("cancel")
            .build();

        dialog.add_response(
            "cancel",
            &t!("instance-mods-delete-dialog-cancel", "Cancel"),
        );
        dialog.add_response(
            "delete",
            &t!("instance-mods-delete-dialog-confirm", "Delete"),
        );
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);

        let sender = sender.clone();
        dialog.connect_response(Some("delete"), move |_, _| {
            sender.input(ModsInput::ConfirmDelete(names.clone()));
        });

        dialog.present(Some(root));
    }

    fn open_import_dialog(&self, sender: &ComponentSender<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&t!(
            "instance-mods-import-filter",
            "Mod Files (*.jar, *.jar.disabled)"
        )));
        filter.add_pattern("*.jar");
        filter.add_pattern("*.JAR");
        filter.add_pattern("*.jar.disabled");
        filter.add_pattern("*.JAR.DISABLED");

        let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);

        let dialog = gtk::FileDialog::builder()
            .title(t!("instance-mods-import-dialog-title", "Import Mods"))
            .filters(&filters)
            .default_filter(&filter)
            .build();

        let window = relm4::main_application().active_window();
        let sender = sender.clone();

        dialog.open_multiple(window.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
            let Ok(files) = res else {
                return;
            };

            let mut paths = Vec::new();
            for i in 0..files.n_items() {
                if let Some(path) = files
                    .item(i)
                    .and_then(|obj| obj.downcast::<gtk::gio::File>().ok())
                    .and_then(|file| file.path())
                {
                    paths.push(path);
                }
            }

            if !paths.is_empty() {
                sender.input(ModsInput::ImportFiles(paths));
            }
        });
    }

    fn find_mod_index(&self, file_name: &str) -> Option<u32> {
        (0..self.mod_list.len()).find(|&i| {
            self.mod_list
                .get(i)
                .is_some_and(|item| item.borrow().entry.file_name == file_name)
        })
    }

    fn replace_row(&mut self, pos: u32, entry: ModEntry, sender: &ComponentSender<Self>) {
        let scroll = self.adjustment.value();
        self.mod_list.remove(pos);
        let item = self.row_item(entry, sender);
        self.mod_list.insert(pos, item);

        // Replacing a row makes the list view re-anchor (and move focus), which
        // can jump by one row. Restore the position after layout has settled.
        for delay in [16u64, 120] {
            let adjustment = self.adjustment.clone();
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(delay), move || {
                adjustment.set_value(scroll);
            });
        }
    }

    fn format_batch_toggle_toast(enabled: bool, result: &BatchModResult) -> String {
        let succeeded = result.succeeded.len();
        let failed = result.failed.len();

        if failed == 0 && succeeded == 0 {
            return if enabled {
                t!(
                    "instance-mods-toast-already-enabled",
                    "Selected mods are already enabled"
                )
            } else {
                t!(
                    "instance-mods-toast-already-disabled",
                    "Selected mods are already disabled"
                )
            };
        }

        if failed == 0 {
            if enabled {
                t!(
                    "instance-mods-toast-enabled-count",
                    "Enabled {count} mods",
                    count = succeeded
                )
            } else {
                t!(
                    "instance-mods-toast-disabled-count",
                    "Disabled {count} mods",
                    count = succeeded
                )
            }
        } else if enabled {
            t!(
                "instance-mods-toast-enabled-partial",
                "Enabled {succeeded} mods, {failed} failed",
                succeeded = succeeded,
                failed = failed
            )
        } else {
            t!(
                "instance-mods-toast-disabled-partial",
                "Disabled {succeeded} mods, {failed} failed",
                succeeded = succeeded,
                failed = failed
            )
        }
    }

    fn format_delete_toast(result: &BatchModResult) -> String {
        let succeeded = result.succeeded.len();
        let failed = result.failed.len();

        if failed == 0 {
            t!(
                "instance-mods-toast-deleted-count",
                "Deleted {count} mods",
                count = succeeded
            )
        } else if succeeded == 0 {
            if let Some((_, err)) = result.failed.first() {
                err.to_i18n()
            } else {
                t!("instance-mods-toast-delete-failed", "Failed to delete mods")
            }
        } else {
            t!(
                "instance-mods-toast-deleted-partial",
                "Deleted {succeeded} mods, {failed} failed",
                succeeded = succeeded,
                failed = failed
            )
        }
    }

    fn format_import_toast(result: &BatchModResult) -> String {
        let succeeded = result.succeeded.len();
        let skipped = result.skipped.len();
        let failed = result.failed.len();

        if failed == 0 && succeeded == 0 && skipped > 0 {
            t!(
                "instance-mods-toast-import-skipped",
                "Skipped {count} mods already in this instance",
                count = skipped
            )
        } else if failed == 0 {
            t!(
                "instance-mods-toast-imported-count",
                "Imported {count} mods",
                count = succeeded
            )
        } else if succeeded == 0 {
            if let Some((_, err)) = result.failed.first() {
                err.to_i18n()
            } else {
                t!("instance-mods-toast-import-failed", "Failed to import mods")
            }
        } else {
            t!(
                "instance-mods-toast-imported-partial",
                "Imported {succeeded} mods, {failed} failed",
                succeeded = succeeded,
                failed = failed
            )
        }
    }

    fn finish_batch(
        &mut self,
        action: &str,
        toast: String,
        clear_selection: bool,
        result: &BatchModResult,
        sender: &ComponentSender<Self>,
    ) {
        self.busy = false;
        for (name, err) in &result.failed {
            warn!("Failed to {action} mod '{name}': {err}");
        }
        let _ = sender.output(ModsOutput::ShowToast(toast));

        if clear_selection {
            self.selected.borrow_mut().clear();
            self.selection_toggle.set_active(false);
        }
        if !result.succeeded.is_empty() {
            self.spawn_load(sender);
        } else if clear_selection {
            self.rebuild_list(sender);
        }
    }

    /// Remove hidden entries to prevent accidental actions on hidden entries.
    fn prune_hidden_selection(&self) {
        if self.selected.borrow().is_empty() {
            return;
        }

        let visible: HashSet<String> = self.visible_file_names().into_iter().collect();
        self.selected
            .borrow_mut()
            .retain(|name| visible.contains(name));
    }
}

#[relm4::component(pub)]
impl Component for ModsPage {
    type Init = ModsInit;
    type Input = ModsInput;
    type Output = ModsOutput;
    type CommandOutput = ModsCmdOutput;

    view! {
        #[root]
        gtk::Stack {
            set_transition_type: gtk::StackTransitionType::Crossfade,
            set_transition_duration: 150,

            add_named[Some("unsupported")] = &adw::StatusPage {
                add_css_class: "compact",
                set_icon_name: Some("action-unavailable-symbolic"),
                #[watch]
                set_title: &t!("instance-mods-unsupported-title", "Mods Not Supported"),
                #[watch]
                set_description: Some(&t!(
                    "instance-mods-unsupported-description",
                    "Vanilla instances do not support mods. Use Fabric, Quilt, Forge, or NeoForge instead."
                )),
            },

            add_named[Some("supported")] = &gtk::Box {
                set_orientation: gtk::Orientation::Vertical,

                // Top search, filter, refresh, and selection-mode toolbar
                adw::Clamp {
                    set_maximum_size: 720,
                    set_margin_top: 24,
                    set_margin_start: 12,
                    set_margin_end: 12,

                    gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_spacing: 12,

                    gtk::Box {
                        set_spacing: 8,

                        #[name = "search_entry"]
                        gtk::SearchEntry {
                            set_hexpand: true,
                            #[watch]
                            set_placeholder_text: Some(&t!("instance-mods-search-placeholder", "Search mods...")),
                            connect_search_changed[sender] => move |entry| {
                                sender.input(ModsInput::SearchChanged(entry.text().to_string()));
                            },
                        },

                        #[name = "options_button"]
                        gtk::MenuButton {
                            set_icon_name: "view-more-symbolic",
                            set_primary: true,
                            #[watch]
                            set_tooltip_text: Some(&t!("instance-mods-options-tooltip", "Filter and sort")),
                            #[watch]
                            set_sensitive: !model.is_busy(),
                        },

                        #[local_ref]
                        selection_toggle -> gtk::ToggleButton {
                            set_icon_name: "selection-mode-symbolic",
                            #[watch]
                            set_tooltip_text: Some(&t!("instance-mods-select-tooltip", "Select mods")),
                            #[watch]
                            set_sensitive: !model.mod_list.is_empty() && !model.is_busy(),

                            connect_toggled[sender] => move |btn| {
                                sender.input(ModsInput::SelectionModeChanged(btn.is_active()));
                            },

                        },

                    },

                    // Instance-level actions, kept out of the header and spread
                    // evenly across the content width.
                    gtk::Box {
                        set_homogeneous: true,
                        set_spacing: 8,

                        gtk::Button {
                            set_hexpand: true,
                            #[watch]
                            set_sensitive: !model.is_busy(),
                            connect_clicked => ModsInput::OpenImportDialog,

                            adw::ButtonContent {
                                set_icon_name: "document-open-symbolic",
                                #[watch]
                                set_label: &t!("instance-mods-import", "Import"),
                            },
                        },

                        gtk::Button {
                            set_hexpand: true,
                            #[watch]
                            set_sensitive: !model.is_busy(),
                            connect_clicked => ModsInput::RequestDownload,

                            adw::ButtonContent {
                                set_icon_name: PageIcon::Downloads.name(),
                                #[watch]
                                set_label: &t!("instance-mods-download", "Download Mods"),
                            },
                        },

                        gtk::Button {
                            set_hexpand: true,
                            #[watch]
                            set_sensitive: !model.is_busy(),
                            connect_clicked => ModsInput::RequestUpdates,

                            adw::ButtonContent {
                                set_icon_name: "software-update-available-symbolic",
                                #[watch]
                                set_label: &t!("instance-mods-updates", "Check for Updates"),
                            },
                        },

                    },

                    },

                },

                // Main content stack
                #[name = "content_stack"]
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
                            set_label: &t!("instance-mods-loading", "Loading mods..."),
                        },

                    },

                    add_named[Some("idle")] = &gtk::Box {},

                    add_named[Some("empty")] = &adw::StatusPage {
                        add_css_class: "compact",
                        set_icon_name: Some("craftport-mods"),

                        #[watch]
                        set_title: &t!("instance-mods-empty-title", "No Mods Installed"),
                        #[watch]
                        set_description: Some(&t!(
                            "instance-mods-empty-description",
                            "Import .jar files or drag and drop them here to install mods"
                        )),

                        #[wrap(Some)]
                        set_child = &gtk::Button {
                            set_halign: gtk::Align::Center,
                            add_css_class: "pill",
                            add_css_class: "suggested-action",
                              #[watch]
                            set_sensitive: !model.is_busy(),
                            #[watch]
                            set_label: &t!("instance-mods-button-import", "Import Mods"),
                            connect_clicked => ModsInput::OpenImportDialog,
                        },

                    },

                    add_named[Some("no-match")] = &adw::StatusPage {
                        add_css_class: "compact",
                        set_icon_name: Some("edit-find-symbolic"),
                        #[watch]
                        set_title: &t!("instance-mods-no-match-title", "No Matching Mods"),
                        #[watch]
                          set_description: Some(&t!(
                            "instance-mods-no-match-description",
                            "Try adjusting your search or filter"
                        )),
                    },

                    add_named[Some("error")] = &adw::StatusPage {
                        add_css_class: "compact",
                        set_icon_name: Some("dialog-error-symbolic"),
                        #[watch]
                        set_title: &t!("instance-mods-error-title", "Failed to Load Mods"),
                        #[watch]
                        set_description: Some(&gtk::glib::markup_escape_text(model.error_message())),

                        #[wrap(Some)]
                        set_child = &gtk::Button {
                            set_halign: gtk::Align::Center,
                            add_css_class: "pill",
                            add_css_class: "suggested-action",
                            #[watch]
                            set_sensitive: !model.is_busy(),
                            #[watch]
                            set_label: &t!("instance-mods-button-retry", "Retry"),
                            connect_clicked => ModsInput::Reload,
                        },
                    },

                    add_named[Some("list")] = &gtk::ScrolledWindow {
                        set_vexpand: true,
                        set_hscrollbar_policy: gtk::PolicyType::Never,
                        set_margin_top: 12,
                        set_margin_bottom: 12,

                        #[name = "list_clamp"]
                        adw::ClampScrollable {
                            set_maximum_size: 720,
                            set_margin_start: 12,
                            set_margin_end: 12,

                            #[watch]
                            set_sensitive: !model.is_busy(),
                        },
                    } ,

                    #[watch]
                    set_visible_child_name: model.content_page(),

                },

                // Bottom batch action bar (revealed only in selection mode)
                gtk::ActionBar {
                    #[watch]
                    set_revealed: model.selection_toggle.is_active() && !model.mod_list.is_empty(),

                    pack_start = &gtk::Button {
                        #[watch]
                        set_label: &model.select_all_label(),
                        #[watch]
                        set_sensitive: model.has_visible_mods() && !model.is_busy(),
                        connect_clicked => ModsInput::ToggleSelectAll,
                    },

                    pack_start = &gtk::Label {
                        add_css_class: "dim-label",
                        add_css_class: "caption",
                        #[watch]
                        set_label: &model.selected_count_label(),
                    },

                    pack_end = &gtk::Button {
                        #[watch]
                        set_label: &t!("instance-mods-action-check-updates", "Check Updates"),
                        #[watch]
                        set_sensitive: model.has_selection() && !model.is_busy(),
                        connect_clicked => ModsInput::CheckSelectedUpdates,
                    },

                    pack_end = &gtk::Button {
                        add_css_class: "destructive-action",
                        #[watch]
                        set_label: &t!("instance-mods-action-delete", "Delete"),
                        #[watch]
                        set_sensitive: model.has_selection() && !model.is_busy(),
                        connect_clicked => ModsInput::DeleteSelected,
                    },

                    pack_end = &gtk::Button {
                        #[watch]
                        set_label: &t!("instance-mods-action-disable", "Disable"),
                        #[watch]
                        set_sensitive: model.has_selection() && !model.is_busy(),
                        connect_clicked => ModsInput::SetSelectedEnabled(false),
                    },

                    pack_end = &gtk::Button {
                        #[watch]
                        set_label: &t!("instance-mods-action-enable", "Enable"),
                        #[watch]
                        set_sensitive: model.has_selection() && !model.is_busy(),
                        connect_clicked => ModsInput::SetSelectedEnabled(true),
                    },

                }

            },

            #[watch]
            set_visible_child_name: if model.is_vanilla() { "unsupported" } else { "supported" },

        },
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let filter_state = Rc::new(RefCell::new(ModFilterState::default()));

        let mut mod_list: TypedListView<ModRowItem, gtk::SingleSelection> = TypedListView::new();
        mod_list.view.add_css_class("navigation-sidebar");
        mod_list.view.add_css_class("mod-list");
        mod_list.view.set_single_click_activate(true);
        mod_list.view.connect_activate({
            let sender = sender.clone();
            move |_, position| sender.input(ModsInput::ActivateMod(position))
        });

        mod_list.add_filter({
            let state = Rc::clone(&filter_state);
            move |item| match state.try_borrow() {
                Ok(state) => Self::matches_mod_entry(&item.entry, &state.query, state.status),
                Err(_) => true,
            }
        });

        let key_cursor = std::cell::Cell::new(0u32);

        init.config
            .subscribe(sender.input_sender(), |_| ModsInput::Refresh);
        init.running_mods
            .subscribe(sender.input_sender(), |_| ModsInput::Refresh);

        // Filter, sort and refresh live in one "view options" menu, which keeps
        // the toolbar down to a search field and two buttons.
        let filter_all = gtk::CheckButton::with_label(&ModStatusFilter::All.title());
        filter_all.set_active(true);
        let filter_enabled = gtk::CheckButton::with_label(&ModStatusFilter::Enabled.title());
        filter_enabled.set_group(Some(&filter_all));
        let filter_disabled = gtk::CheckButton::with_label(&ModStatusFilter::Disabled.title());
        filter_disabled.set_group(Some(&filter_all));

        for (button, status) in [
            (&filter_all, ModStatusFilter::All),
            (&filter_enabled, ModStatusFilter::Enabled),
            (&filter_disabled, ModStatusFilter::Disabled),
        ] {
            button.connect_toggled({
                let sender = sender.clone();
                move |button| {
                    if button.is_active() {
                        sender.input(ModsInput::FilterChanged(status));
                    }
                }
            });
        }

        let mut sort_buttons = Vec::new();
        let mut first_sort: Option<gtk::CheckButton> = None;

        for sort in [
            ModSort::NameAsc,
            ModSort::NameDesc,
            ModSort::SizeDesc,
            ModSort::SizeAsc,
        ] {
            let button = gtk::CheckButton::with_label(&sort.title());

            match &first_sort {
                Some(first) => button.set_group(Some(first)),
                None => {
                    button.set_active(true);
                    first_sort = Some(button.clone());
                }
            }

            button.connect_toggled({
                let sender = sender.clone();
                move |button| {
                    if button.is_active() {
                        sender.input(ModsInput::SortChanged(sort));
                    }
                }
            });

            sort_buttons.push(button);
        }

        let options = gtk::Box::new(gtk::Orientation::Vertical, 6);
        options.set_margin_top(12);
        options.set_margin_bottom(12);
        options.set_margin_start(12);
        options.set_margin_end(12);

        let filter_title = gtk::Label::new(Some(&t!("instance-mods-filter-title", "Filter")));
        filter_title.set_halign(gtk::Align::Start);
        filter_title.add_css_class("heading");
        options.append(&filter_title);

        for button in [&filter_all, &filter_enabled, &filter_disabled] {
            options.append(button);
        }

        options.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let sort_title = gtk::Label::new(Some(&t!("instance-mods-sort-title", "Sort by")));
        sort_title.set_halign(gtk::Align::Start);
        sort_title.add_css_class("heading");
        options.append(&sort_title);

        for button in &sort_buttons {
            options.append(button);
        }

        options.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let refresh = gtk::Button::with_label(&t!("instance-mods-refresh", "Refresh"));
        refresh.add_css_class("flat");
        refresh.connect_clicked({
            let sender = sender.clone();
            move |_| sender.input(ModsInput::Reload)
        });
        options.append(&refresh);

        let options_popover = gtk::Popover::new();
        options_popover.set_child(Some(&options));

        let compact = init.config.read().compact_resource_lists;

        let mut model = Self {
            config: Arc::clone(&init.config),
            instances: init.instances,
            current: None,
            mod_list,
            key_cursor: Rc::new(key_cursor),
            range_anchor: None,
            filter_state,
            selection_toggle: gtk::ToggleButton::new(),
            selected: Rc::new(RefCell::new(HashSet::new())),
            checkboxes: Rc::new(RefCell::new(HashMap::new())),
            switches: Rc::new(RefCell::new(HashMap::new())),
            metadata: Rc::new(RefCell::new(HashMap::new())),
            jar_names: Rc::new(RefCell::new(HashMap::new())),
            textures: Rc::new(RefCell::new(HashMap::new())),
            icon_cache: init.icon_cache,
            game_running: init.game_running,
            running_mods: init.running_mods,
            compact,
            row_titles: Rc::new(RefCell::new(HashMap::new())),
            scroll_anchor: Rc::new(Cell::new(0.0)),
            sort: ModSort::default(),
            adjustment: gtk::Adjustment::new(0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
            filter_all,
            state: LoadState::Idle,
            busy: false,
            request_id: 0,
        };

        let selection_toggle = &model.selection_toggle;
        let widgets = view_output!();

        widgets.list_clamp.set_child(Some(&model.mod_list.view));
        if let Some(page) = widgets.content_stack.child_by_name("list")
            && let Some(scrolled) = page.downcast_ref::<gtk::ScrolledWindow>()
        {
            model.adjustment = scrolled.vadjustment();
        }
        widgets.options_button.set_popover(Some(&options_popover));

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
                    sender.input(ModsInput::KeyboardFocusList);
                    return gtk::glib::Propagation::Stop;
                }

                if text_input && !empty_input {
                    return gtk::glib::Propagation::Proceed;
                }

                let button = crate::widgets::shortcuts::is_button(focus.as_ref());
                let ctrl = state.contains(gtk::gdk::ModifierType::CONTROL_MASK);
                let shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);

                match key {
                    gtk::gdk::Key::space if !button => sender.input(ModsInput::KeyboardToggle),
                    gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter if !button => {
                        sender.input(ModsInput::KeyboardOpen);
                    }
                    gtk::gdk::Key::Up if shift => sender.input(ModsInput::KeyboardRange(-1)),
                    gtk::gdk::Key::Down if shift => sender.input(ModsInput::KeyboardRange(1)),
                    gtk::gdk::Key::Up => sender.input(ModsInput::KeyboardMove(-1)),
                    gtk::gdk::Key::Down => sender.input(ModsInput::KeyboardMove(1)),
                    gtk::gdk::Key::Home => sender.input(ModsInput::KeyboardScroll(false)),
                    gtk::gdk::Key::End => sender.input(ModsInput::KeyboardScroll(true)),
                    gtk::gdk::Key::a if ctrl => sender.input(ModsInput::KeyboardSelectAll),
                    gtk::gdk::Key::Escape => sender.input(ModsInput::KeyboardClear),
                    _ => return gtk::glib::Propagation::Proceed,
                }

                gtk::glib::Propagation::Stop
            }
        });
        root.add_controller(keys);

        ComponentParts { model, widgets }
    }

    // Don't return early
    fn update_with_view(
        &mut self,
        widgets: &mut Self::Widgets,
        msg: Self::Input,
        sender: ComponentSender<Self>,
        root: &Self::Root,
    ) {
        match msg {
            ModsInput::SetCurrentInstance(id) => {
                self.current = Some(id);
                self.request_id = self.request_id.wrapping_add(1);
                self.busy = false;
                self.selected.borrow_mut().clear();
                self.selection_toggle.set_active(false);

                if let Ok(mut state) = self.filter_state.try_borrow_mut() {
                    state.query.clear();
                    state.status = ModStatusFilter::All;
                }

                widgets.search_entry.set_text("");
                self.filter_all.set_active(true);

                self.mod_list.clear();

                self.state = LoadState::Idle;

                if !self.is_vanilla() {
                    self.spawn_load(&sender);
                }
            }
            ModsInput::Reload => {
                if !self.is_vanilla() && !self.is_busy() {
                    self.spawn_load(&sender);
                }
            }
            ModsInput::Refresh => {
                let compact = self.config.read().compact_resource_lists;
                let compact_changed = compact != self.compact;
                self.compact = compact;

                // Re-bind rows so localized tooltips and the compact layout update.
                if compact_changed || !self.mod_list.is_empty() {
                    self.rebuild_list(&sender);
                }
            }
            ModsInput::SearchChanged(query) => {
                if let Ok(mut state) = self.filter_state.try_borrow_mut() {
                    state.query = query;
                }
                self.mod_list.notify_filter_changed(0);
                self.prune_hidden_selection();
            }

            ModsInput::RequestDownload => {
                let _ = sender.output(ModsOutput::OpenDownload);
            }

            ModsInput::RequestUpdates => {
                let _ = sender.output(ModsOutput::OpenUpdates);
            }

            ModsInput::SortChanged(sort) => {
                if self.sort != sort {
                    self.sort = sort;
                    self.rebuild_list(&sender);
                }
            }

            ModsInput::FilterChanged(status) => {
                if let Ok(mut state) = self.filter_state.try_borrow_mut() {
                    state.status = status;
                }
                self.mod_list.notify_filter_changed(0);
                self.prune_hidden_selection();
            }

            ModsInput::SelectionModeChanged(active) => {
                let _ = sender.output(ModsOutput::SelectionModeChanged(active));
                if !active {
                    let had_selection = !self.selected.borrow().is_empty();
                    self.selected.borrow_mut().clear();
                    // Reset visible CheckButtons so stale checkmarks won't reappear next time.
                    if had_selection {
                        self.rebuild_list(&sender);
                    }
                }
            }

            ModsInput::ToggleSelect {
                file_name,
                selected,
            } => {
                if selected {
                    self.selected.borrow_mut().insert(file_name);
                } else {
                    self.selected.borrow_mut().remove(&file_name);
                }
            }

            ModsInput::ToggleSelectAll => {
                let visible = self.visible_file_names();
                let all_selected = self.all_visible_selected();
                {
                    let mut selected = self.selected.borrow_mut();
                    if all_selected {
                        for name in &visible {
                            selected.remove(name);
                        }
                    } else {
                        selected.extend(visible);
                    }
                }
                self.rebuild_list(&sender);
            }

            ModsInput::SetModEnabled { file_name, enabled } => {
                let already = (0..self.mod_list.len()).find_map(|index| {
                    self.mod_list
                        .get(index)
                        .filter(|item| item.borrow().entry.file_name == file_name)
                        .map(|item| item.borrow().entry.enabled)
                });

                if already == Some(enabled) {
                    self.restore_switch(&file_name);
                    return;
                }

                if self.is_locked(&file_name) {
                    self.restore_switch(&file_name);
                    let _ = sender.output(ModsOutput::ShowToast(t!(
                        "instance-mods-locked-toast",
                        "This mod was enabled when the game started and cannot be disabled while it runs"
                    )));
                    return;
                }

                if !self.is_busy() {
                    let action = PendingModAction::Toggle { file_name, enabled };
                    self.perform_action(action, &sender);
                }
            }

            ModsInput::SetSelectedEnabled(enabled) => {
                if !self.is_busy() {
                    let mut names: Vec<String> = self.selected.borrow().iter().cloned().collect();

                    if !enabled {
                        let before = names.len();
                        names.retain(|name| !self.is_locked(name));

                        if names.len() != before {
                            let _ = sender.output(ModsOutput::ShowToast(t!(
                                "instance-mods-locked-batch-toast",
                                "Mods enabled when the game started were skipped"
                            )));
                        }
                    }

                    if !names.is_empty() {
                        self.perform_action(
                            PendingModAction::BatchToggle { names, enabled },
                            &sender,
                        );
                    }
                }
            }
            ModsInput::PerformAction(action) => {
                if !self.is_busy() {
                    self.perform_action(action, &sender);
                }
            }
            ModsInput::CheckSelectedUpdates => {
                let names: Vec<String> = self.selected.borrow().iter().cloned().collect();

                if !names.is_empty() {
                    let _ = sender.output(ModsOutput::CheckSelectedUpdates {
                        instance_id: self.current.clone(),
                        files: names,
                    });
                }
            }
            ModsInput::KeyboardToggle => {
                let count = self.mod_list.len();

                if count == 0 {
                    return;
                }

                let position = self.key_cursor.get().min(count - 1);

                if let Some(item) = self.mod_list.get(position) {
                    let file_name = item.borrow().entry.file_name.clone();
                    let selected = self.selected.borrow().contains(&file_name);

                    if !self.selection_toggle.is_active() {
                        self.selection_toggle.set_active(true);
                    }

                    self.range_anchor = Some(position);

                    if selected {
                        self.selected.borrow_mut().remove(&file_name);
                    } else {
                        self.selected.borrow_mut().insert(file_name);
                    }

                    if let Some(check) = self.checkboxes.borrow().get(
                        &self
                            .mod_list
                            .get(position)
                            .map(|item| item.borrow().entry.file_name.clone())
                            .unwrap_or_default(),
                    ) && check.is_active() != !selected
                    {
                        check.set_active(!selected);
                    }
                }
            }
            ModsInput::KeyboardOpen => {
                let count = self.mod_list.len();

                if count > 0 {
                    sender.input(ModsInput::ActivateMod(self.key_cursor.get().min(count - 1)));
                }
            }
            ModsInput::KeyboardMove(delta) => {
                let count = self.mod_list.len();

                if count == 0 {
                    return;
                }

                let target =
                    (self.key_cursor.get() as i32 + delta).clamp(0, count as i32 - 1) as u32;
                self.key_cursor.set(target);
                self.range_anchor = None;
                self.mod_list.selection_model.set_selected(target);
                self.mod_list.view.grab_focus();
                self.mod_list
                    .view
                    .scroll_to(target, gtk::ListScrollFlags::FOCUS, None);
            }
            ModsInput::KeyboardRange(delta) => {
                let count = self.mod_list.len();

                if count == 0 {
                    return;
                }

                let current = self.key_cursor.get().min(count - 1);
                let anchor = self.range_anchor.unwrap_or(current);
                let target = (current as i32 + delta).clamp(0, count as i32 - 1) as u32;
                let (start, end) = if anchor <= target {
                    (anchor, target)
                } else {
                    (target, anchor)
                };

                if !self.selection_toggle.is_active() {
                    self.selection_toggle.set_active(true);
                }

                for position in start..=end {
                    if let Some(item) = self.mod_list.get(position) {
                        let file_name = item.borrow().entry.file_name.clone();
                        self.selected.borrow_mut().insert(file_name.clone());

                        if let Some(check) = self.checkboxes.borrow().get(&file_name)
                            && !check.is_active()
                        {
                            check.set_active(true);
                        }
                    }
                }

                self.key_cursor.set(target);
                self.range_anchor = Some(anchor);
                self.mod_list.selection_model.set_selected(target);
                self.mod_list.view.grab_focus();
            }
            ModsInput::KeyboardSelectAll => {
                if !self.all_visible_selected() {
                    self.selection_toggle.set_active(true);
                    let visible = self.visible_file_names();
                    self.selected.borrow_mut().extend(visible);
                    self.rebuild_list(&sender);
                }
            }
            ModsInput::KeyboardClear => {
                self.selected.borrow_mut().clear();
                self.range_anchor = None;
                self.selection_toggle.set_active(false);
                self.rebuild_list(&sender);
            }
            ModsInput::KeyboardFocusList => {
                self.mod_list.view.grab_focus();
            }
            ModsInput::KeyboardScroll(to_bottom) => {
                let target = if to_bottom {
                    self.adjustment.upper() - self.adjustment.page_size()
                } else {
                    0.0
                };
                self.adjustment.set_value(target.max(0.0));
            }
            ModsInput::DeleteSelected => {
                if !self.is_busy() {
                    let names: Vec<String> = self.selected.borrow().iter().cloned().collect();
                    let names = self.filter_locked_for_delete(names, &sender);
                    if !names.is_empty() {
                        self.present_delete_dialog(names, &sender, root, *self.game_running.read());
                    }
                }
            }

            ModsInput::RequestDelete(names) => {
                if !names.is_empty() && !self.is_busy() {
                    let names = self.filter_locked_for_delete(names, &sender);
                    if !names.is_empty() {
                        self.present_delete_dialog(names, &sender, root, *self.game_running.read());
                    }
                }
            }

            ModsInput::ConfirmDelete(names) => {
                if !names.is_empty() && !self.is_busy() {
                    self.spawn_delete(&sender, names);
                }
            }

            ModsInput::OpenImportDialog => {
                if !self.is_vanilla() && !self.is_busy() {
                    self.open_import_dialog(&sender);
                }
            }

            ModsInput::ActivateMod(position) => {
                let Some(item) = self.mod_list.get(position) else {
                    return;
                };
                let entry = item.borrow().entry.clone();
                let document = {
                    let metadata = self.metadata.borrow();
                    metadata
                        .get(&entry.file_name)
                        .or_else(|| {
                            base_file_name(&entry.file_name)
                                .ne(&entry.file_name)
                                .then(|| metadata.get(base_file_name(&entry.file_name)))
                                .flatten()
                        })
                        .cloned()
                };

                match document {
                    Some(document) => {
                        let _ = sender.output(ModsOutput::OpenProject {
                            host: document.provider,
                            project_id: document.project_id,
                            title: document.name,
                            icon_url: document.icon_url,
                            instance: self.current.clone(),
                        });
                    }
                    None => {
                        let _ = sender.output(ModsOutput::ShowToast(t!(
                            "instance-mods-no-source",
                            "This mod has no source information"
                        )));
                    }
                }
            }

            ModsInput::ImportFiles(paths) => {
                if !self.is_vanilla() && !self.is_busy() && !paths.is_empty() {
                    self.spawn_import(&sender, paths);
                }
            }
            ModsInput::ConfirmDropFiles(paths) => {
                if !self.is_vanilla() && !self.is_busy() && !paths.is_empty() {
                    self.spawn_import(&sender, paths);
                }
            }
            ModsInput::DropFiles(paths) => {
                if self.is_vanilla() || self.is_busy() || paths.is_empty() {
                    return;
                }

                let (mods, others): (Vec<PathBuf>, Vec<PathBuf>) =
                    paths.into_iter().partition(|path| {
                        path.extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                            || path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .is_some_and(|name| {
                                    name.to_ascii_lowercase().ends_with(".jar.disabled")
                                })
                    });

                if others.is_empty() {
                    self.spawn_import(&sender, mods);
                } else {
                    let heading = t!("instance-mods-drop-mismatch-title", "Not a mod file");
                    let body = t!(
                        "instance-mods-drop-mismatch-body",
                        "Some dropped files do not look like mods. Add them anyway?"
                    );
                    let cancel = t!("instance-mods-drop-cancel", "Cancel");
                    let confirm = t!("instance-mods-drop-confirm", "Add Anyway");
                    let dialog = adw::AlertDialog::new(Some(&heading), Some(&body));
                    dialog.add_responses(&[("cancel", &cancel), ("add", &confirm)]);
                    dialog.set_close_response("cancel");
                    dialog.set_default_response(Some("cancel"));

                    let mut all = mods;
                    all.extend(others);
                    let sender = sender.clone();
                    dialog.choose(
                        None::<&gtk::Widget>,
                        None::<&gtk::gio::Cancellable>,
                        move |response| {
                            if response == "add" {
                                sender.input(ModsInput::ConfirmDropFiles(all.clone()));
                            }
                        },
                    );
                }
            }
        }

        self.update_view(widgets, sender);
    }

    fn update_cmd(
        &mut self,
        msg: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match msg {
            ModsCmdOutput::ModsLoaded { request_id, result } if request_id == self.request_id => {
                self.busy = false;
                match result {
                    Ok(snapshot) => {
                        let metadata_changed = *self.metadata.borrow() != snapshot.metadata;
                        *self.metadata.borrow_mut() = snapshot.metadata;
                        *self.jar_names.borrow_mut() = snapshot.jar_names;

                        let mut textures = HashMap::new();
                        for (file_name, bytes) in snapshot.jar_icons {
                            match gtk::gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
                                Ok(texture) => {
                                    textures.insert(file_name, texture);
                                }
                                Err(err) => {
                                    warn!("Failed to decode the icon of '{file_name}': {err}")
                                }
                            }
                        }
                        *self.textures.borrow_mut() = textures;

                        let entries = snapshot.entries;

                        let unchanged = self.state == LoadState::Ready
                            && !metadata_changed
                            && usize::try_from(self.mod_list.len())
                                .is_ok_and(|len| len == entries.len())
                            && (0..self.mod_list.len()).zip(&entries).all(|(i, e)| {
                                self.mod_list
                                    .get(i)
                                    .is_some_and(|item| item.borrow().entry == *e)
                            });

                        if unchanged {
                            return;
                        }

                        // Drop any selected file names that no longer exist on disk.
                        let existing: HashSet<&str> =
                            entries.iter().map(|m| m.file_name.as_str()).collect();

                        self.selected
                            .borrow_mut()
                            .retain(|name| existing.contains(name.as_str()));

                        let is_empty = entries.is_empty();
                        self.set_entries(entries, &sender);

                        if is_empty {
                            self.selection_toggle.set_active(false);
                        }

                        self.state = LoadState::Ready;
                    }
                    Err(err) => {
                        self.mod_list.clear();
                        self.selected.borrow_mut().clear();
                        self.selection_toggle.set_active(false);
                        self.state = LoadState::Error(err);
                    }
                }
            }
            ModsCmdOutput::ModToggled {
                request_id,
                file_name,
                result,
            } if request_id == self.request_id => {
                self.busy = false;

                match result {
                    Ok(updated) => {
                        let new_name = updated.file_name.clone();
                        let enabled = updated.enabled;

                        if let Some(pos) = self.find_mod_index(&file_name) {
                            // Update the row in place instead of removing and
                            // re-inserting it: rebuilding the row made the list
                            // flash and dropped jar icons of disabled mods.
                            if let Some(item) = self.mod_list.get(pos) {
                                item.borrow_mut().entry = updated;
                            }

                            let mut registry = self.row_titles.borrow_mut();
                            if let Some(row) = registry.remove(&file_name)
                                && row.bound_file.borrow().as_deref() == Some(file_name.as_str())
                            {
                                if enabled {
                                    row.title.remove_css_class("dim-label");
                                } else {
                                    row.title.add_css_class("dim-label");
                                }

                                // The switch handler stops propagation, so the
                                // widget has to be updated here as well.
                                row.is_binding.set(true);
                                row.switch.set_active(enabled);
                                row.switch.set_state(enabled);
                                row.is_binding.set(false);

                                // The row now refers to the renamed file.
                                *row.bound_file.borrow_mut() = Some(new_name.clone());
                                registry.insert(new_name.clone(), row);
                            }
                            drop(registry);

                            // Only the enabled/disabled filters can hide the row;
                            // re-filtering in the other cases would re-anchor the
                            // list and move the scroll position.
                            if self.filter_state.borrow().status != ModStatusFilter::All {
                                self.mod_list.notify_filter_changed(0);
                            }

                            // Clicking a partially visible row focuses it and the
                            // list scrolls it into view; put the view back where
                            // the user pressed.
                            let anchor = self.scroll_anchor.get();
                            let adjustment = self.adjustment.clone();
                            gtk::glib::idle_add_local_once(move || {
                                adjustment.set_value(anchor);
                            });
                        }
                    }
                    Err(err) => {
                        let _ = sender.output(ModsOutput::ShowToast(err));
                        // Re-bind the unchanged entry so the switch snaps back to its real state.
                        if let Some(pos) = self.find_mod_index(&file_name)
                            && let Some(unchanged) = self
                                .mod_list
                                .get(pos)
                                .map(|item| item.borrow().entry.clone())
                        {
                            self.replace_row(pos, unchanged, &sender);
                        }
                    }
                }
            }
            ModsCmdOutput::BatchToggled {
                request_id,
                enabled,
                result,
            } if request_id == self.request_id => {
                let toast = Self::format_batch_toggle_toast(enabled, &result);
                self.finish_batch("toggle", toast, true, &result, &sender);
            }

            ModsCmdOutput::Deleted { request_id, result } if request_id == self.request_id => {
                let toast = Self::format_delete_toast(&result);
                self.finish_batch("delete", toast, true, &result, &sender);
            }
            ModsCmdOutput::Imported { request_id, result } if request_id == self.request_id => {
                let toast = Self::format_import_toast(&result);
                self.finish_batch("import", toast, false, &result, &sender);
            }
            ModsCmdOutput::ShowLoading { request_id }
                if request_id == self.request_id && self.busy =>
            {
                self.state = LoadState::Loading;
            }
            _ => {} // Silently ignore expired request_id branches
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_core::CoreError;

    fn strip_bidi_isolates(text: &str) -> String {
        text.chars()
            .filter(|&c| c != '\u{2068}' && c != '\u{2069}')
            .collect()
    }

    fn sample_entry(file_name: &str, display_name: &str, enabled: bool) -> ModEntry {
        ModEntry {
            file_name: file_name.to_string(),
            display_name: display_name.to_string(),
            path: PathBuf::from(format!("/mods/{file_name}")),
            enabled,
            size: 2048,
        }
    }

    #[test]
    fn test_mod_status_filter() {
        assert_eq!(ModStatusFilter::default(), ModStatusFilter::All);

        assert_eq!(
            ModStatusFilter::from_toggle_name(Some("all")),
            ModStatusFilter::All
        );
        assert_eq!(
            ModStatusFilter::from_toggle_name(Some("enabled")),
            ModStatusFilter::Enabled
        );
        assert_eq!(
            ModStatusFilter::from_toggle_name(Some("disabled")),
            ModStatusFilter::Disabled
        );
        assert_eq!(
            ModStatusFilter::from_toggle_name(None),
            ModStatusFilter::All
        );
        assert_eq!(
            ModStatusFilter::from_toggle_name(Some("other")),
            ModStatusFilter::All
        );

        assert_eq!(ModStatusFilter::All.as_str(), "all");
        assert_eq!(ModStatusFilter::Enabled.as_str(), "enabled");
        assert_eq!(ModStatusFilter::Disabled.as_str(), "disabled");

        assert!(ModStatusFilter::All.matches(true));
        assert!(ModStatusFilter::All.matches(false));
        assert!(ModStatusFilter::Enabled.matches(true));
        assert!(!ModStatusFilter::Enabled.matches(false));
        assert!(!ModStatusFilter::Disabled.matches(true));
        assert!(ModStatusFilter::Disabled.matches(false));
    }

    #[test]
    fn test_matches_mod_entry() {
        let enabled_mod = sample_entry("sodium-fabric-0.6.jar", "Sodium", true);
        let disabled_mod = sample_entry("iris-1.8.jar.disabled", "Iris", false);

        // Status filtering with empty/whitespace query
        assert!(ModsPage::matches_mod_entry(
            &enabled_mod,
            "",
            ModStatusFilter::All
        ));
        assert!(ModsPage::matches_mod_entry(
            &enabled_mod,
            "   ",
            ModStatusFilter::Enabled
        ));
        assert!(!ModsPage::matches_mod_entry(
            &enabled_mod,
            "",
            ModStatusFilter::Disabled
        ));
        assert!(ModsPage::matches_mod_entry(
            &disabled_mod,
            "",
            ModStatusFilter::Disabled
        ));
        assert!(!ModsPage::matches_mod_entry(
            &disabled_mod,
            "",
            ModStatusFilter::Enabled
        ));

        // Case-insensitive match against display_name and file_name
        assert!(ModsPage::matches_mod_entry(
            &enabled_mod,
            "  SODIUM ",
            ModStatusFilter::All
        ));
        assert!(ModsPage::matches_mod_entry(
            &enabled_mod,
            "fabric-0.6",
            ModStatusFilter::Enabled
        ));
        assert!(ModsPage::matches_mod_entry(
            &disabled_mod,
            "DISABLED",
            ModStatusFilter::Disabled
        ));
        assert!(!ModsPage::matches_mod_entry(
            &enabled_mod,
            "lithium",
            ModStatusFilter::All
        ));
    }

    #[test]
    fn test_format_batch_toggle_toast() {
        let skipped_only = BatchModResult {
            succeeded: Vec::new(),
            skipped: vec!["a.jar".to_string()],
            failed: Vec::new(),
        };
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_batch_toggle_toast(true, &skipped_only)),
            "Selected mods are already enabled"
        );
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_batch_toggle_toast(false, &skipped_only)),
            "Selected mods are already disabled"
        );

        let all_ok = BatchModResult {
            succeeded: vec!["a.jar".to_string(), "b.jar".to_string()],
            skipped: Vec::new(),
            failed: Vec::new(),
        };
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_batch_toggle_toast(true, &all_ok)),
            "Enabled 2 mods"
        );
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_batch_toggle_toast(false, &all_ok)),
            "Disabled 2 mods"
        );

        let partial = BatchModResult {
            succeeded: vec!["a.jar".to_string()],
            skipped: Vec::new(),
            failed: vec![(
                "b.jar".to_string(),
                CoreError::ModNotFound {
                    name: "b.jar".to_string(),
                },
            )],
        };
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_batch_toggle_toast(true, &partial)),
            "Enabled 1 mods, 1 failed"
        );
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_batch_toggle_toast(false, &partial)),
            "Disabled 1 mods, 1 failed"
        );
    }

    #[test]
    fn test_format_delete_toast() {
        let all_ok = BatchModResult {
            succeeded: vec!["a.jar".to_string(), "b.jar".to_string()],
            skipped: Vec::new(),
            failed: Vec::new(),
        };
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_delete_toast(&all_ok)),
            "Deleted 2 mods"
        );

        let all_failed = BatchModResult {
            succeeded: Vec::new(),
            skipped: Vec::new(),
            failed: vec![(
                "missing.jar".to_string(),
                CoreError::ModNotFound {
                    name: "missing.jar".to_string(),
                },
            )],
        };
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_delete_toast(&all_failed)),
            "Failed to find mod missing.jar"
        );

        let partial = BatchModResult {
            succeeded: vec!["a.jar".to_string()],
            skipped: Vec::new(),
            failed: vec![(
                "missing.jar".to_string(),
                CoreError::ModNotFound {
                    name: "missing.jar".to_string(),
                },
            )],
        };
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_delete_toast(&partial)),
            "Deleted 1 mods, 1 failed"
        );
    }

    #[test]
    fn test_format_import_toast() {
        let skipped_only = BatchModResult {
            succeeded: Vec::new(),
            skipped: vec!["a.jar".to_string(), "b.jar".to_string()],
            failed: Vec::new(),
        };
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_import_toast(&skipped_only)),
            "Skipped 2 mods already in this instance"
        );

        let all_ok = BatchModResult {
            succeeded: vec![
                "a.jar".to_string(),
                "b.jar".to_string(),
                "c.jar".to_string(),
            ],
            skipped: Vec::new(),
            failed: Vec::new(),
        };
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_import_toast(&all_ok)),
            "Imported 3 mods"
        );

        let all_failed = BatchModResult {
            succeeded: Vec::new(),
            skipped: Vec::new(),
            failed: vec![(
                "notes.txt".to_string(),
                CoreError::InvalidFileName {
                    name: "notes.txt".to_string(),
                },
            )],
        };
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_import_toast(&all_failed)),
            "Invalid filename: notes.txt"
        );

        let partial = BatchModResult {
            succeeded: vec!["a.jar".to_string()],
            skipped: Vec::new(),
            failed: vec![(
                "notes.txt".to_string(),
                CoreError::InvalidFileName {
                    name: "notes.txt".to_string(),
                },
            )],
        };
        assert_eq!(
            strip_bidi_isolates(&ModsPage::format_import_toast(&partial)),
            "Imported 1 mods, 1 failed"
        );
    }
}

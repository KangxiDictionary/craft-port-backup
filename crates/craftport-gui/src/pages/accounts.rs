// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;
use std::sync::Arc;

use craftport_auth::microsoft::microsoft_client_id;
use craftport_auth::{Account, AccountStore, AccountType, CredentialStore};
use craftport_core::LauncherConfig;
use gtk::{gdk, prelude::*};
use libadwaita::prelude::*;
use relm4::ComponentParts;
use relm4::{SharedState, prelude::*};
use tracing::error;
use uuid::Uuid;

use crate::skin::SkinCache;
use crate::t;

const XBOX_STORE_URL: &str =
    "https://www.xbox.com/games/store/minecraft-java-bedrock-edition-for-pc/9nxp44l49shj";

#[derive(Debug, Clone)]
pub struct AccountRow {
    account: Account,
    is_active: bool,
    avatar: Option<gdk::Texture>,
}

#[derive(Debug)]
pub struct AccountRowInit {
    account: Account,
    is_active: bool,
    skin_cache: Arc<SkinCache>,
}

#[derive(Debug)]
pub enum AccountRowInput {
    SetActive(bool),
}

#[derive(Debug)]
pub enum AccountRowOutput {
    Select(Uuid),
    Remove(Uuid),
}

impl AccountRow {
    fn account_type_label(&self) -> String {
        match self.account.account_type {
            AccountType::Offline => t!("account-type-offline", "Offline"),
            AccountType::Microsoft => t!("account-type-microsoft", "Microsoft"),
        }
    }
}

#[relm4::factory(pub)]
impl FactoryComponent for AccountRow {
    type Init = AccountRowInit;
    type Input = AccountRowInput;
    type Output = AccountRowOutput;
    type CommandOutput = Option<gdk::Texture>;
    type ParentWidget = adw::PreferencesGroup;

    view! {
        #[root]
        #[name = "row"]
        adw::ActionRow {
            #[watch]
            set_title: &self.account.username,
            #[watch]
            set_subtitle: &self.account_type_label(),

            set_selectable: false,
            set_focus_on_click: false,
            // Clicking the action row selects the current user.
            set_activatable: true,
            connect_activated[sender, uuid = self.account.uuid] => move |_| {
                let _ = sender.output(AccountRowOutput::Select(uuid));
            },

            add_prefix = &gtk::Image {
                set_pixel_size: 40,
                set_valign: gtk::Align::Center,
                set_icon_name: Some("craftport-default-avatar"),
                #[watch]
                set_visible: self.avatar.is_none(),
            },

            add_prefix = &gtk::Image {
                set_pixel_size: 40,
                set_valign: gtk::Align::Center,
                set_overflow: gtk::Overflow::Hidden,
                add_css_class: "account-avatar",
                #[watch]
                set_visible: self.avatar.is_some(),
                #[watch]
                set_paintable: self.avatar.as_ref(),
            },

            #[name = "select_check"]
            add_suffix = &gtk::CheckButton {
                set_valign: gtk::Align::Center,
                add_css_class: "selection-mode",
                set_can_focus: false,
                set_can_target: false,
                #[watch]
                set_active: self.is_active,
            },

            add_suffix = &gtk::Button {
                set_icon_name: "user-trash-symbolic",
                set_valign: gtk::Align::Center,
                add_css_class: "flat",
                #[watch]
                set_tooltip_text: Some(&t!("accounts-tooltip-remove","Remove account")),
                connect_clicked[delete_dialog, row] => move |_| {
                    delete_dialog.present(Some(&row));
                },
            },

        },

        #[name = "delete_dialog"]
        adw::AlertDialog {
            #[watch]
            set_heading: Some(&t!("accounts-delete-dialog-heading","Delete Account")),
            #[watch]
            set_body: &t!("accounts-delete-dialog-body","Are you sure you want to delete account \"{username}\"?", username = self.account.username),

            add_response: ("cancel", &t!("accounts-delete-dialog-cancel","Cancel")),
            add_response: ("delete", &t!("accounts-delete-dialog-delete","Delete")),

            #[watch]
            set_response_label: ("cancel", &t!("accounts-delete-dialog-cancel","Cancel")),
            #[watch]
            set_response_label: ("delete", &t!("accounts-delete-dialog-delete","Delete")),

            set_response_appearance: ("delete", adw::ResponseAppearance::Destructive),
            set_default_response: Some("cancel"),
            set_close_response: "cancel",

            connect_response: (Some("delete"), {
                let sender = sender.clone();
                let uuid = self.account.uuid;
                move |_, _| {
                    let _ = sender.output(AccountRowOutput::Remove(uuid));
                }
            }),

        }

    }

    fn init_model(init: Self::Init, _index: &Self::Index, sender: FactorySender<Self>) -> Self {
        let avatar = init
            .account
            .skin_url
            .as_deref()
            .and_then(|url| init.skin_cache.get(url));

        if avatar.is_none()
            && let Some(url) = init.account.skin_url.clone()
        {
            sender.oneshot_command(async move { init.skin_cache.load(&url).await });
        }

        Self {
            account: init.account,
            is_active: init.is_active,
            avatar,
        }
    }

    fn update(&mut self, msg: Self::Input, _sender: FactorySender<Self>) {
        match msg {
            AccountRowInput::SetActive(active) => {
                self.is_active = active;
            }
        }
    }

    fn update_cmd(&mut self, msg: Self::CommandOutput, _sender: FactorySender<Self>) {
        if let Some(tex) = msg {
            self.avatar = Some(tex);
        }
    }
}

pub struct AccountsPage {
    accounts: Arc<SharedState<AccountStore>>,
    config: Arc<SharedState<LauncherConfig>>,
    skin_cache: Arc<SkinCache>,
    accounts_path: PathBuf,
    account_rows: FactoryVecDeque<AccountRow>,
    add_offline_dialog: adw::AlertDialog,
    username_entry: gtk::Entry,
    offline_disabled_dialog: adw::AlertDialog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountsOutput {
    ShowToast(String),
    RequestMicrosoftLogin,
}

#[derive(Debug)]
pub enum AccountsInput {
    AddOfflineAccount(String),
    RequestAddOffline,
    StartMicrosoftLogin,
    OpenXboxStore,
    SelectAccount(Uuid),
    RemoveAccount(Uuid),
    Refresh,
}

#[derive(Debug)]
pub struct AccountsInit {
    pub store: Arc<SharedState<AccountStore>>,
    pub config: Arc<SharedState<LauncherConfig>>,
    pub accounts_path: PathBuf,
    pub client: reqwest::Client,
    pub skin_cache: Arc<SkinCache>,
}

impl AccountsPage {
    fn save_accounts(&self, sender: &ComponentSender<Self>) {
        if let Err(err) = self.accounts.read().save(&self.accounts_path) {
            error!("Failed to save accounts: {err}");
            let msg = t!(
                "accounts-error-save-accounts",
                "Failed to save accounts: {err}",
                err = err
            );
            let _ = sender.output(AccountsOutput::ShowToast(msg));
        }
    }

    fn rebuild_rows(&mut self) {
        let store = self.accounts.read();
        let active_uuid = store.active_uuid();
        let mut guard = self.account_rows.guard();
        guard.clear();
        for account in store.accounts() {
            let is_active = Some(account.uuid) == active_uuid;
            guard.push_back(AccountRowInit {
                account: account.clone(),
                is_active,
                skin_cache: Arc::clone(&self.skin_cache),
            });
        }
    }
}

#[relm4::component(pub)]
impl Component for AccountsPage {
    type Init = AccountsInit;
    type Output = AccountsOutput;
    type Input = AccountsInput;
    type CommandOutput = ();

    view! {
        #[root]
        #[name = "page"]
        adw::PreferencesPage {
            #[watch]
            set_title: &t!("accounts-page-title","Accounts"),

            #[local_ref]
            accounts_group -> adw::PreferencesGroup {
                #[watch]
                set_title: &t!("accounts-group-title","Accounts"),
                #[watch]
                set_description: Some(&t!("accounts-group-description","Select an account to launch Minecraft")),

                #[wrap(Some)]
                set_header_suffix = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 8,
                    set_valign: gtk::Align::Center,

                    gtk::Button {
                        add_css_class: "flat",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_tooltip_text: Some(&t!("accounts-group-tooltip-sign-in-microsoft","Sign in with a Microsoft account")),

                        #[watch]
                        set_sensitive: microsoft_client_id().is_some(),
                        connect_clicked => AccountsInput::StartMicrosoftLogin,

                        adw::ButtonContent {
                            set_icon_name: "avatar-default-symbolic",
                            #[watch]
                            set_label: &t!("accounts-group-button-microsoft","Microsoft Login"),
                        }
                    },


                    gtk::Button {
                        add_css_class: "flat",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_tooltip_text: Some(&t!("accounts-group-tooltip-add-offline","Add an offline account")),

                        adw::ButtonContent {
                            set_icon_name: "list-add-symbolic",
                            #[watch]
                            set_label: &t!("accounts-group-button-add-offline","Add Offline"),
                        },

                      connect_clicked => AccountsInput::RequestAddOffline,
                    },
                }

            }


        },

        // Dialog for offline login.
        #[local_ref]
        add_offline_dialog -> adw::AlertDialog {
            #[watch]
            set_heading: Some(&t!("add-offline-dialog-heading","Add Offline Account")),
            #[watch]
            set_body: &t!("add-offline-dialog-body","Enter a Minecraft username (3-16 characters, letters, numbers, and underscores)."),

            add_response: ("cancel", &t!("add-offline-dialog-cancel","Cancel")),
            add_response: ("add", &t!("add-offline-dialog-add","Add")),
            #[watch]
            set_response_label: ("cancel", &t!("add-offline-dialog-cancel", "Cancel")),
            #[watch]
            set_response_label: ("add", &t!("add-offline-dialog-add", "Add")),
            set_response_appearance: ("add", adw::ResponseAppearance::Suggested),
            set_default_response: Some("add"),
            set_close_response: "cancel",

            #[local_ref]
            #[wrap(Some)]
            set_extra_child = username_entry -> gtk::Entry {
                #[watch]
                set_placeholder_text: Some(&t!("username-entry-placeholder-text","Username (e.g. Steve)")),
                set_activates_default: true,
            },

            connect_response: (Some("add"), {
                let sender = sender.clone();
                let username_entry = username_entry.clone();
                move |_, _| {
                    let username = username_entry.text().trim().to_owned();
                    sender.input(AccountsInput::AddOfflineAccount(username));
                }
            }),

        },

        #[local_ref]
        offline_disabled_dialog -> adw::AlertDialog {
            #[watch]
            set_heading: Some(&t!("offline-disabled-dialog-heading","Offline Mode Unavailable")),
            #[watch]
            set_body: &t!("offline-disabled-dialog-body","You must launch the game at least once with an official Microsoft account before adding an offline account."),

            add_response: ("cancel", &t!("offline-disabled-dialog-cancel","Cancel")),
            add_response: ("store", &t!("offline-disabled-dialog-get-minecraft", "Get Minecraft")),

            #[watch]
            set_response_label: ("cancel", &t!("offline-disabled-dialog-cancel","Cancel")),
            #[watch]
            set_response_label: ("store", &t!("offline-disabled-dialog-get-minecraft", "Get Minecraft")),

            set_close_response: "cancel",

            set_response_appearance: ("store", adw::ResponseAppearance::Suggested),
            set_default_response: Some("store"),

            connect_response: (Some("store"), {
                let sender = sender.clone();
                move |_, _| {
                    sender.input(AccountsInput::OpenXboxStore);
                }
            }),

        },


    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: relm4::prelude::ComponentSender<Self>,
    ) -> relm4::prelude::ComponentParts<Self> {
        let account_rows = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::default())
            .forward(sender.input_sender(), |output| match output {
                AccountRowOutput::Select(uuid) => AccountsInput::SelectAccount(uuid),
                AccountRowOutput::Remove(uuid) => AccountsInput::RemoveAccount(uuid),
            });

        init.store
            .subscribe(sender.input_sender(), |_| AccountsInput::Refresh);
        init.config
            .subscribe(sender.input_sender(), |_| AccountsInput::Refresh);

        let mut model = AccountsPage {
            accounts: init.store,
            config: init.config,
            accounts_path: init.accounts_path,
            skin_cache: init.skin_cache,
            account_rows,
            add_offline_dialog: adw::AlertDialog::new(None, None),
            username_entry: gtk::Entry::new(),
            offline_disabled_dialog: adw::AlertDialog::new(None, None),
        };

        model.rebuild_rows();

        let add_offline_dialog = &model.add_offline_dialog;
        let username_entry = &model.username_entry;
        let offline_disabled_dialog = &model.offline_disabled_dialog;
        let accounts_group = model.account_rows.widget();
        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match msg {
            AccountsInput::AddOfflineAccount(username) => match Account::new_offline(username) {
                Ok(account) => {
                    self.accounts.write().add_account(account);
                    self.save_accounts(&sender);
                    self.rebuild_rows();
                }

                Err(err) => {
                    error!("Invalid username: {err}");
                    let msg = t!(
                        "accounts-error-invalid-username",
                        "Invalid username: {err}",
                        err = err
                    );

                    let _ = sender.output(AccountsOutput::ShowToast(msg));
                }
            },

            AccountsInput::SelectAccount(uuid) => {
                let res = self.accounts.write().set_active_account(uuid).map(|_| ());

                if let Err(err) = res {
                    error!("Failed to select account: {err}");
                    let msg = t!(
                        "accounts-error-select-account",
                        "Failed to select account: {err}",
                        err = err
                    );
                    let _ = sender.output(AccountsOutput::ShowToast(msg));
                    return;
                }
                self.save_accounts(&sender);

                let mut guard = self.account_rows.guard();
                for i in 0..guard.len() {
                    if let Some(row) = guard.get_mut(i) {
                        row.is_active = row.account.uuid == uuid;
                    }
                }
            }

            AccountsInput::RemoveAccount(uuid) => {
                let is_microsoft = match self.accounts.write().remove_account(uuid) {
                    Ok(account) => account.account_type == AccountType::Microsoft,
                    Err(err) => {
                        error!("Failed to remove account: {err}");
                        let msg = t!(
                            "accounts-error-remove-account",
                            "Failed to remove account: {err}",
                            err = err
                        );

                        let _ = sender.output(AccountsOutput::ShowToast(msg));
                        return;
                    }
                };
                self.save_accounts(&sender);
                self.rebuild_rows();

                if is_microsoft {
                    let out = sender.output_sender().clone();
                    relm4::spawn(async move {
                        if let Err(err) = CredentialStore::delete(uuid).await {
                            error!("Failed to remove tokens: {err}");
                            let msg = t!(
                                "accounts-error-remove-tokens",
                                "Failed to remove tokens: {err}",
                                err = err
                            );
                            let _ = out.send(AccountsOutput::ShowToast(msg));
                        }
                    });
                }
            }

            AccountsInput::OpenXboxStore => {
                if let Err(err) = gtk::gio::AppInfo::launch_default_for_uri(
                    XBOX_STORE_URL,
                    gtk::gio::AppLaunchContext::NONE,
                ) {
                    error!("Failed to open browser: {err}");
                    let msg = t!(
                        "accounts-error-open-browser",
                        "Failed to open browser: {err}",
                        err = err
                    );

                    let _ = sender.output(AccountsOutput::ShowToast(msg));
                }
            }

            AccountsInput::RequestAddOffline => {
                let enable = self.config.read().enable_offline;
                if enable {
                    self.username_entry.set_text("");
                    self.add_offline_dialog.present(Some(root));
                } else {
                    self.offline_disabled_dialog.present(Some(root));
                }
            }
            AccountsInput::Refresh => {
                self.rebuild_rows();
            }
            AccountsInput::StartMicrosoftLogin => {
                let _ = sender.output(AccountsOutput::RequestMicrosoftLogin);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_account_type_label() {
        let offline_row = AccountRow {
            account: Account {
                uuid: Uuid::nil(),
                username: "Steve".to_string(),
                account_type: AccountType::Offline,
                skin_url: None,
            },
            is_active: false,
            avatar: None,
        };
        assert_eq!(offline_row.account_type_label(), "Offline");

        let ms_row = AccountRow {
            account: Account {
                uuid: Uuid::nil(),
                username: "Alex".to_string(),
                account_type: AccountType::Microsoft,
                skin_url: None,
            },
            is_active: true,
            avatar: None,
        };
        assert_eq!(ms_row.account_type_label(), "Microsoft");
    }

    #[test]
    fn test_accounts_output_equality() {
        let msg1 = AccountsOutput::ShowToast("Test".to_string());
        let msg2 = AccountsOutput::ShowToast("Test".to_string());
        let msg3 = AccountsOutput::ShowToast("Other".to_string());
        assert_eq!(msg1, msg2);
        assert_ne!(msg1, msg3);
    }
}

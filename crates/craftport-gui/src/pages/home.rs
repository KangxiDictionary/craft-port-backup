// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::icons::PageIcon;
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use adw::prelude::*;
use craftport_auth::microsoft::{MicrosoftAuth, microsoft_client_id};
use craftport_auth::{Account, AccountStore, AccountType, CredentialStore};
use craftport_core::crash::{CrashContext, ExitReason};
use craftport_core::java::ManagedJavaVersion;
use craftport_core::launch::{JavaSelection, LaunchCommand};
use craftport_core::manager::InstanceManager;
use craftport_core::native_libs::{NativeLibKind, SystemNativeLibs};
use craftport_core::{CoreError, LauncherConfig, LauncherDirs, launch};
use craftport_minecraft::native_patch::NativePatchTable;
use craftport_minecraft::{AssetIndex, download};
use gtk::prelude::*;
use relm4::tokio::time::MissedTickBehavior;
use relm4::{Component, ComponentParts, ComponentSender, tokio};
use relm4::{SharedState, adw};
use thiserror::Error;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::i18n::LocalizeError;
use crate::t;

#[derive(Default)]
struct LaunchOptions {
    bypass_manual: bool,
    allow_java_fallback: bool,
}

struct LaunchContext {
    account: Account,
    instance: craftport_core::Instance,
    global_config: LauncherConfig,
    dirs: LauncherDirs,
    client: reqwest::Client,
    bulk_client: reqwest::Client,
    allow_java_fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaunchStage {
    #[default]
    Idle,

    Authenticating,

    LoadingMetadata,

    CheckingJava,

    CheckingIntegrity,

    PreparingRuntime,

    Launching,

    WaitingWindow,
}

impl LaunchStage {
    fn is_launching(&self) -> bool {
        *self != LaunchStage::Idle
    }

    fn fraction(&self) -> f64 {
        match self {
            LaunchStage::Idle => 0.0,
            LaunchStage::Authenticating => 0.1,
            LaunchStage::LoadingMetadata => 0.2,
            LaunchStage::CheckingJava => 0.3,
            LaunchStage::CheckingIntegrity => 0.6,
            LaunchStage::PreparingRuntime => 0.8,
            LaunchStage::Launching => 0.9,
            LaunchStage::WaitingWindow => 0.99,
        }
    }
    fn status_text(&self) -> Option<String> {
        match self {
            LaunchStage::Idle => None,
            LaunchStage::Authenticating => Some(t!(
                "launch-stage-authenticating",
                "Authenticating account..."
            )),
            LaunchStage::LoadingMetadata => Some(t!(
                "launch-stage-loading-metadata",
                "Loading version metadata..."
            )),
            LaunchStage::CheckingJava => {
                Some(t!("launch-stage-checking-java", "Checking Java runtime..."))
            }
            LaunchStage::CheckingIntegrity => Some(t!(
                "launch-stage-checking-integrity",
                "Verifying game files..."
            )),
            LaunchStage::PreparingRuntime => {
                Some(t!("launch-stage-prepare-runtime", "Preparing runtime..."))
            }
            LaunchStage::Launching => Some(t!("launch-stage-launching", "Launching Minecraft...")),
            LaunchStage::WaitingWindow => Some(t!(
                "launch-stage-waiting-window",
                "Waiting for game window..."
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LaunchError {
    #[error("Microsoft session for \"{username}\" has expired")]
    RefreshTokenExpired { username: String },

    #[error("Java version mismatch: required {required_major}, found {found_major}")]
    JavaFallback {
        required_major: u32,
        found_major: u32,
    },

    #[error("No compatible Java {required_major} runtime found")]
    JavaMissing {
        required_major: u32,
        found_major: Option<u32>,
    },

    #[error("{0}")]
    Other(String),
}

impl From<String> for LaunchError {
    fn from(msg: String) -> Self {
        Self::Other(msg)
    }
}

#[derive(Debug)]
pub enum HomeOutput {
    ShowToast(String),
    RequestClose,
    PromptReauth(String),
    OpenInstanceDetail(String),
    OpenManualDownloads {
        instance_id: String,
        launch_after: bool,
    },
    OpenJavaDownload,
    GameCrashed(Box<CrashContext>),
    /// A game process started or exited.
    GameRunningChanged(bool),
    /// A game process started for this instance.
    GameStarted(String),
}

#[derive(Debug)]
pub enum HomeInput {
    LaunchClicked,
    /// Terminate the running game process.
    KillGame,
    /// Trigger a watch update.
    Refresh,
    OpenInstanceSettings,
    SelectInstance(usize),
    SelectAccount(usize),
    LaunchBypass(String),
    LaunchAllowJavaFallback,
}

#[derive(Debug)]
pub enum HomeCmdOutput {
    UpdateProfile {
        uuid: Uuid,
        username: String,
        skin_url: Option<String>,
    },
    StageChanged(LaunchStage),
    /// The game process was spawned (pid is present on Unix).
    GameStarted {
        pid: Option<u32>,
        instance_id: String,
    },
    /// The game process exited.
    GameExited,
    LaunchFinished(Result<String, LaunchError>),
    GameWaitFailed {
        id: String,
        name: String,
        error: String,
    },
    ManualDownloadsRequired(String),
    ShowToast(String),
    ManualCheckPassed,
    GameCrashed(Box<CrashContext>),
}

pub struct HomePage {
    mgr: Arc<SharedState<InstanceManager>>,
    accounts: Arc<SharedState<AccountStore>>,
    config: Arc<SharedState<LauncherConfig>>,
    client: reqwest::Client,
    bulk_client: reqwest::Client,
    dirs: LauncherDirs,
    stage: LaunchStage,
    /// PID of the running game process, if any.
    game_pid: Option<u32>,
    /// Set when the user stops the game, to suppress the crash dialog.
    stopping: bool,

    instance_model: gtk::StringList,
    account_model: gtk::StringList,
    /// Prevent instance and account from generating redundant messages
    syncing: Rc<Cell<bool>>,
}

pub struct HomeInit {
    pub mgr: Arc<SharedState<InstanceManager>>,
    pub accounts: Arc<SharedState<AccountStore>>,
    pub config: Arc<SharedState<LauncherConfig>>,
    pub client: reqwest::Client,
    pub bulk_client: reqwest::Client,
    pub dirs: LauncherDirs,
}

impl HomePage {
    fn stop_button_label(&self) -> String {
        if self.stopping {
            t!("home-page-button-force-stop", "Force Stop")
        } else {
            t!("home-page-button-stop-game", "Stop Game")
        }
    }

    fn stop_button_icon(&self) -> &'static str {
        if self.stopping {
            "process-stop-symbolic"
        } else {
            "media-playback-stop-symbolic"
        }
    }

    /// Check whether the latest log contains "lwjgl version" or "lwjgl openal"
    /// Returning true means the window has already appeared.
    async fn check_window_appear(log_path: &Path, spawn_time: SystemTime) -> bool {
        let is_new_log = tokio::fs::metadata(log_path)
            .await
            .and_then(|m| m.modified())
            .is_ok_and(|mtime| mtime >= spawn_time);

        if !is_new_log {
            return false;
        }

        if let Ok(content) = tokio::fs::read_to_string(log_path).await {
            let content = content.to_lowercase();
            if content.contains("lwjgl version") || content.contains("lwjgl openal") {
                return true;
            }
        }

        false
    }

    async fn wait_window(
        game_dir: &Path,
        spawn_time: SystemTime,
        mut exit_rx: tokio::sync::oneshot::Receiver<()>,
    ) {
        let log_path = game_dir.join("logs").join("latest.log");

        let time_out = tokio::time::sleep(Duration::from_secs(30));
        tokio::pin!(time_out);

        let mut ticker = tokio::time::interval(Duration::from_millis(200));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = &mut time_out => break,
                _ = &mut exit_rx => break, // The process has exited; end the wait immediately!
                _ = ticker.tick() => {
                    if Self::check_window_appear(&log_path, spawn_time).await {
                        break;
                    }

                }
            }
        }
    }

    // Get access_token; refresh if expired and update username and skin_url
    pub async fn access_token(
        account: &mut Account,
        client: &reqwest::Client,
        client_id: Option<&str>,
    ) -> Result<String, LaunchError> {
        match account.account_type {
            AccountType::Offline => Ok("0".to_string()),
            AccountType::Microsoft => {
                let tokens = CredentialStore::get(account.uuid)
                    .await
                    .map_err(|err| err.to_i18n())?;
                // Return directly if the token has not expired
                if !tokens.is_expired() {
                    return Ok(tokens.access_token);
                }

                let Some(client_id) = client_id else {
                    return Err(t!("launch-error-client-id-empty", "Client ID not set").into());
                };

                let res = MicrosoftAuth::refresh(client, client_id, &tokens.refresh_token)
                    .await
                    .map_err(|err| match err {
                        craftport_auth::AuthError::RefreshTokenExpired => {
                            LaunchError::RefreshTokenExpired {
                                username: account.username.clone(),
                            }
                        }
                        other => LaunchError::Other(other.to_i18n()),
                    })?;

                if res.uuid.parse::<Uuid>().ok() != Some(account.uuid) {
                    return Err(t!("launch-error-uuid-mismatch", "UUIDs do not match").into());
                }

                CredentialStore::set(account.uuid, &res.tokens)
                    .await
                    .map_err(|err| err.to_i18n())?;

                // Update username
                if account.username != res.username {
                    account.username = res.username;
                }

                if account.skin_url != res.skin_url {
                    account.skin_url = res.skin_url;
                }

                Ok(res.tokens.access_token)
            }
        }
    }

    async fn run_launch(
        ctx: LaunchContext,
        out: &relm4::Sender<HomeCmdOutput>,
    ) -> Result<String, LaunchError> {
        let mut account = ctx.account;
        let client = ctx.client;
        let bulk_client = ctx.bulk_client;
        let instance = ctx.instance;
        let dirs = ctx.dirs;
        let global_config = ctx.global_config;
        let allow_java_fallback = ctx.allow_java_fallback;

        // Log in to obtain an access token.
        let _ = out.send(HomeCmdOutput::StageChanged(LaunchStage::Authenticating));
        let old_username = account.username.clone();
        let old_skin_url = account.skin_url.clone();
        let access_token =
            Self::access_token(&mut account, &client, microsoft_client_id().as_deref()).await?;

        if old_username != account.username || old_skin_url != account.skin_url {
            let _ = out.send(HomeCmdOutput::UpdateProfile {
                uuid: account.uuid,
                username: account.username.clone(),
                skin_url: account.skin_url.clone(),
            });
        }

        // Load version metadata, updating the local copy if Mojang's version has changed
        // Falls back to local cache when offline
        // Skip refreshing metadata if `skip_integrity_check` is enabled.
        let _ = out.send(HomeCmdOutput::StageChanged(LaunchStage::LoadingMetadata));
        let mut metadata = if instance.config.skip_integrity_check {
            instance.load_metadata().map_err(|e| {
                t!(
                    "launch-error-metadata",
                    "Failed to load version metadata: {e}",
                    e = e
                )
            })?
        } else {
            instance
                .refresh_and_load_metadata(&client, &dirs, global_config.download_source)
                .await
                .map_err(|e| {
                    t!(
                        "launch-error-metadata",
                        "Failed to load version metadata: {e}",
                        e = e
                    )
                })?
        };

        // Validate and select a matching Java runtime.
        let _ = out.send(HomeCmdOutput::StageChanged(LaunchStage::CheckingJava));

        let raw_required = metadata
            .java_version
            .as_ref()
            .map_or(8, |j| j.major_version);
        let required_major = ManagedJavaVersion::from_required_major(raw_required)
            .map_or(raw_required, ManagedJavaVersion::major);

        let java = match launch::select_java(&instance, &global_config, &metadata) {
            Ok(JavaSelection::Matched(j)) => j,
            Ok(JavaSelection::Fallback { java, .. }) if allow_java_fallback => java,
            Ok(JavaSelection::Fallback {
                required_major,
                java,
            }) => {
                return Err(LaunchError::JavaFallback {
                    required_major,
                    found_major: java.info.major_version,
                });
            }
            Err(CoreError::JavaNotFound) => {
                return Err(LaunchError::JavaMissing {
                    required_major,
                    found_major: None,
                });
            }
            Err(CoreError::JavaVersionMismatch {
                required_major,
                found_major,
                ..
            }) => {
                return Err(LaunchError::JavaMissing {
                    required_major,
                    found_major: Some(found_major),
                });
            }
            Err(e) => return Err(LaunchError::Other(e.to_i18n())),
        };

        if let Some(arch) = java.info.arch {
            if let Some(table) =
                NativePatchTable::for_arch(arch).map_err(|e| LaunchError::Other(e.to_i18n()))?
            {
                info!(
                    "Applying native library patch for {}",
                    arch.linux_platform_id()
                );
                metadata.apply_native_patch(table);
            }
        } else {
            warn!(
                "Failed to detect architecture for Java runtime at {}",
                java.path.display()
            );
        }

        // Validate and concurrently compare all files (client.jar, libraries, assets).
        // Skip this stage if `skip_integrity_check` is enabled.

        let asset_index: Option<AssetIndex> = if instance.config.skip_integrity_check {
            match AssetIndex::load_local(&metadata.asset_index.id, &dirs.assets_dir()) {
                Ok(asset_index) => Some(asset_index),
                Err(err) => {
                    warn!("Failed to load local asset index: {err}");
                    None
                }
            }
        } else {
            let _ = out.send(HomeCmdOutput::StageChanged(LaunchStage::CheckingIntegrity));

            let asset_index = AssetIndex::fetch_and_verify(
                &client,
                &metadata.asset_index,
                &dirs.assets_dir(),
                global_config.download_source,
            )
            .await
            .map_err(|e| {
                t!(
                    "launch-error-asset-index",
                    "Failed to verify asset index: {e}",
                    e = e
                )
            })?;

            let tasks = instance.download_tasks(&metadata, &asset_index, &dirs);
            let tasks = instance.check_integrity(tasks);
            download::download_all(
                &client,
                &bulk_client,
                tasks,
                global_config.download_source,
                global_config.max_concurrent_downloads,
                None,
            )
            .await
            .map_err(|e| {
                t!(
                    "launch-error-resources",
                    "Failed to verify resources: {e}",
                    e = e
                )
            })?;

            Some(asset_index)
        };

        // Extract native libraries and prepare legacy asset mappings.
        let _ = out.send(HomeCmdOutput::StageChanged(LaunchStage::PreparingRuntime));
        let inst_clone = instance.clone();
        let dirs_clone = dirs.clone();
        let metadata_clone = metadata.clone();
        let language = global_config.language;

        let auto_lang = if instance.config.custom_settings {
            instance
                .config
                .auto_game_language
                .unwrap_or(global_config.auto_game_language)
        } else {
            global_config.auto_game_language
        };

        let is_64bit = java.info.is_64bit;

        let use_system_libs =
            LaunchCommand::should_use_system_native_libs(&instance, &global_config);

        let system_libs = tokio::task::spawn_blocking(
            move || -> craftport_core::Result<Option<SystemNativeLibs>> {
                inst_clone.prepare_runtime(&metadata_clone, asset_index.as_ref(), &dirs_clone)?;
                if auto_lang && let Some(asset_index) = asset_index.as_ref() {
                    inst_clone.ensure_language(language, asset_index);
                }

                let libs = if use_system_libs {
                    let libs = SystemNativeLibs::detect(is_64bit);
                    libs.apply_lwjgl2_overrides(&inst_clone.natives_dir(), is_64bit);
                    Some(libs)
                } else {
                    None
                };

                Ok(libs)
            },
        )
        .await
        .map_err(|e| {
            t!(
                "launch-error-runtime-execution",
                "Runtime task execution error: {e}",
                e = e
            )
        })?
        .map_err(|e| {
            t!(
                "launch-error-prepare-runtime",
                "Failed to prepare runtime: {e}",
                e = e
            )
        })?;

        // Check whether this version is vulnerable to Minecraft2Shell
        // Check only when system libraries are not used; assume system libraries are safe by default
        let using_system_freetype = system_libs
            .as_ref()
            .is_some_and(|libs| libs.get(NativeLibKind::FreeType).is_some());

        if !instance.config.disable_default_lwjgl
            && !using_system_freetype
            && let Some(version) = metadata.vulnerable_freetype_version()
        {
            warn!(
                "Instance '{}' uses unpatched org.lwjgl:lwjgl-freetype ({version}); avoid untrusted server resource packs",
                instance.id()
            );
            let _ = out.send(HomeCmdOutput::ShowToast(t!(
                "launch-warning-vulnerable-freetype",
                "This version uses an unpatched FreeType library; avoid untrusted server resource packs"
            )));
        }

        // Assemble the launch command and start the game process.
        let _ = out.send(HomeCmdOutput::StageChanged(LaunchStage::Launching));
        let cmd = LaunchCommand::build(
            &instance,
            &global_config,
            &dirs,
            &metadata,
            &account,
            &access_token,
            &java,
        )
        .map_err(|e| {
            t!(
                "launch-error-build-command",
                "Failed to build launch command: {e}",
                e = e
            )
        })?;

        let spawn_time = SystemTime::now();

        let process = cmd.spawn().await.map_err(|e| {
            t!(
                "launch-error-spawn-process",
                "Failed to spawn game process: {e}",
                e = e
            )
        })?;

        let pid = process.id;
        let launched_instance = instance.id().to_owned();
        let _ = out.send(HomeCmdOutput::GameStarted {
            pid,
            instance_id: launched_instance,
        });

        // A background standalone task monitors the process exit.
        let pid = process.id;
        let inst_name = instance.config.name.clone();
        let inst_id = instance.id().to_owned();
        let out_bg = out.clone();
        let game_version = instance.config.game_version.clone();
        let mod_loader = instance.config.mod_loader;
        let mod_loader_version = instance.config.mod_loader_version.clone();
        let game_dir = instance.game_dir().to_path_buf();
        let launcher_logs_dir = dirs.logs_dir();
        let java_version = java.info.version.clone();
        let max_memory_mb = cmd.max_memory_mb;

        let (exit_tx, exit_rx) = tokio::sync::oneshot::channel::<()>();

        tokio::spawn(async move {
            let status = process.wait().await;
            let _ = exit_tx.send(());
            let _ = out_bg.send(HomeCmdOutput::GameExited);

            match status {
                Err(err) => {
                    let _ = out_bg.send(HomeCmdOutput::GameWaitFailed {
                        id: inst_id,
                        name: inst_name,
                        error: err.to_string(),
                    });
                }
                Ok(status) => {
                    if let Some(exit_reason) = ExitReason::from_status(status) {
                        let ctx = CrashContext {
                            instance_id: inst_id,
                            instance_name: inst_name,
                            game_version,
                            mod_loader,
                            mod_loader_version,
                            game_dir,
                            launcher_logs_dir,
                            spawn_time,
                            pid,
                            java_version,
                            max_memory_mb,
                            exit_reason,
                        };

                        let _ = out_bg.send(HomeCmdOutput::GameCrashed(Box::new(ctx)));
                    }
                }
            }
        });

        // Wait for the game window to appear.
        let _ = out.send(HomeCmdOutput::StageChanged(LaunchStage::WaitingWindow));
        Self::wait_window(instance.game_dir(), spawn_time, exit_rx).await;

        Ok(instance.id().to_string())
    }

    fn launch(&mut self, sender: ComponentSender<Self>, options: LaunchOptions) {
        // Check whether an account is selected.
        let account = match self.accounts.read().active_account().cloned() {
            Some(acc) => acc,
            None => {
                let _ = sender.output(HomeOutput::ShowToast(t!(
                    "launch-error-account-not-select",
                    "Please select an account first"
                )));
                return;
            }
        };

        // Check whether an instance is selected.
        let instance = match self.mgr.read().active_instance().cloned() {
            Some(inst) => inst,
            None => {
                let _ = sender.output(HomeOutput::ShowToast(t!(
                    "launch-error-instance-not-select",
                    "Please select an instance first"
                )));
                return;
            }
        };

        // Thanks to CurseForge, add an extra startup check to ensure the modpack doesn't break
        if !options.bypass_manual && craftport_core::manual::exists(instance.game_dir()) {
            if self.stage.is_launching() {
                return;
            }
            self.stage = LaunchStage::CheckingIntegrity;

            let dir = instance.game_dir().to_path_buf();
            let instance_id = instance.id().to_owned();

            sender.oneshot_command(async move {
                let check_res = tokio::task::spawn_blocking(move || -> Result<bool, String> {
                    let files = craftport_core::manual::load(&dir).map_err(|e| e.to_i18n())?;
                    let missing = craftport_core::manual::find_missing(&dir, &files)
                        .map_err(|e| e.to_i18n())?;
                    let has_required = missing.iter().any(|f| f.required);

                    if !has_required {
                        if let Err(err) = craftport_core::manual::clear(&dir) {
                            warn!("Failed to clear manual downloads list: {err}");
                        }
                    } else if missing.len() < files.len()
                        && let Err(err) = craftport_core::manual::save(&dir, &missing)
                    {
                        warn!("Failed to update manual downloads list: {err}");
                    }

                    Ok(has_required)
                })
                .await;

                match check_res {
                    Ok(Ok(true)) => HomeCmdOutput::ManualDownloadsRequired(instance_id),
                    Ok(Ok(false)) => HomeCmdOutput::ManualCheckPassed,
                    Ok(Err(err)) => HomeCmdOutput::LaunchFinished(Err(LaunchError::Other(err))),
                    Err(err) => {
                        HomeCmdOutput::LaunchFinished(Err(LaunchError::Other(err.to_string())))
                    }
                }
            });

            return;
        }

        let client = self.client.clone();
        let bulk_client = self.bulk_client.clone();
        let dirs = self.dirs.clone();
        let global_config = self.config.read().clone();

        let ctx = LaunchContext {
            account,
            instance,
            global_config,
            dirs,
            client,
            bulk_client,
            allow_java_fallback: options.allow_java_fallback,
        };

        sender.command(move |out, shutdown| {
            shutdown
                .register(async move {
                    let result: Result<String, LaunchError> = Self::run_launch(ctx, &out).await;
                    let _ = out.send(HomeCmdOutput::LaunchFinished(result));
                })
                .drop_on_shutdown()
        });
    }

    /// Top title: displays the name of the currently selected instance; displays a hint when there is no instance.
    fn active_instance_icon(&self) -> &'static str {
        self.mgr
            .read()
            .active_instance()
            .map(crate::icons::instance_icon)
            .unwrap_or(PageIcon::Game.name())
    }

    fn status_title(&self) -> String {
        let mgr = self.mgr.read();
        match mgr.active_instance() {
            Some(inst) => inst.config.name.clone(),
            None => t!("home-page-no-instance", "No instance selected"),
        }
    }

    /// Top subtitle: displays e.g. "Minecraft 1.16.5 · Fabric"; returns None when there is no instance.
    fn status_subtitle(&self) -> Option<String> {
        let mgr = self.mgr.read();
        mgr.active_instance().map(|inst| {
            format!(
                "Minecraft {} · {}",
                inst.config.game_version,
                inst.config.mod_loader.label()
            )
        })
    }

    fn refresh_models(&mut self) {
        self.syncing.set(true);

        let mgr = self.mgr.read();
        let inst_names: Vec<&str> = mgr
            .instances
            .iter()
            .map(|i| i.config.name.as_str())
            .collect();
        // StringList::splice clears the list and re-inserts it.
        // GTK DropDown will reset selected to 0 on the spot and trigger connect_selected_notify immediately.
        // If not blocked, a new useless message will be generated
        self.instance_model
            .splice(0, self.instance_model.n_items(), &inst_names);
        drop(mgr);

        let accounts = self.accounts.read();
        let acc_labels: Vec<String> = accounts
            .accounts()
            .iter()
            .map(|acc| {
                let type_label = match acc.account_type {
                    AccountType::Offline => t!("account-type-offline", "Offline"),
                    AccountType::Microsoft => t!("account-type-microsoft", "Microsoft"),
                };
                format!("{} · {}", acc.username, type_label)
            })
            .collect();

        let acc_refs: Vec<&str> = acc_labels.iter().map(|s| s.as_str()).collect();
        self.account_model
            .splice(0, self.account_model.n_items(), &acc_refs);

        self.syncing.set(false);
    }

    fn active_instance_index(&self) -> u32 {
        let mgr = self.mgr.read();
        mgr.config
            .active_id
            .as_deref()
            .and_then(|id| mgr.instances.iter().position(|i| i.id() == id))
            .map(|pos| pos as u32)
            .unwrap_or(gtk::INVALID_LIST_POSITION)
    }

    fn active_account_index(&self) -> u32 {
        let accounts = self.accounts.read();
        accounts
            .active_uuid()
            .and_then(|uuid| accounts.accounts().iter().position(|a| a.uuid == uuid))
            .map(|pos| pos as u32)
            .unwrap_or(gtk::INVALID_LIST_POSITION)
    }

    /// Just build it directly here; no need to save the dialog or anything like that.
    fn present_java_dialog(
        root: &adw::StatusPage,
        sender: &ComponentSender<Self>,
        heading: &str,
        body: &str,
        allow_launch_anyway: bool,
    ) {
        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .body(body)
            .build();

        dialog.add_response("cancel", &t!("launch-java-dialog-cancel", "Cancel"));
        if allow_launch_anyway {
            dialog.add_response(
                "launch",
                &t!("launch-java-dialog-launch-anyway", "Launch Anyway"),
            );
        }
        dialog.add_response(
            "download",
            &t!("launch-java-dialog-download", "Go to Download"),
        );

        dialog.set_response_appearance("download", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("download"));
        dialog.set_close_response("cancel");

        let sender = sender.clone();
        dialog.connect_response(None, move |_, response| match response {
            "download" => {
                let _ = sender.output(HomeOutput::OpenJavaDownload);
            }
            "launch" => {
                sender.input(HomeInput::LaunchAllowJavaFallback);
            }
            _ => {}
        });

        dialog.present(Some(root));
    }
}

#[relm4::component(pub)]
impl Component for HomePage {
    type Init = HomeInit;
    type Input = HomeInput;
    type Output = HomeOutput;
    type CommandOutput = HomeCmdOutput;

    view! {
        adw::StatusPage {
            set_vexpand: true,
            // Display compactly to prevent icons from becoming too large.
            add_css_class: "compact",
            #[watch]
            set_icon_name: Some(model.active_instance_icon()),

            #[wrap(Some)]
            set_child = &adw::Clamp {
                set_maximum_size: 420,
                set_tightening_threshold: 360,

                gtk::Box {

                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 24,

                    gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_spacing: 6,

                        gtk::Label {
                            add_css_class: "title-1",
                            #[watch]
                            set_label: &model.status_title(),
                        },

                        gtk::Label {
                            add_css_class: "dim-label",
                            #[watch]
                            set_visible: model.mgr.read().active_instance().is_some(),
                            #[watch]
                            set_label: &model.status_subtitle().unwrap_or_default(),
                        },
                    },

                    adw::PreferencesGroup {
                        #[watch]
                        set_sensitive: !model.stage.is_launching() || model.game_pid.is_some(),

                        add = &adw::ActionRow {
                            #[watch]
                            set_title: &t!("navigation-page-instances", "Instances"),

                            add_prefix = &gtk::Image {
                                set_icon_name: Some(PageIcon::Instances.name()),
                            },


                            add_suffix = &gtk::Button {
                                set_valign: gtk::Align::Center,
                                add_css_class: "flat",
                                set_icon_name: PageIcon::Settings.name(),
                                #[watch]
                                set_tooltip_text: Some(&t!("home-page-tooltip-instance-settings", "Instance settings")),
                                #[watch]
                                set_sensitive: model.mgr.read().active_instance().is_some(),
                                connect_clicked => HomeInput::OpenInstanceSettings,
                            },

                            #[name = "instance_dropdown"]
                            add_suffix = &gtk::DropDown {
                                add_css_class: "flat",
                                add_css_class: "home-selector",
                                set_valign: gtk::Align::Center,
                                set_model: Some(&instance_model),
                                #[watch]
                                set_selected: model.active_instance_index(),
                                #[watch]
                                set_sensitive: !model.mgr.read().instances.is_empty(),

                                connect_selected_notify[sender,syncing] => move |dropdown| {
                                    if syncing.get() {
                                        return;
                                    }
                                    let idx = dropdown.selected();
                                    if idx != gtk::INVALID_LIST_POSITION {
                                        sender.input(HomeInput::SelectInstance(idx as usize));
                                    }
                                },
                            },

                        },

                        add = &adw::ActionRow {
                            #[watch]
                            set_title: &t!("navigation-page-accounts", "Accounts"),

                            add_prefix = &gtk::Image {
                                set_icon_name: Some(PageIcon::Accounts.name()),
                            },

                            #[name = "account_dropdown"]
                            add_suffix = &gtk::DropDown {
                                add_css_class: "flat",
                                add_css_class: "home-selector",
                                set_valign: gtk::Align::Center,
                                set_model: Some(&account_model),
                                #[watch]
                                set_selected: model.active_account_index(),
                                #[watch]
                                set_sensitive: !model.accounts.read().accounts().is_empty(),

                                connect_selected_notify[sender, syncing] => move |dropdown| {
                                    if syncing.get() {
                                        return;
                                    }
                                    let idx = dropdown.selected();
                                    if idx != gtk::INVALID_LIST_POSITION {
                                        sender.input(HomeInput::SelectAccount(idx as usize));
                                    }
                                },
                            },

                        },


                    },

                    // Use a Stack so that the button and the progress card switch in place at the same position.
                    gtk::Stack {
                        // Enable vertical equal-height: force the Stack's height to always be locked to the height of the tallest child.
                        set_vhomogeneous: true,
                        set_transition_type: gtk::StackTransitionType::Crossfade,
                        set_transition_duration: 150,

                        add_named[Some("button")] = &gtk::Box {
                            set_halign: gtk::Align::Center,
                            set_valign: gtk::Align::Center,

                            set_margin_top: 8,
                            set_margin_bottom: 8,

                            gtk::Button {
                                set_halign: gtk::Align::Center,
                                add_css_class: "suggested-action",
                                add_css_class: "pill",
                                connect_clicked => HomeInput::LaunchClicked,

                                gtk::Box {
                                    set_spacing: 8,
                                    set_halign: gtk::Align::Center,

                                    gtk::Image {
                                        set_icon_name: Some("media-playback-start-symbolic"),
                                    },
                                    gtk::Label {
                                        #[watch]
                                        set_label: &t!("home-page-button-start-game", "Start Game"),
                                    },
                                },
                            },
                        },

                        add_named[Some("stop")] = &gtk::Box {
                            set_halign: gtk::Align::Center,
                            set_valign: gtk::Align::Center,
                            set_margin_top: 8,
                            set_margin_bottom: 8,

                            gtk::Button {
                                set_halign: gtk::Align::Center,
                                add_css_class: "destructive-action",
                                add_css_class: "pill",
                                connect_clicked => HomeInput::KillGame,

                                gtk::Box {
                                    set_spacing: 8,
                                    set_halign: gtk::Align::Center,

                                    gtk::Image {
                                        #[watch]
                                        set_icon_name: Some(model.stop_button_icon()),
                                    },
                                    gtk::Label {
                                        #[watch]
                                        set_label: &model.stop_button_label(),
                                    },
                                },
                            },
                        },

                        add_named[Some("progress")] =& gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 8,
                            add_css_class: "card",
                            gtk::Box {
                                set_orientation: gtk::Orientation::Vertical,
                                set_spacing: 8,
                                set_margin_top: 14,
                                set_margin_bottom: 14,
                                set_margin_start: 16,
                                set_margin_end: 16,

                                gtk::Box {
                                    set_orientation: gtk::Orientation::Horizontal,
                                    set_spacing: 8,

                                    gtk::Label {
                                        set_halign: gtk::Align::Start,
                                        set_hexpand: true,
                                        #[watch]
                                        set_label: model.stage.status_text().as_deref().unwrap_or_default(),
                                    },

                                    gtk::Label {
                                        set_halign: gtk::Align::End,
                                        add_css_class: "dim-label",
                                        add_css_class: "numeric",
                                        #[watch]
                                        set_label: &format!("{:.0}%", model.stage.fraction() * 100.0),
                                    },

                                },

                                gtk::ProgressBar {
                                    set_hexpand: true,
                                    #[watch]
                                    set_fraction: model.stage.fraction(),
                                },
                            }
                        },

                        #[watch]
                        set_visible_child_name: if model.game_pid.is_some() {
                            "stop"
                        } else if model.stage.is_launching() {
                            "progress"
                        } else {
                            "button"
                        },


                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        // Subscribe to update events.
        init.mgr
            .subscribe(sender.input_sender(), |_| HomeInput::Refresh);
        init.accounts
            .subscribe(sender.input_sender(), |_| HomeInput::Refresh);
        init.config
            .subscribe(sender.input_sender(), |_| HomeInput::Refresh);

        let instance_model = gtk::StringList::new(&[]);
        let account_model = gtk::StringList::new(&[]);

        let syncing = Rc::new(Cell::new(false));

        let mut model = HomePage {
            mgr: init.mgr,
            accounts: init.accounts,
            config: init.config,
            client: init.client,
            bulk_client: init.bulk_client,
            dirs: init.dirs,
            stage: LaunchStage::Idle,
            game_pid: None,
            stopping: false,
            instance_model: instance_model.clone(),
            account_model: account_model.clone(),
            syncing: Rc::clone(&syncing),
        };

        model.refresh_models();

        let widgets = view_output!();

        // Libadwaita < 1.10 does not support `.flat` directly on `GtkDropDown`;
        // apply `.flat` to its internal toggle button for compatibility.
        for dropdown in [&widgets.instance_dropdown, &widgets.account_dropdown] {
            if let Some(button) = dropdown.first_child() {
                button.add_css_class("flat");
            }
        }

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match msg {
            HomeInput::KillGame => {
                if let Some(pid) = self.game_pid {
                    if self.stopping {
                        let _ = sender.output(HomeOutput::ShowToast(t!(
                            "home-page-force-stopping-game",
                            "Force stopping the game..."
                        )));
                        let _ = std::process::Command::new("kill")
                            .arg("-KILL")
                            .arg(pid.to_string())
                            .status();
                    } else {
                        self.stopping = true;
                        let _ = sender.output(HomeOutput::ShowToast(t!(
                            "home-page-stopping-game",
                            "Stopping the game..."
                        )));
                        let _ = std::process::Command::new("kill")
                            .arg("-TERM")
                            .arg(pid.to_string())
                            .status();
                    }
                }
            }
            HomeInput::LaunchClicked => {
                self.launch(sender, LaunchOptions::default());
            }
            HomeInput::LaunchBypass(id) => {
                if self
                    .mgr
                    .read()
                    .active_instance()
                    .is_some_and(|i| i.id() == id.as_str())
                {
                    self.launch(
                        sender,
                        LaunchOptions {
                            bypass_manual: true,
                            allow_java_fallback: false,
                        },
                    );
                } else {
                    self.launch(sender, LaunchOptions::default());
                }
            }
            HomeInput::Refresh => {
                self.refresh_models();
            }
            HomeInput::OpenInstanceSettings => {
                if let Some(ins) = self.mgr.read().active_instance() {
                    let _ = sender.output(HomeOutput::OpenInstanceDetail(ins.id().to_string()));
                } else {
                    let _ = sender.output(HomeOutput::ShowToast(t!(
                        "home-page-error-empty-instance",
                        "Please select an instance"
                    )));
                }
            }
            HomeInput::SelectInstance(idx) => {
                // Determine whether the id has really changed before writing
                // Avoid redundant Refresh
                // Otherwise, it will form an infinite loop with refresh model
                let target_id = {
                    let mgr = self.mgr.read();
                    let Some(id) = mgr.instances.get(idx).map(|i| i.id()) else {
                        return;
                    };
                    if mgr.config.active_id.as_deref() == Some(id) {
                        return;
                    }
                    id.to_owned()
                };

                let mut mgr = self.mgr.write();

                if let Err(err) = mgr.set_active_instance(&target_id) {
                    error!("Failed to set active instance: {err}");
                    return;
                }
                if let Err(err) = mgr.save() {
                    error!("Failed to save instances config: {err}");
                }
            }
            HomeInput::SelectAccount(idx) => {
                // Determine whether the uuid has really changed before writing
                // Avoid redundant Refresh
                // Otherwise, it will form an infinite loop with refresh model
                let target_uuid = {
                    let accounts = self.accounts.read();
                    let Some(uuid) = accounts.accounts().get(idx).map(|a| a.uuid) else {
                        return;
                    };
                    if accounts.active_uuid() == Some(uuid) {
                        return;
                    }
                    uuid
                };

                let mut accounts = self.accounts.write();
                let _ = accounts.set_active_account(target_uuid);
                if let Err(err) = accounts.save(&self.dirs.accounts_file()) {
                    error!("Failed to save accounts: {err}");
                }
            }
            HomeInput::LaunchAllowJavaFallback => {
                self.launch(
                    sender,
                    LaunchOptions {
                        bypass_manual: true,
                        allow_java_fallback: true,
                    },
                );
            }
        }
    }

    fn update_cmd(
        &mut self,
        msg: Self::CommandOutput,
        sender: ComponentSender<Self>,
        root: &Self::Root,
    ) {
        match msg {
            HomeCmdOutput::StageChanged(stage) => self.stage = stage,
            HomeCmdOutput::GameStarted { pid, instance_id } => {
                self.game_pid = pid;
                self.stopping = false;
                let _ = sender.output(HomeOutput::GameRunningChanged(pid.is_some()));
                let _ = sender.output(HomeOutput::GameStarted(instance_id));
            }
            HomeCmdOutput::GameExited => {
                self.game_pid = None;
                let _ = sender.output(HomeOutput::GameRunningChanged(false));
                if self.stopping {
                    let _ = sender.output(HomeOutput::ShowToast(t!(
                        "home-page-game-stopped",
                        "Game stopped"
                    )));
                }
            }
            HomeCmdOutput::LaunchFinished(result) => {
                self.stage = LaunchStage::Idle;
                match result {
                    Err(err) => match err {
                        LaunchError::RefreshTokenExpired { username } => {
                            let _ = sender.output(HomeOutput::PromptReauth(username));
                        }
                        LaunchError::JavaFallback {
                            required_major,
                            found_major,
                        } => {
                            let heading =
                                t!("launch-java-mismatch-heading", "Java Version Mismatch");
                            let body = t!(
                                "launch-java-fallback-body",
                                "This version requires Java {required}, but only Java {found} was found. Launching with an unmatched version may crash. Go to Download Center?",
                                required = required_major,
                                found = found_major
                            );
                            Self::present_java_dialog(root, &sender, &heading, &body, true);
                        }
                        LaunchError::JavaMissing {
                            required_major,
                            found_major,
                        } => {
                            let heading =
                                t!("launch-java-missing-heading", "Compatible Java Not Found");
                            let body = match found_major {
                                Some(found) => t!(
                                    "launch-java-missing-found-body",
                                    "This version requires Java {required}, but the highest installed version is Java {found}. Go to Download Center?",
                                    required = required_major,
                                    found = found
                                ),
                                None => t!(
                                    "launch-java-missing-none-body",
                                    "This version requires Java {required}, but no Java runtime was found. Go to Download Center?",
                                    required = required_major
                                ),
                            };
                            Self::present_java_dialog(root, &sender, &heading, &body, false);
                        }
                        LaunchError::Other(msg) => {
                            error!("Failed to launch game: {msg}");
                            let _ = sender.output(HomeOutput::ShowToast(msg));
                        }
                    },
                    Ok(id) => {
                        if let Some(ins) = self
                            .mgr
                            .write()
                            .instances
                            .iter_mut()
                            .find(|ins| ins.id() == id.as_str())
                            && let Err(err) = ins.update_last_play()
                        {
                            warn!("Failed to update instance last play time: {err}");
                        }

                        // Enable offline account creation after launching with an official Microsoft account.
                        if let Some(account) = self.accounts.read().active_account()
                            && matches!(account.account_type, AccountType::Microsoft)
                        {
                            let enable = self.config.read().enable_offline;

                            if !enable {
                                self.config.write().enable_offline = true;
                                if let Err(err) = self.config.read().save(&self.dirs.config_file())
                                {
                                    error!("Failed to save configuration: {err}");
                                    let msg = t!(
                                        "launch-error-save-configuration",
                                        "Failed to save configuration: {err}",
                                        err = err
                                    );

                                    let _ = sender.output(HomeOutput::ShowToast(msg));
                                }
                            }
                        }

                        // Only exit the launcher when the game starts successfully.
                        if self.config.read().close_launcher_on_launch {
                            let _ = sender.output(HomeOutput::RequestClose);
                        }
                    }
                }
            }
            HomeCmdOutput::GameWaitFailed { id, name, error } => {
                if let Some(ins) = self
                    .mgr
                    .write()
                    .instances
                    .iter_mut()
                    .find(|ins| ins.id() == id.as_str())
                {
                    ins.mark_game_abnormal();
                }

                error!("Error waiting for instance \"{name}\": {error}");
                let msg = t!(
                    "launch-error-wait-instance",
                    "Error waiting for instance \"{name}\": {err}",
                    name = name,
                    err = error
                );
                let _ = sender.output(HomeOutput::ShowToast(msg));
            }
            HomeCmdOutput::UpdateProfile {
                uuid,
                username,
                skin_url,
            } => {
                let mut accounts = self.accounts.write();

                if let Some(account) = accounts.account_mut(uuid) {
                    let mut changed = false;

                    if account.username != username {
                        info!("Update username {} to {}", account.username, username);
                        account.username = username;
                        changed = true;
                    }

                    if account.skin_url != skin_url {
                        info!("Update {} skin", account.username);
                        account.skin_url = skin_url;
                        changed = true;
                    }

                    if changed && let Err(err) = accounts.save(&self.dirs.accounts_file()) {
                        error!("Failed to save accounts: {err}");
                        let msg = t!(
                            "home-page-error-save-accounts",
                            "Failed to save accounts: {err}",
                            err = err
                        );

                        let _ = sender.output(HomeOutput::ShowToast(msg));
                    }
                }
            }
            HomeCmdOutput::ManualCheckPassed => {
                self.stage = LaunchStage::Idle;
                self.launch(
                    sender,
                    LaunchOptions {
                        bypass_manual: true,
                        allow_java_fallback: false,
                    },
                );
            }
            HomeCmdOutput::ManualDownloadsRequired(id) => {
                self.stage = LaunchStage::Idle;
                let _ = sender.output(HomeOutput::OpenManualDownloads {
                    instance_id: id,
                    launch_after: true,
                });
            }
            HomeCmdOutput::ShowToast(m) => {
                let _ = sender.output(HomeOutput::ShowToast(m));
            }
            HomeCmdOutput::GameCrashed(ctx) => {
                if self.stopping {
                    self.stopping = false;
                    self.stage = LaunchStage::Idle;
                    return;
                }
                if let Some(ins) = self.mgr.write().instance_mut(&ctx.instance_id) {
                    ins.mark_game_abnormal();
                }
                error!(
                    "Instance \"{}\" exited abnormally: {}",
                    ctx.instance_name, ctx.exit_reason
                );

                let _ = sender.output(HomeOutput::GameCrashed(ctx));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_launch_stage_default_and_is_launching() {
        assert_eq!(LaunchStage::default(), LaunchStage::Idle);
        assert!(!LaunchStage::Idle.is_launching());

        let active_stages = [
            LaunchStage::Authenticating,
            LaunchStage::LoadingMetadata,
            LaunchStage::CheckingJava,
            LaunchStage::CheckingIntegrity,
            LaunchStage::PreparingRuntime,
            LaunchStage::Launching,
            LaunchStage::WaitingWindow,
        ];

        for stage in active_stages {
            assert!(stage.is_launching(), "{stage:?} should be launching");
        }
    }

    #[test]
    fn test_launch_stage_fraction() {
        assert_eq!(LaunchStage::Idle.fraction(), 0.0);
        assert!((LaunchStage::Authenticating.fraction() - 0.1).abs() < f64::EPSILON);
        assert!((LaunchStage::LoadingMetadata.fraction() - 0.2).abs() < f64::EPSILON);
        assert!((LaunchStage::CheckingJava.fraction() - 0.3).abs() < f64::EPSILON);
        assert!((LaunchStage::CheckingIntegrity.fraction() - 0.6).abs() < f64::EPSILON);
        assert!((LaunchStage::PreparingRuntime.fraction() - 0.8).abs() < f64::EPSILON);
        assert!((LaunchStage::Launching.fraction() - 0.9).abs() < f64::EPSILON);
        assert!((LaunchStage::WaitingWindow.fraction() - 0.99).abs() < f64::EPSILON);
    }

    #[test]
    fn test_launch_stage_status_text() {
        assert_eq!(LaunchStage::Idle.status_text(), None);
        assert_eq!(
            LaunchStage::Authenticating.status_text(),
            Some("Authenticating account...".to_string())
        );
        assert_eq!(
            LaunchStage::LoadingMetadata.status_text(),
            Some("Loading version metadata...".to_string())
        );
        assert_eq!(
            LaunchStage::CheckingJava.status_text(),
            Some("Checking Java runtime...".to_string())
        );
        assert_eq!(
            LaunchStage::CheckingIntegrity.status_text(),
            Some("Verifying game files...".to_string())
        );
        assert_eq!(
            LaunchStage::PreparingRuntime.status_text(),
            Some("Preparing runtime...".to_string())
        );
        assert_eq!(
            LaunchStage::Launching.status_text(),
            Some("Launching Minecraft...".to_string())
        );
        assert_eq!(
            LaunchStage::WaitingWindow.status_text(),
            Some("Waiting for game window...".to_string())
        );
    }

    #[test]
    fn test_launch_error_display() {
        let expired = LaunchError::RefreshTokenExpired {
            username: "Steve".to_string(),
        };
        assert_eq!(
            expired.to_string(),
            "Microsoft session for \"Steve\" has expired"
        );

        let fallback = LaunchError::JavaFallback {
            required_major: 17,
            found_major: 21,
        };
        assert_eq!(
            fallback.to_string(),
            "Java version mismatch: required 17, found 21"
        );

        let missing = LaunchError::JavaMissing {
            required_major: 21,
            found_major: Some(17),
        };
        assert_eq!(missing.to_string(), "No compatible Java 21 runtime found");

        let other = LaunchError::Other("Network failure".to_string());
        assert_eq!(other.to_string(), "Network failure");
    }

    #[test]
    fn test_launch_error_from_string() {
        let err: LaunchError = "Custom error message".to_string().into();
        assert_eq!(err, LaunchError::Other("Custom error message".to_string()));
    }

    #[test]
    fn test_launch_error_traits() {
        let err1 = LaunchError::RefreshTokenExpired {
            username: "Alex".to_string(),
        };
        let err2 = err1.clone();
        assert_eq!(err1, err2);
        assert_ne!(
            err1,
            LaunchError::RefreshTokenExpired {
                username: "Steve".to_string(),
            }
        );
        assert!(format!("{err1:?}").contains("RefreshTokenExpired"));
    }

    #[test]
    fn test_home_input_variants_and_debug() {
        let input_instance = HomeInput::SelectInstance(42);
        assert_eq!(format!("{input_instance:?}"), "SelectInstance(42)");
        match input_instance {
            HomeInput::SelectInstance(idx) => assert_eq!(idx, 42),
            _ => panic!("Expected SelectInstance"),
        }

        let input_account = HomeInput::SelectAccount(7);
        assert_eq!(format!("{input_account:?}"), "SelectAccount(7)");
        match input_account {
            HomeInput::SelectAccount(idx) => assert_eq!(idx, 7),
            _ => panic!("Expected SelectAccount"),
        }

        assert_eq!(format!("{:?}", HomeInput::LaunchClicked), "LaunchClicked");
        assert_eq!(format!("{:?}", HomeInput::Refresh), "Refresh");
        assert_eq!(
            format!("{:?}", HomeInput::OpenInstanceSettings),
            "OpenInstanceSettings"
        );

        let input_bypass = HomeInput::LaunchBypass("inst_1".to_string());
        assert_eq!(format!("{input_bypass:?}"), "LaunchBypass(\"inst_1\")");
    }

    #[test]
    fn test_home_output_debug() {
        let toast = HomeOutput::ShowToast("hello".to_string());
        assert_eq!(format!("{toast:?}"), "ShowToast(\"hello\")");

        let detail = HomeOutput::OpenInstanceDetail("inst_1".to_string());
        assert_eq!(format!("{detail:?}"), "OpenInstanceDetail(\"inst_1\")");

        let reauth = HomeOutput::PromptReauth("Steve".to_string());
        assert_eq!(format!("{reauth:?}"), "PromptReauth(\"Steve\")");

        let close = HomeOutput::RequestClose;
        assert_eq!(format!("{close:?}"), "RequestClose");

        let manual = HomeOutput::OpenManualDownloads {
            instance_id: "inst_1".to_string(),
            launch_after: true,
        };
        assert_eq!(
            format!("{manual:?}"),
            "OpenManualDownloads { instance_id: \"inst_1\", launch_after: true }"
        );

        let crash_ctx = CrashContext {
            instance_id: "inst_1".to_string(),
            instance_name: "Test Instance".to_string(),
            game_version: "1.21.1".to_string(),
            mod_loader: craftport_core::ModLoader::Vanilla,
            mod_loader_version: None,
            game_dir: std::path::PathBuf::from("/mock/game"),
            launcher_logs_dir: std::path::PathBuf::from("/mock/logs"),
            spawn_time: std::time::UNIX_EPOCH,
            pid: Some(42),
            java_version: "21.0.1".to_string(),
            max_memory_mb: 4096,
            exit_reason: ExitReason::Code(1),
        };
        let crashed = HomeOutput::GameCrashed(Box::new(crash_ctx.clone()));
        let crashed_dbg = format!("{crashed:?}");
        assert!(crashed_dbg.starts_with("GameCrashed("));
        assert!(crashed_dbg.contains("inst_1"));

        let cmd_crashed = HomeCmdOutput::GameCrashed(Box::new(crash_ctx));
        assert!(format!("{cmd_crashed:?}").starts_with("GameCrashed("));

        let wait_failed = HomeCmdOutput::GameWaitFailed {
            id: "inst_1".to_string(),
            name: "Test Instance".to_string(),
            error: "waitpid failed".to_string(),
        };
        assert_eq!(
            format!("{wait_failed:?}"),
            "GameWaitFailed { id: \"inst_1\", name: \"Test Instance\", error: \"waitpid failed\" }"
        );
    }

    #[test]
    fn test_home_cmd_output_show_toast_and_freetype_warning_i18n() {
        let msg = t!(
            "launch-warning-vulnerable-freetype",
            "This version uses an unpatched FreeType library; avoid untrusted server resource packs"
        );
        assert_eq!(
            msg,
            "This version uses an unpatched FreeType library; avoid untrusted server resource packs"
        );

        let cmd = HomeCmdOutput::ShowToast(msg.clone());
        assert_eq!(format!("{cmd:?}"), format!("ShowToast({msg:?})"));
    }

    #[test]
    fn test_active_instance_index_calculation() {
        let compute =
            |instances: &[craftport_core::instance::Instance], active_id: Option<&str>| -> u32 {
                active_id
                    .and_then(|id| instances.iter().position(|i| i.id() == id))
                    .map(|pos| pos as u32)
                    .unwrap_or(gtk::INVALID_LIST_POSITION)
            };

        let inst1 = craftport_core::instance::Instance::new(
            "inst_1",
            "Instance One",
            "1.20.4",
            Path::new("/mock/instances"),
        )
        .unwrap();

        let inst2 = craftport_core::instance::Instance::new(
            "inst_2",
            "Instance Two",
            "1.21.1",
            Path::new("/mock/instances"),
        )
        .unwrap();

        let instances = vec![inst1, inst2];

        // When active_id is None
        assert_eq!(compute(&instances, None), gtk::INVALID_LIST_POSITION);

        // When active_id matches first instance
        assert_eq!(compute(&instances, Some("inst_1")), 0);

        // When active_id matches second instance
        assert_eq!(compute(&instances, Some("inst_2")), 1);

        // When active_id does not match any instance
        assert_eq!(
            compute(&instances, Some("inst_3")),
            gtk::INVALID_LIST_POSITION
        );
    }

    #[test]
    fn test_active_account_index_calculation() {
        let acc1 = Account::new_offline("Steve").unwrap();
        let acc2 = Account::new_offline("Alex").unwrap();
        let accounts = vec![acc1.clone(), acc2.clone()];

        let compute = |list: &[Account], active: Option<Uuid>| -> u32 {
            active
                .and_then(|uuid| list.iter().position(|a| a.uuid == uuid))
                .map(|pos| pos as u32)
                .unwrap_or(gtk::INVALID_LIST_POSITION)
        };

        // When active UUID is None
        assert_eq!(compute(&accounts, None), gtk::INVALID_LIST_POSITION);

        // When active UUID matches first account
        assert_eq!(compute(&accounts, Some(acc1.uuid)), 0);

        // When active UUID matches second account
        assert_eq!(compute(&accounts, Some(acc2.uuid)), 1);

        // When active UUID is not in the list
        assert_eq!(
            compute(&accounts, Some(Uuid::new_v4())),
            gtk::INVALID_LIST_POSITION
        );
    }

    #[test]
    fn test_home_status_title_and_subtitle() {
        let dummy_dir = Path::new("/mock/instances");
        let inst = craftport_core::instance::Instance::new(
            "test_id",
            "My Test Instance",
            "1.21.1",
            dummy_dir,
        )
        .unwrap();

        // When no active instance
        let no_inst: Option<&craftport_core::instance::Instance> = None;
        let title_none = match no_inst {
            Some(i) => i.config.name.clone(),
            None => t!("home-page-no-instance", "No instance selected"),
        };
        assert_eq!(title_none, "No instance selected");

        let subtitle_none = no_inst.map(|i| {
            format!(
                "Minecraft {} · {}",
                i.config.game_version,
                i.config.mod_loader.label()
            )
        });
        assert_eq!(subtitle_none, None);

        // When active instance is present
        let some_inst = Some(&inst);
        let title_some = match some_inst {
            Some(i) => i.config.name.clone(),
            None => t!("home-page-no-instance", "No instance selected"),
        };
        assert_eq!(title_some, "My Test Instance");

        let subtitle_some = some_inst.map(|i| {
            format!(
                "Minecraft {} · {}",
                i.config.game_version,
                i.config.mod_loader.label()
            )
        });
        assert_eq!(
            subtitle_some,
            Some("Minecraft 1.21.1 · Vanilla".to_string())
        );
    }

    #[test]
    fn test_home_page_model_methods_if_gtk_available() {
        use std::path::PathBuf;

        // Isolate GTK initialization in a single-test subprocess so it does not
        // collide with other tests calling `gtk::init()` on different libtest threads.
        if std::env::var_os("CRAFTPORT_HOME_GTK_TEST_CHILD").is_none() {
            let exe = std::env::current_exe().expect("failed to resolve current test executable");
            let output = std::process::Command::new(exe)
                .env("CRAFTPORT_HOME_GTK_TEST_CHILD", "1")
                .args([
                    "--exact",
                    "pages::home::tests::test_home_page_model_methods_if_gtk_available",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .output()
                .expect("failed to spawn isolated GTK test subprocess");

            assert!(
                output.status.success(),
                "isolated GTK test subprocess failed (status: {:?}):\nstdout:\n{}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            return;
        }

        if gtk::init().is_err() {
            return;
        }

        let dummy_dir = Path::new("/mock/instances");
        let inst = craftport_core::instance::Instance::new(
            "inst_1",
            "Fabric Instance",
            "1.20.1",
            dummy_dir,
        )
        .unwrap();

        let mut mgr = InstanceManager::default();
        mgr.instances.push(inst);
        mgr.config.active_id = Some("inst_1".to_string());

        let mut store = AccountStore::new();
        let acc = Account::new_offline("Steve").unwrap();
        store.add_account(acc);

        let mgr_state = Arc::new(SharedState::new());
        *mgr_state.write() = mgr;

        let accounts_state = Arc::new(SharedState::new());
        *accounts_state.write() = store;

        let dirs = LauncherDirs::with_paths(
            PathBuf::from("/mock/config"),
            PathBuf::from("/mock/data"),
            PathBuf::from("/mock/cache"),
        );

        let page = HomePage {
            mgr: mgr_state,
            accounts: accounts_state,
            config: Arc::new(SharedState::new()),
            client: reqwest::Client::new(),
            bulk_client: reqwest::Client::new(),
            dirs,
            stage: LaunchStage::Idle,
            game_pid: None,
            stopping: false,
            instance_model: gtk::StringList::new(&[]),
            account_model: gtk::StringList::new(&[]),
            syncing: Rc::new(Cell::new(false)),
        };

        assert_eq!(page.active_instance_index(), 0);
        assert_eq!(page.active_account_index(), 0);
        assert_eq!(page.status_title(), "Fabric Instance");
        assert_eq!(
            page.status_subtitle(),
            Some("Minecraft 1.20.1 · Vanilla".to_string())
        );
    }
}

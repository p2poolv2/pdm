// SPDX-FileCopyrightText: 2024 PDM Authors
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::components::bitcoin_client::{BitcoinChainInfo, BitcoinClient};
use crate::components::file_explorer::FileExplorer;
use crate::components::p2pool_client::{ChainInfo, P2PoolClient, PeerInfo, SharesResponse};
use crate::components::p2pool_config_view::P2PoolConfigView;
use crate::components::p2pool_websocket::{
    LiveP2PoolEvent, LivePeerEvent, LiveShare, P2PoolWebSocketClient,
};
use crate::components::settings_view::SettingsView;
use crate::settings::{self, Settings};
use crate::systemd::{
    MonitoringService, MonitoringServices, P2PoolV2Service, ServiceAction,
    instance_from_config_path,
};
use p2poolv2_config::Config as P2PoolConfig;
use std::path::PathBuf;
use tokio::sync::mpsc;

/// Sidebar items labels
pub const SIDEBAR_ITEMS: &[(&str, CurrentScreen)] = &[
    ("Home", CurrentScreen::Home),
    ("Bitcoin Status", CurrentScreen::BitcoinStatus),
    ("P2Pool Config", CurrentScreen::P2PoolConfig),
    ("P2Pool Status", CurrentScreen::P2PoolStatus),
    ("Monitoring", CurrentScreen::Monitoring),
    ("Settings", CurrentScreen::Settings),
];

pub const MAX_SIDEBAR_INDEX: usize = SIDEBAR_ITEMS.len() - 1;

/// Tab labels for the Bitcoin Status view
pub const BITCOIN_STATUS_TABS: &[&str] = &["Chain Info", "Peers"];

pub const MAX_BITCOIN_STATUS_TAB: usize = BITCOIN_STATUS_TABS.len() - 1;

/// Tab labels for the P2Pool Status view
pub const P2POOL_STATUS_TABS: &[&str] = &["Chain Info", "Shares", "Peers Info", "System"];

pub const MAX_P2POOL_STATUS_TAB: usize = P2POOL_STATUS_TABS.len() - 1;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum CurrentScreen {
    Home,
    BitcoinStatus,
    P2PoolConfig,
    P2PoolStatus,
    Monitoring,
    FileExplorer,
    Settings,
}

/// Identifies which screen (and optionally which field) triggered the file explorer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExplorerTrigger {
    P2PoolConfig,
    /// The `usize` is the settings field index (0–`FIELD_COUNT - 1`).
    Settings(usize),
}

/// Actions that components (Explorer, Editors) can trigger.
/// This decouples input handling from business logic.
#[derive(Debug, Clone)]
pub enum AppAction {
    None,
    Quit,
    ToggleMenu,
    Navigate(CurrentScreen),
    // Triggers the file explorer; the trigger identifies the caller
    OpenExplorer(ExplorerTrigger),
    // Returned by the Explorer when user picks a file
    FileSelected(PathBuf),
    // Closes the explorer without selection
    CloseModal,
    /// Commits an edited p2pool config value: (entry index, new value)
    CommitP2PoolEdit(usize, String),
    /// Saves p2pool config to disk
    SaveP2PoolConfig,
    /// Applies a systemd action to the P2Poolv2 service instance
    P2PoolService(ServiceAction),
    /// Applies a systemd action to a Prometheus or Grafana service.
    MonitoringService(MonitoringService, ServiceAction),
    // Open the file explorer to pick a path for a settings field (field index)
    OpenExplorerForSettings(usize),
    // Clear a settings field by index, setting it back to None
    ClearSettingsField(usize),
}

pub(crate) enum MonitoringServiceUpdate {
    Statuses {
        prometheus: Result<String, String>,
        grafana: Result<String, String>,
    },
    Action {
        service: MonitoringService,
        action: ServiceAction,
        result: Result<(), String>,
        status: Result<String, String>,
    },
}

pub struct App {
    pub current_screen: CurrentScreen,
    pub sidebar_index: usize,
    pub explorer_trigger: Option<ExplorerTrigger>,
    pub p2pool_conf_path: Option<PathBuf>,
    pub explorer: FileExplorer,
    pub p2pool_config_view: P2PoolConfigView,
    pub settings_view: SettingsView,
    pub p2pool_config: Option<P2PoolConfig>,
    pub bitcoin_status_tab: usize,
    pub bitcoin_chain_info: Option<BitcoinChainInfo>,
    pub bitcoin_chain_info_error: Option<String>,
    pub settings: Settings,
    pub p2pool_client: P2PoolClient,
    pub p2pool_websocket_client: P2PoolWebSocketClient,
    /// Cached value of the `HOME` environment variable, used for path display.
    /// Populated once at startup to avoid repeated syscalls during rendering.
    pub home_dir: String,
    /// Cached result of `settings::config_dir()`, used to display the default
    /// settings storage path without repeated env-var lookups during rendering.
    pub config_dir: PathBuf,
    pub p2pool_status_tab: usize,
    pub chain_info: Option<ChainInfo>,
    pub p2pool_chain_info_error: Option<String>,
    pub p2pool_service_error: Option<String>,
    pub share_info: Option<SharesResponse>,
    pub p2pool_share_info_error: Option<String>,
    pub peer_info: Option<Vec<PeerInfo>>,
    pub p2pool_peer_info_error: Option<String>,
    pub live_shares: Vec<LiveShare>,
    pub live_peer_events: Vec<LivePeerEvent>,
    pub p2pool_live_error: Option<String>,
    pub p2pool_live_stream_started: bool,
    pub live_stream_task: Option<tokio::task::JoinHandle<()>>,
    /// Cached result of the last `P2PoolV2Service::is_running` query, refreshed
    /// asynchronously each time the P2Pool Status screen is opened. `None` means
    /// no query has completed yet (or the config was cleared).
    pub p2pool_running_status: Option<Result<bool, String>>,
    pub p2pool_running_status_tx: mpsc::UnboundedSender<(String, anyhow::Result<bool>)>,
    pub p2pool_running_status_rx: mpsc::UnboundedReceiver<(String, anyhow::Result<bool>)>,
    pub prometheus_service_status: Option<Result<String, String>>,
    pub grafana_service_status: Option<Result<String, String>>,
    pub monitoring_service_message: Option<String>,
    pub(crate) monitoring_section_visible: bool,
    pub(crate) monitoring_status_refresh_pending: bool,
    pub(crate) monitoring_update_tx: mpsc::UnboundedSender<MonitoringServiceUpdate>,
    pub(crate) monitoring_update_rx: mpsc::UnboundedReceiver<MonitoringServiceUpdate>,
    pub bitcoin_chain_info_tx: mpsc::UnboundedSender<anyhow::Result<BitcoinChainInfo>>,
    pub bitcoin_chain_info_rx: mpsc::UnboundedReceiver<anyhow::Result<BitcoinChainInfo>>,
    pub p2pool_live_tx: mpsc::UnboundedSender<anyhow::Result<LiveP2PoolEvent>>,
    pub p2pool_live_rx: mpsc::UnboundedReceiver<anyhow::Result<LiveP2PoolEvent>>,
    // async channel to receive chain info updates from the background task that
    // fetches it when the P2Pool Status screen is opened.
    pub chain_info_tx: mpsc::UnboundedSender<anyhow::Result<ChainInfo>>,
    pub chain_info_rx: mpsc::UnboundedReceiver<anyhow::Result<ChainInfo>>,
    pub share_info_tx: mpsc::UnboundedSender<anyhow::Result<SharesResponse>>,
    pub share_info_rx: mpsc::UnboundedReceiver<anyhow::Result<SharesResponse>>,
    pub peer_info_tx: mpsc::UnboundedSender<anyhow::Result<Vec<PeerInfo>>>,
    pub peer_info_rx: mpsc::UnboundedReceiver<anyhow::Result<Vec<PeerInfo>>>,
}

impl App {
    #[must_use]
    pub fn new() -> App {
        let (chain_info_tx, chain_info_rx) = mpsc::unbounded_channel();
        let (bitcoin_chain_info_tx, bitcoin_chain_info_rx) = mpsc::unbounded_channel();
        let (peer_info_tx, peer_info_rx) = mpsc::unbounded_channel();
        let (share_info_tx, share_info_rx) = mpsc::unbounded_channel();
        let (p2pool_live_tx, p2pool_live_rx) = mpsc::unbounded_channel();
        let (p2pool_running_status_tx, p2pool_running_status_rx) = mpsc::unbounded_channel();
        let (monitoring_update_tx, monitoring_update_rx) = mpsc::unbounded_channel();
        let p2pool_client = P2PoolClient::new();
        let p2pool_websocket_client = p2pool_client.websocket_client();

        App {
            current_screen: CurrentScreen::Home,
            sidebar_index: 0,
            explorer_trigger: None,
            p2pool_conf_path: None,
            explorer: FileExplorer::new(),
            p2pool_config_view: P2PoolConfigView::new(),
            settings_view: SettingsView::new(),
            p2pool_config: None,
            bitcoin_status_tab: 0,
            bitcoin_chain_info: None,
            bitcoin_chain_info_error: None,
            settings: Settings::default(),
            p2pool_client,
            p2pool_websocket_client,
            home_dir: std::env::var("HOME").unwrap_or_default(),
            config_dir: settings::config_dir().unwrap_or_default(),
            p2pool_status_tab: 0,
            chain_info: None,
            p2pool_chain_info_error: None,
            p2pool_service_error: None,
            share_info: None,
            p2pool_share_info_error: None,
            peer_info: None,
            p2pool_peer_info_error: None,
            live_shares: Vec::new(),
            live_peer_events: Vec::new(),
            p2pool_live_error: None,
            p2pool_live_stream_started: false,
            live_stream_task: None,
            p2pool_running_status: None,
            p2pool_running_status_tx,
            p2pool_running_status_rx,
            prometheus_service_status: None,
            grafana_service_status: None,
            monitoring_service_message: None,
            monitoring_section_visible: false,
            monitoring_status_refresh_pending: false,
            monitoring_update_tx,
            monitoring_update_rx,
            bitcoin_chain_info_tx,
            bitcoin_chain_info_rx,
            p2pool_live_tx,
            p2pool_live_rx,
            chain_info_tx,
            chain_info_rx,
            share_info_tx,
            share_info_rx,
            peer_info_tx,
            peer_info_rx,
        }
    }

    #[must_use]
    pub fn new_with_client(client: P2PoolClient) -> App {
        let mut app = App::new();
        app.p2pool_websocket_client = client.websocket_client();
        app.p2pool_client = client;
        app
    }

    pub fn set_p2pool_config(&mut self, config: P2PoolConfig) {
        self.p2pool_config = Some(config);
        self.p2pool_service_error = None;
        self.refresh_p2pool_clients_from_config();
        self.clear_p2pool_status_data();
    }

    pub fn clear_p2pool_config(&mut self) {
        if let Some(task) = self.live_stream_task.take() {
            task.abort();
        }
        self.p2pool_config = None;
        self.p2pool_service_error = None;
        self.p2pool_client = P2PoolClient::new();
        self.p2pool_websocket_client = self.p2pool_client.websocket_client();
        self.clear_p2pool_status_data();
    }

    pub fn refresh_p2pool_clients_from_config(&mut self) {
        if let Some(config) = self.p2pool_config.as_ref() {
            if let Some(task) = self.live_stream_task.take() {
                task.abort();
            }
            self.p2pool_client = P2PoolClient::from_p2pool_config(config);
            self.p2pool_websocket_client = self.p2pool_client.websocket_client();
            self.p2pool_live_stream_started = false;
        }
    }

    fn clear_p2pool_status_data(&mut self) {
        self.chain_info = None;
        self.p2pool_chain_info_error = None;
        self.share_info = None;
        self.p2pool_share_info_error = None;
        self.peer_info = None;
        self.p2pool_peer_info_error = None;
        self.live_shares.clear();
        self.live_peer_events.clear();
        self.p2pool_live_error = None;
        self.p2pool_live_stream_started = false;
        self.p2pool_running_status = None;
    }

    /// Non-blocking result handler
    pub fn poll_chain_info(&mut self) {
        while let Ok(result) = self.chain_info_rx.try_recv() {
            match result {
                Ok(info) => {
                    self.chain_info = Some(info);
                    self.p2pool_chain_info_error = None;
                }
                Err(e) => {
                    self.chain_info = None;
                    self.p2pool_chain_info_error = Some(e.to_string());
                }
            }
        }
    }

    pub fn poll_bitcoin_chain_info(&mut self) {
        while let Ok(result) = self.bitcoin_chain_info_rx.try_recv() {
            match result {
                Ok(info) => {
                    self.bitcoin_chain_info = Some(info);
                    self.bitcoin_chain_info_error = None;
                }
                Err(e) => {
                    self.bitcoin_chain_info = None;
                    self.bitcoin_chain_info_error = Some(e.to_string());
                }
            }
        }
    }

    pub fn poll_peer_info(&mut self) {
        while let Ok(result) = self.peer_info_rx.try_recv() {
            match result {
                Ok(info) => {
                    self.peer_info = Some(info);
                    self.p2pool_peer_info_error = None;
                }
                Err(e) => {
                    self.peer_info = None;
                    self.p2pool_peer_info_error = Some(e.to_string());
                }
            }
        }
    }

    pub fn poll_share_info(&mut self) {
        while let Ok(result) = self.share_info_rx.try_recv() {
            match result {
                Ok(info) => {
                    self.share_info = Some(info);
                    self.p2pool_share_info_error = None;
                }
                Err(e) => {
                    self.share_info = None;
                    self.p2pool_share_info_error = Some(e.to_string());
                }
            }
        }
    }

    pub fn poll_live_p2pool_events(&mut self) {
        while let Ok(result) = self.p2pool_live_rx.try_recv() {
            match result {
                Ok(LiveP2PoolEvent::Share(share)) => {
                    Self::push_limited(&mut self.live_shares, share, 50);
                    self.p2pool_live_error = None;
                }
                Ok(LiveP2PoolEvent::Peer(peer_event)) => {
                    self.apply_live_peer_event(&peer_event);
                    Self::push_limited(&mut self.live_peer_events, peer_event, 50);
                    self.p2pool_live_error = None;
                }
                Err(e) => {
                    self.p2pool_live_error = Some(e.to_string());
                    self.p2pool_live_stream_started = false;
                }
            }
        }
    }

    pub fn poll_live_shares(&mut self) {
        self.poll_live_p2pool_events();
    }

    pub fn poll_p2pool_running_status(&mut self) {
        let current_instance = self
            .p2pool_conf_path
            .as_deref()
            .and_then(instance_from_config_path);

        while let Ok((instance, result)) = self.p2pool_running_status_rx.try_recv() {
            if current_instance.as_deref() == Some(&instance) {
                self.p2pool_running_status = Some(result.map_err(|e| e.to_string()));
            }
        }
    }

    pub fn refresh_p2pool_running_status(&mut self) {
        if let Some(instance) = self
            .p2pool_conf_path
            .as_deref()
            .and_then(instance_from_config_path)
        {
            let running_status_tx = self.p2pool_running_status_tx.clone();
            let instance_name = instance.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let instance_for_blocking = instance_name.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        P2PoolV2Service::is_running(&instance_for_blocking)
                    })
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|r| r);
                    let _ = running_status_tx.send((instance_name, result));
                });
            }
        }
    }

    /// Refresh monitoring service status when the Monitoring section becomes visible.
    pub fn refresh_monitoring_status_if_visible(&mut self) {
        let visible = self.current_screen == CurrentScreen::Monitoring;
        if visible && !self.monitoring_section_visible {
            self.refresh_monitoring_service_statuses();
        }
        self.monitoring_section_visible = visible;
    }

    /// Start an asynchronous status query for both monitoring services.
    pub fn refresh_monitoring_service_statuses(&mut self) {
        if self.monitoring_status_refresh_pending {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.prometheus_service_status = Some(Err("Async runtime is unavailable".to_string()));
            self.grafana_service_status = Some(Err("Async runtime is unavailable".to_string()));
            return;
        };
        self.monitoring_status_refresh_pending = true;
        let update_tx = self.monitoring_update_tx.clone();
        runtime.spawn_blocking(move || {
            let prometheus = MonitoringServices::status(MonitoringService::Prometheus)
                .map_err(|error| error.to_string());
            let grafana = MonitoringServices::status(MonitoringService::Grafana)
                .map_err(|error| error.to_string());
            let _ = update_tx.send(MonitoringServiceUpdate::Statuses {
                prometheus,
                grafana,
            });
        });
    }

    /// Apply a monitoring action and query its service status on a blocking worker.
    pub fn run_monitoring_service_action(
        &mut self,
        service: MonitoringService,
        action: ServiceAction,
    ) {
        self.monitoring_service_message = Some(format!(
            "{} {}...",
            monitoring_service_label(service),
            monitoring_action_progressive(action)
        ));
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.monitoring_service_message = Some(format!(
                "{} {} failed: async runtime is unavailable",
                monitoring_service_label(service),
                action.label().to_lowercase()
            ));
            return;
        };
        let update_tx = self.monitoring_update_tx.clone();
        runtime.spawn_blocking(move || {
            let result = match action {
                ServiceAction::Start => MonitoringServices::start(service),
                ServiceAction::Stop => MonitoringServices::stop(service),
                ServiceAction::Restart => MonitoringServices::restart(service),
            }
            .map_err(|error| error.to_string());
            let status = MonitoringServices::status(service).map_err(|error| error.to_string());
            let _ = update_tx.send(MonitoringServiceUpdate::Action {
                service,
                action,
                result,
                status,
            });
        });
    }

    /// Receive completed monitoring status and action queries without blocking the UI.
    pub fn poll_monitoring_services(&mut self) {
        while let Ok(update) = self.monitoring_update_rx.try_recv() {
            match update {
                MonitoringServiceUpdate::Statuses {
                    prometheus,
                    grafana,
                } => {
                    self.monitoring_status_refresh_pending = false;
                    self.prometheus_service_status = Some(prometheus);
                    self.grafana_service_status = Some(grafana);
                }
                MonitoringServiceUpdate::Action {
                    service,
                    action,
                    result,
                    status,
                } => {
                    self.set_monitoring_service_status(service, status);
                    self.monitoring_service_message = Some(match result {
                        Ok(()) => format!(
                            "{} {} successfully",
                            monitoring_service_label(service),
                            monitoring_action_past_tense(action)
                        ),
                        Err(error) => format!(
                            "{} {} failed: {error}",
                            monitoring_service_label(service),
                            action.label().to_lowercase()
                        ),
                    });
                }
            }
        }
    }

    fn set_monitoring_service_status(
        &mut self,
        service: MonitoringService,
        status: Result<String, String>,
    ) {
        match service {
            MonitoringService::Prometheus => self.prometheus_service_status = Some(status),
            MonitoringService::Grafana => self.grafana_service_status = Some(status),
        }
    }

    fn push_limited<T>(items: &mut Vec<T>, item: T, max_len: usize) {
        items.push(item);
        if items.len() > max_len {
            let extra = items.len() - max_len;
            items.drain(0..extra);
        }
    }

    fn apply_live_peer_event(&mut self, event: &LivePeerEvent) {
        if event.status.eq_ignore_ascii_case("disconnected") {
            if let Some(peers) = &mut self.peer_info {
                peers.retain(|peer| peer.peer_id != event.peer_id);
            }
            return;
        }

        let peers = self.peer_info.get_or_insert_with(Vec::new);
        if let Some(peer) = peers.iter_mut().find(|peer| peer.peer_id == event.peer_id) {
            peer.status = Some(event.status.clone());
        } else {
            peers.push(PeerInfo {
                peer_id: event.peer_id.clone(),
                status: Some(event.status.clone()),
            });
        }
    }

    // Logic to switch between sidebar items
    pub fn toggle_menu(&mut self) {
        if self.current_screen == CurrentScreen::P2PoolConfig {
            self.p2pool_config_view.warning_message = None;
            self.p2pool_config_view.save_message = None;
            self.p2pool_config_view.editing = false;
            self.p2pool_config_view.edit_input.clear();
        }
        if let Some(&(_, screen)) = SIDEBAR_ITEMS.get(self.sidebar_index) {
            self.current_screen = screen;
            if self.current_screen == CurrentScreen::BitcoinStatus {
                self.fetch_bitcoin_chain_info();
            }
            if self.current_screen == CurrentScreen::P2PoolStatus {
                if self.p2pool_config.is_none() {
                    self.clear_p2pool_status_data();
                    return;
                }

                let chain_client = self.p2pool_client.clone();
                let chain_tx = self.chain_info_tx.clone();
                let share_client = self.p2pool_client.clone();
                let share_tx = self.share_info_tx.clone();
                let peer_client = self.p2pool_client.clone();
                let peer_tx = self.peer_info_tx.clone();
                let websocket_client = self.p2pool_websocket_client.clone();
                let live_tx = self.p2pool_live_tx.clone();
                let start_live_stream = !self.p2pool_live_stream_started;

                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let res = chain_client.fetch_chain_info().await;
                        let _ = chain_tx.send(res.map_err(anyhow::Error::from));
                    });

                    handle.spawn(async move {
                        let res = share_client.fetch_recent_shares(10).await;
                        let _ = share_tx.send(res.map_err(anyhow::Error::from));
                    });

                    handle.spawn(async move {
                        let res = peer_client.fetch_peer_info().await;
                        let _ = peer_tx.send(res.map_err(anyhow::Error::from));
                    });

                    if start_live_stream {
                        self.p2pool_live_stream_started = true;
                        let task = handle.spawn(async move {
                            if let Err(error) = websocket_client
                                .subscribe_live_events(live_tx.clone())
                                .await
                            {
                                let _ = live_tx.send(Err(error));
                            }
                        });
                        self.live_stream_task = Some(task);
                    }

                    self.refresh_p2pool_running_status();
                }
            }
        }
    }

    fn fetch_bitcoin_chain_info(&mut self) {
        self.bitcoin_chain_info = None;
        self.bitcoin_chain_info_error = None;

        let Some(config) = self.p2pool_config.as_ref() else {
            return;
        };

        let client = BitcoinClient::from_p2pool_config(config);
        let tx = self.bitcoin_chain_info_tx.clone();

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let res = client.fetch_chain_info().await;
                let _ = tx.send(res);
            });
        }
    }
}
impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

fn monitoring_service_label(service: MonitoringService) -> &'static str {
    match service {
        MonitoringService::Prometheus => "Prometheus",
        MonitoringService::Grafana => "Grafana",
    }
}

fn monitoring_action_progressive(action: ServiceAction) -> &'static str {
    match action {
        ServiceAction::Start => "starting",
        ServiceAction::Stop => "stopping",
        ServiceAction::Restart => "restarting",
    }
}

fn monitoring_action_past_tense(action: ServiceAction) -> &'static str {
    match action {
        ServiceAction::Start => "started",
        ServiceAction::Stop => "stopped",
        ServiceAction::Restart => "restarted",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::systemd::user_p2pool_config_dir;
    use futures_util::StreamExt;
    #[cfg(unix)]
    use serial_test::serial;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[cfg(unix)]
    #[tokio::test]
    #[serial]
    async fn monitoring_status_refresh_runs_when_section_becomes_visible() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let systemctl = directory.path().join("systemctl");
        std::fs::write(
            &systemctl,
            "#!/bin/sh\nif [ \"$2\" = \"show\" ]; then echo active; exit 0; fi\nexit 0\n",
        )?;
        std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755))?;

        let old_path = std::env::var_os("PATH");
        let old_xdg_config = std::env::var_os("XDG_CONFIG_HOME");
        let old_pdm_config = std::env::var_os("PDM_CONFIG_DIR");
        let path = match old_path.as_ref() {
            Some(path) => format!("{}:{}", directory.path().display(), path.to_string_lossy()),
            None => directory.path().display().to_string(),
        };
        unsafe {
            std::env::set_var("PATH", path);
            std::env::set_var("XDG_CONFIG_HOME", directory.path().join("xdg"));
            std::env::set_var("PDM_CONFIG_DIR", directory.path().join("pdm-config"));
        }

        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolStatus;
        app.p2pool_status_tab = MAX_P2POOL_STATUS_TAB;
        app.refresh_monitoring_status_if_visible();
        assert!(app.prometheus_service_status.is_none());

        app.current_screen = CurrentScreen::Monitoring;
        app.refresh_monitoring_status_if_visible();
        let refresh_result = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while app.monitoring_status_refresh_pending {
                app.poll_monitoring_services();
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            app.poll_monitoring_services();
        })
        .await;

        unsafe {
            match old_path {
                Some(path) => std::env::set_var("PATH", path),
                None => std::env::remove_var("PATH"),
            }
            match old_xdg_config {
                Some(path) => std::env::set_var("XDG_CONFIG_HOME", path),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
            match old_pdm_config {
                Some(path) => std::env::set_var("PDM_CONFIG_DIR", path),
                None => std::env::remove_var("PDM_CONFIG_DIR"),
            }
        }
        refresh_result.expect("monitoring status refresh should complete");
        assert_eq!(
            app.prometheus_service_status,
            Some(Ok("active".to_string()))
        );
        assert_eq!(app.grafana_service_status, Some(Ok("active".to_string())));
        Ok(())
    }

    #[test]
    fn poll_monitoring_services_applies_successful_action_feedback_and_status() {
        let mut app = App::new();
        app.monitoring_update_tx
            .send(MonitoringServiceUpdate::Action {
                service: MonitoringService::Prometheus,
                action: ServiceAction::Start,
                result: Ok(()),
                status: Ok("active".to_string()),
            })
            .unwrap();

        app.poll_monitoring_services();

        assert_eq!(
            app.monitoring_service_message.as_deref(),
            Some("Prometheus started successfully")
        );
        assert_eq!(
            app.prometheus_service_status,
            Some(Ok("active".to_string()))
        );
    }

    #[test]
    fn poll_monitoring_services_applies_error_feedback_and_unknown_status() {
        let mut app = App::new();
        app.monitoring_update_tx
            .send(MonitoringServiceUpdate::Action {
                service: MonitoringService::Grafana,
                action: ServiceAction::Restart,
                result: Err("permission denied".to_string()),
                status: Err("unit query failed".to_string()),
            })
            .unwrap();

        app.poll_monitoring_services();

        assert_eq!(
            app.monitoring_service_message.as_deref(),
            Some("Grafana restart failed: permission denied")
        );
        assert_eq!(
            app.grafana_service_status,
            Some(Err("unit query failed".to_string()))
        );
    }

    #[test]
    fn poll_bitcoin_chain_info_updates_state_on_success() {
        let mut app = App::new();
        app.bitcoin_chain_info_error = Some("stale".to_string());
        app.bitcoin_chain_info_tx
            .send(Ok(BitcoinChainInfo {
                network: "mainnet".to_string(),
                block_height: 1,
                best_block_hash: "abc".to_string(),
                verification_progress: None,
                initial_block_download: None,
                connection_count: None,
                connected_peer_addresses: Vec::new(),
            }))
            .unwrap();

        app.poll_bitcoin_chain_info();

        let info = app.bitcoin_chain_info.as_ref().unwrap();

        assert_eq!(info.block_height, 1);
        assert_eq!(info.best_block_hash, "abc");
        assert!(app.bitcoin_chain_info_error.is_none());
    }

    #[test]
    fn poll_bitcoin_chain_info_updates_state_on_error() {
        let mut app = App::new();
        app.bitcoin_chain_info = Some(BitcoinChainInfo {
            network: "mainnet".to_string(),
            block_height: 1,
            best_block_hash: "abc".to_string(),
            verification_progress: None,
            initial_block_download: None,
            connection_count: None,
            connected_peer_addresses: Vec::new(),
        });
        app.bitcoin_chain_info_tx
            .send(Err(anyhow::anyhow!("boom")))
            .unwrap();

        app.poll_bitcoin_chain_info();

        assert!(app.bitcoin_chain_info.is_none());
        assert_eq!(app.bitcoin_chain_info_error.as_deref(), Some("boom"));
    }

    #[test]
    fn poll_bitcoin_chain_info_processes_all_queued_results() {
        let mut app = App::new();
        app.bitcoin_chain_info_tx
            .send(Ok(BitcoinChainInfo {
                network: "mainnet".to_string(),
                block_height: 1,
                best_block_hash: "abc".to_string(),
                verification_progress: None,
                initial_block_download: None,
                connection_count: None,
                connected_peer_addresses: Vec::new(),
            }))
            .unwrap();
        app.bitcoin_chain_info_tx
            .send(Err(anyhow::anyhow!("second failure")))
            .unwrap();

        app.poll_bitcoin_chain_info();

        assert!(app.bitcoin_chain_info.is_none());
        assert_eq!(
            app.bitcoin_chain_info_error.as_deref(),
            Some("second failure")
        );
    }

    #[test]
    fn poll_p2pool_results_updates_success_and_failure_state() {
        let mut app = App::new();
        app.chain_info_tx
            .send(Ok(ChainInfo {
                genesis_blockhash: Some("genesis".to_string()),
                chain_tip_height: Some(42),
                total_work: "work".to_string(),
                chain_tip_blockhash: Some("tip".to_string()),
            }))
            .unwrap();
        app.share_info_tx
            .send(Ok(SharesResponse {
                from_height: 1,
                to_height: 2,
                shares: Vec::new(),
            }))
            .unwrap();
        app.peer_info_tx
            .send(Ok(vec![PeerInfo {
                peer_id: "peer".to_string(),
                status: Some("Connected".to_string()),
            }]))
            .unwrap();

        app.poll_chain_info();
        app.poll_share_info();
        app.poll_peer_info();

        assert_eq!(app.chain_info.as_ref().unwrap().chain_tip_height, Some(42));
        assert_eq!(app.share_info.as_ref().unwrap().to_height, 2);
        assert_eq!(app.peer_info.as_ref().unwrap().len(), 1);

        app.chain_info_tx
            .send(Err(anyhow::anyhow!("chain failed")))
            .unwrap();
        app.share_info_tx
            .send(Err(anyhow::anyhow!("shares failed")))
            .unwrap();
        app.peer_info_tx
            .send(Err(anyhow::anyhow!("peers failed")))
            .unwrap();

        app.poll_chain_info();
        app.poll_share_info();
        app.poll_peer_info();

        assert!(app.chain_info.is_none());
        assert_eq!(app.p2pool_chain_info_error.as_deref(), Some("chain failed"));
        assert!(app.share_info.is_none());
        assert_eq!(
            app.p2pool_share_info_error.as_deref(),
            Some("shares failed")
        );
        assert!(app.peer_info.is_none());
        assert_eq!(app.p2pool_peer_info_error.as_deref(), Some("peers failed"));
    }

    #[test]
    fn poll_live_events_updates_peers_and_records_share_and_errors() {
        let mut app = App::new();
        app.peer_info = Some(vec![PeerInfo {
            peer_id: "peer-1".to_string(),
            status: Some("Connected".to_string()),
        }]);
        app.p2pool_live_tx
            .send(Ok(LiveP2PoolEvent::Peer(LivePeerEvent {
                peer_id: "peer-1".to_string(),
                status: "Syncing".to_string(),
            })))
            .unwrap();
        app.p2pool_live_tx
            .send(Ok(LiveP2PoolEvent::Peer(LivePeerEvent {
                peer_id: "peer-2".to_string(),
                status: "Connected".to_string(),
            })))
            .unwrap();
        app.p2pool_live_tx
            .send(Ok(LiveP2PoolEvent::Share(LiveShare {
                blockhash: "share".to_string(),
                prev_blockhash: "previous".to_string(),
                height: 7,
                miner_address: "miner".to_string(),
                timestamp: 1,
                bits: "1d00ffff".to_string(),
                uncles: Vec::new(),
            })))
            .unwrap();

        app.poll_live_p2pool_events();

        assert_eq!(
            app.peer_info.as_ref().unwrap()[0].status.as_deref(),
            Some("Syncing")
        );
        assert_eq!(app.peer_info.as_ref().unwrap().len(), 2);
        assert_eq!(app.live_shares.len(), 1);
        assert_eq!(app.live_peer_events.len(), 2);
        assert!(app.p2pool_live_error.is_none());

        app.p2pool_live_tx
            .send(Ok(LiveP2PoolEvent::Peer(LivePeerEvent {
                peer_id: "peer-1".to_string(),
                status: "DISCONNECTED".to_string(),
            })))
            .unwrap();
        app.p2pool_live_tx
            .send(Err(anyhow::anyhow!("stream failed")))
            .unwrap();
        app.p2pool_live_stream_started = true;

        app.poll_live_shares();

        assert_eq!(app.peer_info.as_ref().unwrap().len(), 1);
        assert_eq!(app.peer_info.as_ref().unwrap()[0].peer_id, "peer-2");
        assert_eq!(app.p2pool_live_error.as_deref(), Some("stream failed"));
        assert!(!app.p2pool_live_stream_started);
    }

    #[test]
    fn clear_p2pool_config_resets_clients_and_all_status_data() {
        let mut app = App::new();
        app.chain_info = Some(ChainInfo {
            genesis_blockhash: None,
            chain_tip_height: None,
            total_work: "work".to_string(),
            chain_tip_blockhash: None,
        });
        app.share_info = Some(SharesResponse {
            from_height: 1,
            to_height: 1,
            shares: Vec::new(),
        });
        app.peer_info = Some(Vec::new());
        app.live_shares.push(LiveShare {
            blockhash: "share".to_string(),
            prev_blockhash: "previous".to_string(),
            height: 1,
            miner_address: "miner".to_string(),
            timestamp: 1,
            bits: "1d00ffff".to_string(),
            uncles: Vec::new(),
        });
        app.clear_p2pool_config();

        assert!(app.p2pool_config.is_none());
        assert!(app.chain_info.is_none());
        assert!(app.share_info.is_none());
        assert!(app.peer_info.is_none());
        assert!(app.live_shares.is_empty());
        assert!(!app.p2pool_live_stream_started);
    }

    #[test]
    fn fetch_bitcoin_chain_info_clears_state_without_configured_p2pool_config() {
        let mut app = App::new();
        app.bitcoin_chain_info = Some(BitcoinChainInfo {
            network: "mainnet".to_string(),
            block_height: 1,
            best_block_hash: "abc".to_string(),
            verification_progress: None,
            initial_block_download: None,
            connection_count: None,
            connected_peer_addresses: Vec::new(),
        });
        app.bitcoin_chain_info_error = Some("stale".to_string());

        app.fetch_bitcoin_chain_info();

        assert!(app.bitcoin_chain_info.is_none());
        assert!(app.bitcoin_chain_info_error.is_none());
        assert!(app.bitcoin_chain_info_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn set_p2pool_config_refreshes_websocket_client_from_api_section() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let websocket = accept_async(stream).await.unwrap();
            let (_, mut read) = websocket.split();

            let _ = read.next().await.unwrap().unwrap();
            let _ = read.next().await.unwrap().unwrap();
        });

        let mut config = P2PoolConfig::load(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/p2pool.toml"
        ))
        .unwrap();
        config.api.hostname = addr.ip().to_string();
        config.api.port = addr.port();

        let mut app = App::new();
        app.set_p2pool_config(config);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let client = app.p2pool_websocket_client.clone();
        let subscribe_handle = tokio::spawn(async move { client.subscribe_live_events(tx).await });

        let event = rx.recv().await.unwrap();
        let result = subscribe_handle.await.unwrap();
        server.await.unwrap();

        assert!(event.is_err());
        assert!(result.is_ok());
    }

    #[test]
    fn refresh_p2pool_running_status_noop_when_no_config_path() {
        let mut app = App::new();
        app.p2pool_conf_path = None;
        app.refresh_p2pool_running_status();
        assert!(app.p2pool_running_status_rx.try_recv().is_err());
    }

    #[test]
    fn poll_p2pool_running_status_preserves_ok_and_err_results() {
        let mut app = App::new();
        let config_dir = user_p2pool_config_dir().unwrap();
        app.p2pool_conf_path = Some(config_dir.join("config-signet.toml"));

        app.p2pool_running_status_tx
            .send(("signet".to_string(), Ok(true)))
            .unwrap();
        app.poll_p2pool_running_status();
        assert_eq!(app.p2pool_running_status, Some(Ok(true)));

        app.p2pool_running_status_tx
            .send(("signet".to_string(), Ok(false)))
            .unwrap();
        app.poll_p2pool_running_status();
        assert_eq!(app.p2pool_running_status, Some(Ok(false)));

        app.p2pool_running_status_tx
            .send((
                "signet".to_string(),
                Err(anyhow::anyhow!("systemctl missing")),
            ))
            .unwrap();
        app.poll_p2pool_running_status();
        assert_eq!(
            app.p2pool_running_status,
            Some(Err("systemctl missing".to_string()))
        );
    }

    #[test]
    fn poll_p2pool_running_status_ignores_results_for_other_instances() {
        let mut app = App::new();
        let config_dir = user_p2pool_config_dir().unwrap();
        app.p2pool_conf_path = Some(config_dir.join("config-signet.toml"));
        app.p2pool_running_status = Some(Ok(true));

        // Result for a different instance "main" should be ignored when "signet" is configured
        app.p2pool_running_status_tx
            .send(("main".to_string(), Ok(false)))
            .unwrap();
        app.poll_p2pool_running_status();
        assert_eq!(app.p2pool_running_status, Some(Ok(true)));

        // Result for another instance when no config is set should also be ignored
        app.p2pool_conf_path = None;
        app.p2pool_running_status = None;
        app.p2pool_running_status_tx
            .send(("signet".to_string(), Ok(true)))
            .unwrap();
        app.poll_p2pool_running_status();
        assert_eq!(app.p2pool_running_status, None);
    }
}

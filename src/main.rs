// SPDX-FileCopyrightText: 2024 PDM Authors
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use p2poolv2_config::Config as P2PoolConfig;
use pdm::app::{
    App, AppAction, CurrentScreen, ExplorerTrigger, MAX_BITCOIN_STATUS_TAB, MAX_P2POOL_STATUS_TAB,
    MAX_SIDEBAR_INDEX,
};
use pdm::components::settings_view::{FIELDS, FieldKind};
use pdm::config::{apply_edit as apply_p2pool_edit, flatten_config};
use pdm::grafana;
use pdm::prometheus;
use pdm::settings::{load_settings, save_settings};
use pdm::systemd::{MonitoringService, P2PoolV2Service, ServiceAction, instance_from_config_path};
use pdm::ui;
use std::ops::ControlFlow;

use anyhow::Result;
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::Backend, backend::CrosstermBackend};
use std::{io, time::Duration};

#[tokio::main]
async fn main() -> Result<()> {
    let mut app = App::new();
    app.settings = load_settings();
    bootstrap_from_settings(&mut app);

    let res = run_terminal_session(&mut app);

    if let Err(err) = &res {
        eprintln!("Error: {err:#}");
    }

    Ok(())
}

fn run_terminal_session(app: &mut App) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = run_app(&mut terminal, app);

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    res
}

fn sidebar_nav(key: KeyCode, app: &mut App) -> AppAction {
    match key {
        KeyCode::Up if app.sidebar_index > 0 => {
            app.sidebar_index -= 1;
            AppAction::ToggleMenu
        }
        KeyCode::Down if app.sidebar_index < MAX_SIDEBAR_INDEX => {
            app.sidebar_index += 1;
            AppAction::ToggleMenu
        }
        _ => AppAction::None,
    }
}

enum KeyOutcome {
    Ignored,
    Exit,
    Action(AppAction),
}

fn run_app<B: Backend>(terminal: &mut Terminal<B>, app: &mut App) -> Result<()>
where
    <B as Backend>::Error: Send + Sync + 'static,
{
    loop {
        app.poll_bitcoin_chain_info();
        app.poll_chain_info();
        app.poll_share_info();
        app.poll_peer_info();
        app.poll_live_p2pool_events();
        app.poll_p2pool_running_status();
        app.poll_monitoring_services();
        app.refresh_monitoring_status_if_visible();
        terminal.draw(|f| ui::ui(f, app))?;

        if event::poll(Duration::from_millis(100))?
            && let Event::Key(key) = event::read()?
        {
            match dispatch_key(key, app) {
                KeyOutcome::Ignored => {}
                KeyOutcome::Exit => return Ok(()),
                KeyOutcome::Action(action) => {
                    if handle_action(action, app)?.is_break() {
                        return Ok(());
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_lines)] // Mirrors the top-level key dispatch table.
fn dispatch_key(key: event::KeyEvent, app: &mut App) -> KeyOutcome {
    if key.kind != KeyEventKind::Press {
        return KeyOutcome::Ignored;
    }

    // Ctrl-C is always a hard exit.
    // 'q' is suppressed while a text-input field is active.
    let text_input_active = app.current_screen == CurrentScreen::P2PoolConfig
        && !app.p2pool_config_view.sidebar_focused
        && app.p2pool_config_view.editing;

    if (key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('c'))
        || (!text_input_active && key.code == KeyCode::Char('q'))
    {
        return KeyOutcome::Exit;
    }

    let action = match app.current_screen {
        CurrentScreen::FileExplorer => app.explorer.handle_input(key),

        CurrentScreen::BitcoinStatus => match key.code {
            KeyCode::Left => {
                if app.bitcoin_status_tab > 0 {
                    app.bitcoin_status_tab -= 1;
                }
                AppAction::None
            }
            KeyCode::Right => {
                if app.bitcoin_status_tab < MAX_BITCOIN_STATUS_TAB {
                    app.bitcoin_status_tab += 1;
                }
                AppAction::None
            }
            k => sidebar_nav(k, app),
        },

        CurrentScreen::P2PoolStatus => match key.code {
            KeyCode::Left => {
                if app.p2pool_status_tab > 0 {
                    app.p2pool_status_tab -= 1;
                }
                AppAction::None
            }
            KeyCode::Right => {
                if app.p2pool_status_tab < MAX_P2POOL_STATUS_TAB {
                    app.p2pool_status_tab += 1;
                }
                AppAction::None
            }
            KeyCode::Char(key @ ('s' | 'x' | 'r')) if app.p2pool_status_tab == 3 => {
                let action = match key {
                    's' => ServiceAction::Start,
                    'x' => ServiceAction::Stop,
                    _ => ServiceAction::Restart,
                };
                if app
                    .p2pool_conf_path
                    .as_deref()
                    .and_then(instance_from_config_path)
                    .is_some()
                {
                    AppAction::P2PoolService(action)
                } else {
                    AppAction::None
                }
            }
            k => sidebar_nav(k, app),
        },

        CurrentScreen::Monitoring => match key.code {
            KeyCode::Char(key @ ('p' | 'o' | 'u' | 'g' | 'h' | 'j')) => {
                let (service, action) = match key {
                    'p' => (MonitoringService::Prometheus, ServiceAction::Start),
                    'o' => (MonitoringService::Prometheus, ServiceAction::Stop),
                    'u' => (MonitoringService::Prometheus, ServiceAction::Restart),
                    'g' => (MonitoringService::Grafana, ServiceAction::Start),
                    'h' => (MonitoringService::Grafana, ServiceAction::Stop),
                    _ => (MonitoringService::Grafana, ServiceAction::Restart),
                };
                AppAction::MonitoringService(service, action)
            }
            k => sidebar_nav(k, app),
        },

        CurrentScreen::P2PoolConfig => {
            if app.p2pool_conf_path.is_some() {
                if app.p2pool_config_view.sidebar_focused {
                    match key.code {
                        KeyCode::Enter => {
                            app.p2pool_config_view.sidebar_focused = false;
                            AppAction::None
                        }
                        k => sidebar_nav(k, app),
                    }
                } else {
                    let entries = app
                        .p2pool_config
                        .as_ref()
                        .map(flatten_config)
                        .unwrap_or_default();
                    app.p2pool_config_view.handle_input(key, &entries)
                }
            } else {
                match key.code {
                    KeyCode::Enter => {
                        app.p2pool_config_view.warning_message = None;
                        AppAction::OpenExplorer(ExplorerTrigger::P2PoolConfig)
                    }
                    KeyCode::Esc => AppAction::CloseModal,
                    k => sidebar_nav(k, app),
                }
            }
        }

        CurrentScreen::Settings => {
            if app.settings_view.sidebar_focused {
                match key.code {
                    KeyCode::Enter => {
                        app.settings_view.sidebar_focused = false;
                        AppAction::None
                    }
                    k => sidebar_nav(k, app),
                }
            } else {
                app.settings_view.handle_input(key)
            }
        }

        _ => sidebar_nav(key.code, app),
    };

    KeyOutcome::Action(action)
}

/// Pre-populate app state from `app.settings`. Called once at startup after
/// settings have been loaded into `app.settings = load_settings()`.
fn bootstrap_from_settings(app: &mut App) {
    bootstrap_from_settings_with_writers(
        app,
        |cfg| prometheus::write_prometheus_config(cfg).map(|_| ()),
        || grafana::write_grafana_provisioning(grafana::DEFAULT_PROMETHEUS_URL).map(|_| ()),
    );
}

fn bootstrap_from_settings_with_writers(
    app: &mut App,
    mut write_prometheus_config: impl FnMut(&P2PoolConfig) -> Result<()>,
    mut write_grafana_provisioning: impl FnMut() -> Result<()>,
) {
    if let Some(path) = &app.settings.p2pool_conf_path.clone()
        && let Some(p) = path.to_str()
    {
        match P2PoolConfig::load(p) {
            Ok(cfg) => {
                app.p2pool_conf_path = Some(path.clone());

                if let Err(e) = write_prometheus_config(&cfg) {
                    eprintln!("pdm: failed to generate Prometheus config on startup: {e}");
                }

                if let Err(e) = write_grafana_provisioning() {
                    eprintln!("pdm: failed to generate Grafana provisioning on startup: {e}");
                }

                app.set_p2pool_config(cfg);
            }
            Err(e) => {
                eprintln!("pdm: failed to load p2pool config on startup: {e}");
            }
        }
    }
}

// Logic Handler
#[allow(clippy::too_many_lines)]
fn handle_action(action: AppAction, app: &mut App) -> Result<ControlFlow<()>> {
    handle_action_with_writers(
        action,
        app,
        |cfg| prometheus::write_prometheus_config(cfg).map(|_| ()),
        || grafana::write_grafana_provisioning(grafana::DEFAULT_PROMETHEUS_URL).map(|_| ()),
    )
}

#[allow(clippy::too_many_lines)]
fn handle_action_with_writers(
    action: AppAction,
    app: &mut App,
    mut write_prometheus_config: impl FnMut(&P2PoolConfig) -> Result<()>,
    mut write_grafana_provisioning: impl FnMut() -> Result<()>,
) -> Result<ControlFlow<()>> {
    match action {
        AppAction::Quit => return Ok(ControlFlow::Break(())),

        AppAction::ToggleMenu => app.toggle_menu(),

        AppAction::OpenExplorer(trigger) => {
            if app.explorer.allow_dir_select {
                app.explorer.allow_dir_select = false;
                app.explorer.load_directory();
            }
            app.explorer_trigger = Some(trigger);
            app.current_screen = CurrentScreen::FileExplorer;
        }

        AppAction::OpenExplorerForSettings(field) => {
            let dir_select = FIELDS
                .get(field)
                .is_some_and(|f| matches!(f.1, FieldKind::DirectoryPicker));
            if app.explorer.allow_dir_select != dir_select {
                app.explorer.allow_dir_select = dir_select;
                app.explorer.load_directory();
            }
            app.explorer_trigger = Some(ExplorerTrigger::Settings(field));
            app.current_screen = CurrentScreen::FileExplorer;
        }

        AppAction::CloseModal => {
            app.explorer.allow_dir_select = false;
            app.explorer_trigger = None;
            app.toggle_menu();
        }

        AppAction::FileSelected(path) => {
            if let Some(trigger) = app.explorer_trigger.take() {
                match trigger {
                    ExplorerTrigger::P2PoolConfig => {
                        match P2PoolConfig::load(path.to_str().unwrap_or_default()) {
                            Ok(cfg) => {
                                // Sanity check — a valid p2pool config must have
                                // a stratum section with at least a hostname

                                if cfg.stratum.hostname.is_empty() {
                                    app.p2pool_config_view.warning_message = Some(
                                        "Config loaded but appears invalid: stratum.hostname is empty. Select another file."
                                            .to_string(),
                                    );
                                    app.p2pool_conf_path = None;
                                    app.clear_p2pool_config();
                                } else {
                                    // Only set path + persist settings when config is actually valid
                                    app.p2pool_conf_path = Some(path.clone());
                                    app.set_p2pool_config(cfg);
                                    app.p2pool_config_view.sidebar_focused = false;
                                    app.p2pool_config_view.warning_message = None;
                                    app.p2pool_config_view.selected_index = 0;
                                    app.settings.p2pool_conf_path = Some(path.clone());
                                    app.settings_view.save_error = None;
                                    if let Err(e) = save_settings(&app.settings) {
                                        app.settings_view.save_error =
                                            Some(format!("Save failed: {e}"));
                                    }
                                }
                            }
                            Err(e) => {
                                app.p2pool_config_view.warning_message = Some(format!(
                                    "Failed to load P2Pool config: {}. Select another file.",
                                    e
                                ));
                                app.p2pool_conf_path = None;
                                app.clear_p2pool_config();
                            }
                        }
                        app.current_screen = CurrentScreen::P2PoolConfig;
                    }
                    ExplorerTrigger::Settings(field) => {
                        app.explorer.allow_dir_select = false;
                        let mut should_save = true;
                        match field {
                            0 => match P2PoolConfig::load(path.to_str().unwrap_or_default()) {
                                Ok(cfg) => {
                                    if cfg.stratum.hostname.is_empty() {
                                        app.settings_view.save_error = Some(
                                            "Config appears invalid: stratum.hostname is empty."
                                                .to_string(),
                                        );
                                        should_save = false;
                                    } else {
                                        app.p2pool_conf_path = Some(path.clone());
                                        app.set_p2pool_config(cfg);
                                        app.settings.p2pool_conf_path = Some(path.clone());
                                        app.p2pool_config_view.warning_message = None;
                                        app.p2pool_config_view.selected_index = 0;
                                    }
                                }
                                Err(e) => {
                                    app.settings_view.save_error =
                                        Some(format!("Failed to load P2Pool config: {}", e));
                                    should_save = false;
                                }
                            },
                            1 => app.settings.settings_dir_override = Some(path.clone()),
                            _ => {}
                        }
                        if should_save {
                            app.settings_view.save_error = None;
                            if let Err(e) = save_settings(&app.settings) {
                                app.settings_view.save_error = Some(format!("Save failed: {e}"));
                            }
                        }
                        app.current_screen = CurrentScreen::Settings;
                        app.settings_view.sidebar_focused = false;
                    }
                }
            }
        }

        AppAction::Navigate(screen) => {
            app.current_screen = screen;
        }

        AppAction::ClearSettingsField(field) => {
            match field {
                0 => {
                    app.settings.p2pool_conf_path = None;
                    app.p2pool_conf_path = None;
                    app.clear_p2pool_config();
                }
                1 => app.settings.settings_dir_override = None,
                _ => {}
            }
            app.settings_view.save_error = None;
            if let Err(e) = save_settings(&app.settings) {
                app.settings_view.save_error = Some(format!("Save failed: {e}"));
            }
        }
        AppAction::CommitP2PoolEdit(index, value) => {
            if let Some(cfg) = app.p2pool_config.as_mut() {
                match apply_p2pool_edit(cfg, index, &value) {
                    Ok(()) => {
                        app.refresh_p2pool_clients_from_config();
                        app.p2pool_config_view.warning_message = None;
                    }
                    Err(e) => {
                        app.p2pool_config_view.warning_message = Some(e);
                    }
                }
            }
        }

        AppAction::SaveP2PoolConfig => {
            if let (Some(path), Some(cfg)) =
                (app.p2pool_conf_path.clone(), app.p2pool_config.as_ref())
            {
                match save_p2pool_config(&path, cfg) {
                    Ok(()) => {
                        app.p2pool_config_view.save_message =
                            Some("Configuration correctly saved".to_string());

                        let mut monitoring_errors = Vec::with_capacity(2);
                        if let Err(e) = write_prometheus_config(cfg) {
                            monitoring_errors
                                .push(format!("Prometheus config generation failed: {e}"));
                        }

                        if let Err(e) = write_grafana_provisioning() {
                            monitoring_errors
                                .push(format!("Grafana provisioning generation failed: {e}"));
                        }

                        if !monitoring_errors.is_empty() {
                            app.p2pool_config_view.warning_message = Some(format!(
                                "P2Pool config saved, but {}",
                                monitoring_errors.join("; ")
                            ));
                        }
                    }
                    Err(e) => {
                        app.p2pool_config_view.warning_message =
                            Some(format!("Save failed: {}", e));
                    }
                }
            }
        }

        AppAction::P2PoolService(action) => {
            app.p2pool_service_error = None;
            if let Some(instance) = app
                .p2pool_conf_path
                .as_deref()
                .and_then(instance_from_config_path)
            {
                if let Err(error) = P2PoolV2Service::run(action, &instance) {
                    app.p2pool_service_error = Some(format!("{} failed: {error}", action.label()));
                } else {
                    app.refresh_p2pool_running_status();
                }
            }
        }

        AppAction::MonitoringService(service, action) => {
            app.run_monitoring_service_action(service, action);
        }

        AppAction::None => {}
    }

    Ok(ControlFlow::Continue(()))
}

/// Matches the TOML type of an existing item and parses the new string
/// value into that same type. This prevents numeric/bool fields from
/// being written back as quoted strings (e.g. port = "3333").
fn typed_toml_item_like(existing: &toml_edit::Item, new_value: &str) -> Result<toml_edit::Item> {
    if existing.as_integer().is_some() {
        let parsed = new_value
            .parse::<i64>()
            .map_err(|e| anyhow::anyhow!("Expected integer, got '{}': {}", new_value, e))?;
        Ok(toml_edit::value(parsed))
    } else if existing.as_float().is_some() {
        let parsed = new_value
            .parse::<f64>()
            .map_err(|e| anyhow::anyhow!("Expected float, got '{}': {}", new_value, e))?;
        Ok(toml_edit::value(parsed))
    } else if existing.as_bool().is_some() {
        let parsed = new_value.parse::<bool>().map_err(|e| {
            anyhow::anyhow!("Expected bool (true/false), got '{}': {}", new_value, e)
        })?;
        Ok(toml_edit::value(parsed))
    } else if existing.as_str().is_some() {
        Ok(toml_edit::value(new_value.to_owned()))
    } else if existing.as_array().is_some() {
        let values: Vec<String> = new_value
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();

        let mut new_arr = toml_edit::Array::default();
        for value in values {
            new_arr.push(value);
        }
        Ok(toml_edit::Item::Value(toml_edit::Value::Array(new_arr)))
    } else {
        Err(anyhow::anyhow!(
            "Unsupported TOML value type for key: {}",
            existing
        ))
    }
}

/// Serialize the live `P2PoolConfig` back to TOML and write it to disk.
/// Saves P2Pool config by patching the original TOML file in-place.
/// Uses toml_edit so comments and formatting are preserved.
fn save_p2pool_config(path: &std::path::Path, cfg: &P2PoolConfig) -> Result<()> {
    use toml_edit::DocumentMut;

    // Read the original file so we preserve comments/ordering
    let original = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("Failed to read P2Pool config: {}", e))?;

    let mut doc = original
        .parse::<DocumentMut>()
        .map_err(|e| anyhow::anyhow!("Failed to parse P2Pool config TOML: {}", e))?;

    // Walk every flattened entry and patch the matching TOML key
    for entry in flatten_config(cfg) {
        let section = entry.section.to_string();
        let key = entry.key.as_str();

        // Skip optional fields that are unset — leave them absent in the file
        if !entry.enabled {
            continue;
        }

        if let Some(table) = doc.get_mut(&section).and_then(|v| v.as_table_mut()) {
            // Only update keys that already exist in the file to avoid
            // injecting fields the user intentionally omitted
            if let Some(existing) = table.get(key) {
                match typed_toml_item_like(existing, &entry.value) {
                    Ok(updated) => table[key] = updated,
                    Err(e) => {
                        // Soft error — skip this field and continue
                        // saving the rest rather than aborting entirely
                        eprintln!("Warning: skipping {}.{}: {}", section, key, e);
                    }
                }
            }
        }
    }

    std::fs::write(path, doc.to_string())
        .map_err(|e| anyhow::anyhow!("Failed to write P2Pool config: {}", e))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdm::app::SIDEBAR_ITEMS;
    use ratatui::backend::TestBackend;
    use serial_test::serial;

    /// Redirects `save_settings` (and `load_settings`) to `dir` by setting
    /// `PDM_CONFIG_DIR`. Must only be called from tests annotated with `#[serial]`
    /// so that no two tests mutate this env var concurrently.
    fn redirect_saves_to(dir: &tempfile::TempDir) {
        // SAFETY: This function is only called from #[serial] tests, which the
        // serial_test crate serialises within the process via a mutex. No concurrent
        // read or write of PDM_CONFIG_DIR can occur while the lock is held.
        unsafe { std::env::set_var("PDM_CONFIG_DIR", dir.path()) };
    }

    /// Run an action for its side effects, discarding the ControlFlow return.
    fn run(action: AppAction, app: &mut App) {
        let _ = handle_action(action, app).unwrap();
    }

    fn press(code: KeyCode) -> crossterm::event::KeyEvent {
        crossterm::event::KeyEvent::new(code, KeyModifiers::empty())
    }

    fn press_with(code: KeyCode, modifiers: KeyModifiers) -> crossterm::event::KeyEvent {
        crossterm::event::KeyEvent::new(code, modifiers)
    }

    /// Write a  p2pool TOML to `path`.
    fn write_valid_p2pool_toml(path: &std::path::Path) {
        std::fs::write(
            path,
            r#"
[network]
listen_address = "/ip4/127.0.0.1/tcp/6884"
dial_peers = []
max_pending_incoming = 10
max_pending_outgoing = 10
max_established_incoming = 50
max_established_outgoing = 50
max_established_per_peer = 1
max_workbase_per_second = 10
max_userworkbase_per_second = 10
max_miningshare_per_second = 100
max_inventory_per_second = 100
max_transaction_per_second = 100
max_requests_per_second = 100
dial_timeout_secs = 30

[store]
path = "./store.db"
pplns_ttl_days = 7

[stratum]
hostname = "pool.example.com"
port = 3333
start_difficulty = 10000
minimum_difficulty = 100
solo_address = "tb1qyazxde6558qj6z3d9np5e6msmrspwpf6k0qggk"
bootstrap_address = "tb1qyazxde6558qj6z3d9np5e6msmrspwpf6k0qggk"
zmqpubhashblock = "tcp://127.0.0.1:28332"
network = "signet"
version_mask = "1fffe000"
pool_signature = "P2Poolv2"

[bitcoinrpc]
url = "http://127.0.0.1:38332"
username = "p2pool"
password = "p2pool"

[logging]
file = "./logs/p2pool.log"
console = true
level = "info"
stats_dir = "./logs/stats"

[api]
hostname = "127.0.0.1"
port = 46884
"#,
        )
        .unwrap();
    }

    fn write_valid_p2pool_toml_with_api(
        path: &std::path::Path,
        hostname: &str,
        port: u16,
        auth_user: Option<&str>,
        auth_password: Option<&str>,
    ) {
        write_valid_p2pool_toml(path);
        let content = std::fs::read_to_string(path).unwrap();
        let mut doc = content.parse::<toml_edit::DocumentMut>().unwrap();
        doc["api"]["hostname"] = toml_edit::value(hostname);
        doc["api"]["port"] = toml_edit::value(i64::from(port));
        if let Some(auth_user) = auth_user {
            doc["api"]["auth_user"] = toml_edit::value(auth_user);
        }
        if let Some(auth_password) = auth_password {
            doc["api"]["auth_password"] = toml_edit::value(auth_password);
        }
        std::fs::write(path, doc.to_string()).unwrap();
    }
    /// Write a TOML that parses fine but has an empty hostname (fails sanity check).
    fn write_empty_hostname_toml(path: &std::path::Path) {
        std::fs::write(
            path,
            r#"
[network]
listen_address = "/ip4/127.0.0.1/tcp/6884"
dial_peers = []
max_pending_incoming = 10
max_pending_outgoing = 10
max_established_incoming = 50
max_established_outgoing = 50
max_established_per_peer = 1
max_workbase_per_second = 10
max_userworkbase_per_second = 10
max_miningshare_per_second = 100
max_inventory_per_second = 100
max_transaction_per_second = 100
max_requests_per_second = 100
dial_timeout_secs = 30

[store]
path = "./store.db"
pplns_ttl_days = 7

[stratum]
hostname = ""   # empty hostname should trigger a warning
port = 3333
start_difficulty = 10000
minimum_difficulty = 100
solo_address = "tb1qyazxde6558qj6z3d9np5e6msmrspwpf6k0qggk"
bootstrap_address = "tb1qyazxde6558qj6z3d9np5e6msmrspwpf6k0qggk"
zmqpubhashblock = "tcp://127.0.0.1:28332"
network = "signet"
version_mask = "1fffe000"
pool_signature = "P2Poolv2"

[bitcoinrpc]
url = "http://127.0.0.1:38332"
username = "p2pool"
password = "p2pool"

[logging]
file = "./logs/p2pool.log"
console = true
level = "info"
stats_dir = "./logs/stats"

[api]
hostname = "127.0.0.1"
port = 46884
"#,
        )
        .unwrap();
    }

    #[test]
    fn dispatch_key_ignores_non_press_events() {
        use crossterm::event::{KeyEvent, KeyEventKind};

        let mut app = App::new();
        let mut release = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::empty());
        release.kind = KeyEventKind::Release;

        assert!(matches!(
            dispatch_key(release, &mut app),
            KeyOutcome::Ignored
        ));
    }

    #[test]
    fn dispatch_key_ctrl_c_always_exits() {
        let mut app = App::new();
        let key = press_with(KeyCode::Char('c'), KeyModifiers::CONTROL);

        assert!(matches!(dispatch_key(key, &mut app), KeyOutcome::Exit));
    }

    #[test]
    fn dispatch_key_q_exits_when_not_text_input_active() {
        let mut app = App::new();

        assert!(matches!(
            dispatch_key(press(KeyCode::Char('q')), &mut app),
            KeyOutcome::Exit
        ));
    }

    #[test]
    fn dispatch_key_q_suppressed_while_editing_p2pool_config() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolConfig;
        app.p2pool_config_view.sidebar_focused = false;
        app.p2pool_config_view.editing = true;

        let outcome = dispatch_key(press(KeyCode::Char('q')), &mut app);

        assert!(!matches!(outcome, KeyOutcome::Exit));
    }

    #[test]
    fn dispatch_key_bitcoin_status_left_decrements_above_zero() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::BitcoinStatus;
        app.bitcoin_status_tab = 1;

        dispatch_key(press(KeyCode::Left), &mut app);

        assert_eq!(app.bitcoin_status_tab, 0);
    }

    #[test]
    fn dispatch_key_bitcoin_status_left_floors_at_zero() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::BitcoinStatus;
        app.bitcoin_status_tab = 0;

        dispatch_key(press(KeyCode::Left), &mut app);

        assert_eq!(app.bitcoin_status_tab, 0);
    }

    #[test]
    fn dispatch_key_bitcoin_status_right_increments_below_max() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::BitcoinStatus;
        app.bitcoin_status_tab = 0;

        dispatch_key(press(KeyCode::Right), &mut app);

        assert_eq!(app.bitcoin_status_tab, 1);
    }

    #[test]
    fn dispatch_key_bitcoin_status_right_ceils_at_max() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::BitcoinStatus;
        app.bitcoin_status_tab = MAX_BITCOIN_STATUS_TAB;

        dispatch_key(press(KeyCode::Right), &mut app);

        assert_eq!(app.bitcoin_status_tab, MAX_BITCOIN_STATUS_TAB);
    }

    #[test]
    fn dispatch_key_bitcoin_status_other_key_falls_back_to_sidebar_nav() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::BitcoinStatus;
        app.sidebar_index = 0;

        let outcome = dispatch_key(press(KeyCode::Down), &mut app);

        assert_eq!(app.sidebar_index, 1);
        assert!(matches!(outcome, KeyOutcome::Action(AppAction::ToggleMenu)));
    }

    #[test]
    fn dispatch_key_p2pool_status_left_decrements_above_zero() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolStatus;
        app.p2pool_status_tab = 1;

        dispatch_key(press(KeyCode::Left), &mut app);

        assert_eq!(app.p2pool_status_tab, 0);
    }

    #[test]
    fn dispatch_key_p2pool_status_left_floors_at_zero() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolStatus;
        app.p2pool_status_tab = 0;

        dispatch_key(press(KeyCode::Left), &mut app);

        assert_eq!(app.p2pool_status_tab, 0);
    }

    #[test]
    fn dispatch_key_p2pool_status_right_increments_below_max() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolStatus;
        app.p2pool_status_tab = 0;

        dispatch_key(press(KeyCode::Right), &mut app);

        assert_eq!(app.p2pool_status_tab, 1);
    }

    #[test]
    fn dispatch_key_p2pool_status_right_ceils_at_max() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolStatus;
        app.p2pool_status_tab = MAX_P2POOL_STATUS_TAB;

        dispatch_key(press(KeyCode::Right), &mut app);

        assert_eq!(app.p2pool_status_tab, MAX_P2POOL_STATUS_TAB);
    }

    #[test]
    fn dispatch_key_p2pool_system_tab_without_config_ignores_service_controls() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolStatus;
        app.p2pool_status_tab = 3;

        assert!(matches!(
            dispatch_key(press(KeyCode::Char('s')), &mut app),
            KeyOutcome::Action(AppAction::None)
        ));
        assert!(matches!(
            dispatch_key(press(KeyCode::Char('x')), &mut app),
            KeyOutcome::Action(AppAction::None)
        ));
        assert!(matches!(
            dispatch_key(press(KeyCode::Char('r')), &mut app),
            KeyOutcome::Action(AppAction::None)
        ));
    }

    #[test]
    fn dispatch_key_p2pool_system_tab_maps_managed_service_controls() {
        let home = std::env::var_os("HOME").expect("HOME is set for this test");
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolStatus;
        app.p2pool_status_tab = 3;
        app.p2pool_conf_path =
            Some(std::path::PathBuf::from(home).join(".config/p2poolv2/config-signet.toml"));

        assert!(matches!(
            dispatch_key(press(KeyCode::Char('s')), &mut app),
            KeyOutcome::Action(AppAction::P2PoolService(ServiceAction::Start))
        ));
        assert!(matches!(
            dispatch_key(press(KeyCode::Char('x')), &mut app),
            KeyOutcome::Action(AppAction::P2PoolService(ServiceAction::Stop))
        ));
        assert!(matches!(
            dispatch_key(press(KeyCode::Char('r')), &mut app),
            KeyOutcome::Action(AppAction::P2PoolService(ServiceAction::Restart))
        ));
    }

    #[test]
    fn dispatch_key_monitoring_section_maps_service_controls() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::Monitoring;

        assert!(matches!(
            dispatch_key(press(KeyCode::Char('p')), &mut app),
            KeyOutcome::Action(AppAction::MonitoringService(
                MonitoringService::Prometheus,
                ServiceAction::Start
            ))
        ));
        assert!(matches!(
            dispatch_key(press(KeyCode::Char('o')), &mut app),
            KeyOutcome::Action(AppAction::MonitoringService(
                MonitoringService::Prometheus,
                ServiceAction::Stop
            ))
        ));
        assert!(matches!(
            dispatch_key(press(KeyCode::Char('u')), &mut app),
            KeyOutcome::Action(AppAction::MonitoringService(
                MonitoringService::Prometheus,
                ServiceAction::Restart
            ))
        ));
        assert!(matches!(
            dispatch_key(press(KeyCode::Char('g')), &mut app),
            KeyOutcome::Action(AppAction::MonitoringService(
                MonitoringService::Grafana,
                ServiceAction::Start
            ))
        ));
        assert!(matches!(
            dispatch_key(press(KeyCode::Char('h')), &mut app),
            KeyOutcome::Action(AppAction::MonitoringService(
                MonitoringService::Grafana,
                ServiceAction::Stop
            ))
        ));
        assert!(matches!(
            dispatch_key(press(KeyCode::Char('j')), &mut app),
            KeyOutcome::Action(AppAction::MonitoringService(
                MonitoringService::Grafana,
                ServiceAction::Restart
            ))
        ));
    }

    #[test]
    fn dispatch_key_monitoring_controls_are_ignored_in_the_system_tab() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolStatus;
        app.p2pool_status_tab = 3;

        assert!(matches!(
            dispatch_key(press(KeyCode::Char('p')), &mut app),
            KeyOutcome::Action(AppAction::None)
        ));
        assert!(matches!(
            dispatch_key(press(KeyCode::Char('g')), &mut app),
            KeyOutcome::Action(AppAction::None)
        ));
    }

    #[test]
    fn monitoring_section_is_reachable_through_main_navigation() {
        let monitoring_index = SIDEBAR_ITEMS
            .iter()
            .position(|(_, screen)| *screen == CurrentScreen::Monitoring)
            .expect("Monitoring is listed in the main navigation");
        let mut app = App::new();
        app.sidebar_index = monitoring_index;

        run(AppAction::ToggleMenu, &mut app);

        assert_eq!(app.current_screen, CurrentScreen::Monitoring);

        app.sidebar_index = 3;
        run(AppAction::ToggleMenu, &mut app);

        assert_eq!(app.current_screen, CurrentScreen::P2PoolStatus);
    }

    #[test]
    fn dispatch_key_service_controls_are_ignored_on_other_p2pool_tabs() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolStatus;
        app.p2pool_status_tab = 2;

        assert!(matches!(
            dispatch_key(press(KeyCode::Char('s')), &mut app),
            KeyOutcome::Action(AppAction::None)
        ));
    }

    #[test]
    fn dispatch_key_file_explorer_delegates_to_explorer() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::FileExplorer;
        app.explorer.load_directory();

        let outcome = dispatch_key(press(KeyCode::Down), &mut app);

        assert!(matches!(outcome, KeyOutcome::Action(_)));
    }

    #[test]
    fn dispatch_key_p2pool_config_sidebar_focused_enter_unfocuses() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolConfig;
        app.p2pool_conf_path = Some(std::path::PathBuf::from("/tmp/p2pool.toml"));
        app.p2pool_config_view.sidebar_focused = true;

        dispatch_key(press(KeyCode::Enter), &mut app);

        assert!(!app.p2pool_config_view.sidebar_focused);
    }

    #[test]
    fn dispatch_key_p2pool_config_not_focused_uses_flattened_entries() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml(&file);
        let cfg = P2PoolConfig::load(file.to_str().unwrap()).unwrap();

        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolConfig;
        app.p2pool_conf_path = Some(file);
        app.set_p2pool_config(cfg);
        app.p2pool_config_view.sidebar_focused = false;

        let outcome = dispatch_key(press(KeyCode::Down), &mut app);

        assert!(matches!(outcome, KeyOutcome::Action(_)));
    }

    #[test]
    fn dispatch_key_p2pool_config_no_path_enter_opens_explorer() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolConfig;
        app.p2pool_conf_path = None;
        app.p2pool_config_view.warning_message = Some("stale".to_string());

        let outcome = dispatch_key(press(KeyCode::Enter), &mut app);

        assert!(app.p2pool_config_view.warning_message.is_none());
        assert!(matches!(
            outcome,
            KeyOutcome::Action(AppAction::OpenExplorer(ExplorerTrigger::P2PoolConfig))
        ));
    }

    #[test]
    fn dispatch_key_p2pool_config_no_path_esc_closes_modal() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolConfig;
        app.p2pool_conf_path = None;

        let outcome = dispatch_key(press(KeyCode::Esc), &mut app);

        assert!(matches!(outcome, KeyOutcome::Action(AppAction::CloseModal)));
    }

    #[test]
    fn dispatch_key_p2pool_config_no_path_other_key_navigates_sidebar() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::P2PoolConfig;
        app.p2pool_conf_path = None;
        app.sidebar_index = 1;

        dispatch_key(press(KeyCode::Down), &mut app);

        assert_eq!(app.sidebar_index, 2);
    }

    #[test]
    fn dispatch_key_settings_sidebar_focused_enter_unfocuses() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::Settings;
        app.settings_view.sidebar_focused = true;

        let outcome = dispatch_key(press(KeyCode::Enter), &mut app);

        assert!(!app.settings_view.sidebar_focused);
        assert!(matches!(outcome, KeyOutcome::Action(AppAction::None)));
    }

    #[test]
    fn dispatch_key_settings_sidebar_focused_respects_max_index() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::Settings;
        app.settings_view.sidebar_focused = true;
        app.sidebar_index = MAX_SIDEBAR_INDEX;

        dispatch_key(press(KeyCode::Down), &mut app);

        assert_eq!(app.sidebar_index, MAX_SIDEBAR_INDEX);
    }

    #[test]
    fn dispatch_key_settings_not_focused_delegates_to_settings_view() {
        let mut app = App::new();
        app.current_screen = CurrentScreen::Settings;
        app.settings_view.sidebar_focused = false;

        let outcome = dispatch_key(press(KeyCode::Down), &mut app);

        assert!(matches!(outcome, KeyOutcome::Action(_)));
    }

    #[test]
    fn dispatch_key_default_screen_falls_back_to_sidebar_nav() {
        let mut app = App::new();
        app.sidebar_index = 0;

        let outcome = dispatch_key(press(KeyCode::Down), &mut app);

        assert_eq!(app.sidebar_index, 1);
        assert!(matches!(outcome, KeyOutcome::Action(AppAction::ToggleMenu)));
    }

    #[test]
    #[serial]
    fn file_selected_for_settings_field_0_invalid_hostname_sets_error() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        redirect_saves_to(&dir);
        let path = dir.path().join("p2pool.toml");
        write_empty_hostname_toml(&path);

        let mut app = App::new();
        app.explorer_trigger = Some(ExplorerTrigger::Settings(0));

        run(AppAction::FileSelected(path), &mut app);

        assert_eq!(
            app.settings_view.save_error.as_deref(),
            Some("Config appears invalid: stratum.hostname is empty.")
        );
        assert!(app.settings.p2pool_conf_path.is_none());
        assert!(app.p2pool_config.is_none());
    }

    #[test]
    #[serial]
    fn file_selected_for_settings_field_0_load_failure_sets_error() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        redirect_saves_to(&dir);
        let path = dir.path().join("bad.toml");
        std::fs::write(&path, "invalid === toml").unwrap();

        let mut app = App::new();
        app.explorer_trigger = Some(ExplorerTrigger::Settings(0));

        run(AppAction::FileSelected(path), &mut app);

        let err = app.settings_view.save_error.expect("expected a save error");
        assert!(err.starts_with("Failed to load P2Pool config:"));
        assert!(app.settings.p2pool_conf_path.is_none());
    }

    #[test]
    fn test_app_integration_smoke_test() {
        let backend = TestBackend::new(80, 25);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new();

        // Initial render
        terminal.draw(|f| ui::ui(f, &mut app)).unwrap();
        insta::assert_debug_snapshot!("home_screen", terminal.backend());

        // Simulate sidebar move
        app.sidebar_index = 1;
        app.toggle_menu();

        terminal.draw(|f| ui::ui(f, &mut app)).unwrap();

        assert_eq!(app.current_screen, CurrentScreen::BitcoinStatus);
    }

    #[test]
    fn app_action_quit_requests_exit() {
        let mut app = App::new();

        let flow = handle_action(AppAction::Quit, &mut app).unwrap();

        assert!(flow.is_break());
    }

    #[test]
    fn navigate_action_changes_screen() {
        let mut app = App::new();
        run(AppAction::Navigate(CurrentScreen::BitcoinStatus), &mut app);
        assert_eq!(app.current_screen, CurrentScreen::BitcoinStatus);
    }

    // --- Settings handle_action tests ---

    #[test]
    fn open_explorer_for_settings_sets_state() {
        let mut app = App::new();
        app.sidebar_index = 5;
        app.toggle_menu();

        let flow = handle_action(AppAction::OpenExplorerForSettings(1), &mut app).unwrap();

        assert!(flow.is_continue());
        assert_eq!(app.current_screen, CurrentScreen::FileExplorer);
        assert_eq!(app.explorer_trigger, Some(ExplorerTrigger::Settings(1)));
    }

    #[test]
    #[serial]
    fn file_selected_for_settings_stores_path_and_saves() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        redirect_saves_to(&dir);
        let path = dir.path();

        let mut app = App::new();
        app.explorer_trigger = Some(ExplorerTrigger::Settings(1)); // settings_dir_override

        run(AppAction::FileSelected(path.to_path_buf()), &mut app);

        assert_eq!(app.settings.settings_dir_override, Some(path.to_path_buf()));
        assert_eq!(app.current_screen, CurrentScreen::Settings);
        assert!(!app.settings_view.sidebar_focused);
    }

    // Settings sidebar keyboard handler respects MAX_SIDEBAR_INDEX
    #[test]
    fn settings_sidebar_down_nav_respects_max_sidebar_index() {
        let mut app = App::new();
        // Navigate to Settings (last item, index MAX_SIDEBAR_INDEX)
        app.sidebar_index = MAX_SIDEBAR_INDEX;
        app.toggle_menu();
        assert_eq!(app.current_screen, CurrentScreen::Settings);
        assert!(app.settings_view.sidebar_focused);

        // Down at the last item must not go past MAX_SIDEBAR_INDEX
        let action = sidebar_nav(KeyCode::Down, &mut app);
        assert!(matches!(action, AppAction::None));
        assert_eq!(app.sidebar_index, MAX_SIDEBAR_INDEX);
    }

    #[test]
    fn settings_sidebar_up_nav_moves_to_previous_item() {
        let mut app = App::new();
        app.sidebar_index = MAX_SIDEBAR_INDEX;
        app.toggle_menu();

        let action = sidebar_nav(KeyCode::Up, &mut app);
        assert!(matches!(action, AppAction::ToggleMenu));
        assert_eq!(app.sidebar_index, MAX_SIDEBAR_INDEX - 1);
    }

    // bootstrap_from_settings with a valid P2Pool config path
    #[test]
    fn bootstrap_from_settings_loads_p2pool_conf_path() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let path = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml(&path);
        let prometheus_path = dir.path().join("prometheus.yml");

        let mut app = App::new();
        app.settings.p2pool_conf_path = Some(path.clone());

        let mut grafana_called = false;
        bootstrap_from_settings_with_writers(
            &mut app,
            |cfg| {
                std::fs::write(&prometheus_path, prometheus::generate_prometheus_yaml(cfg))?;
                Ok(())
            },
            || {
                grafana_called = true;
                Ok(())
            },
        );

        assert_eq!(app.p2pool_conf_path, Some(path));
        let prometheus_config = std::fs::read_to_string(prometheus_path).unwrap();
        assert!(prometheus_config.contains("\"127.0.0.1:46884\""));
        assert!(grafana_called);
    }

    #[test]
    fn bootstrap_continues_when_prometheus_config_generation_fails() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let path = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml(&path);

        let mut app = App::new();
        app.settings.p2pool_conf_path = Some(path.clone());

        let mut grafana_called = false;
        bootstrap_from_settings_with_writers(
            &mut app,
            |_| Err(anyhow::anyhow!("test generation failure")),
            || {
                grafana_called = true;
                Ok(())
            },
        );

        assert_eq!(app.p2pool_conf_path, Some(path));
        assert!(app.p2pool_config.is_some());
        assert!(grafana_called);
    }

    #[test]
    fn bootstrap_continues_when_grafana_provisioning_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml(&path);

        let mut app = App::new();
        app.settings.p2pool_conf_path = Some(path.clone());
        let mut prometheus_called = false;

        bootstrap_from_settings_with_writers(
            &mut app,
            |_| {
                prometheus_called = true;
                Ok(())
            },
            || Err(anyhow::anyhow!("test Grafana failure")),
        );

        assert_eq!(app.p2pool_conf_path, Some(path));
        assert!(app.p2pool_config.is_some());
        assert!(prometheus_called);
    }

    #[test]
    #[serial]
    fn file_selected_for_settings_field_0_p2pool_conf_path() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        redirect_saves_to(&dir);
        let path = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml(&path);

        let mut app = App::new();
        app.explorer_trigger = Some(ExplorerTrigger::Settings(0));
        run(AppAction::FileSelected(path.clone()), &mut app);

        assert_eq!(app.settings.p2pool_conf_path, Some(path.clone()));
        assert_eq!(app.p2pool_conf_path, Some(path));
        assert_eq!(app.current_screen, CurrentScreen::Settings);
    }

    #[tokio::test]
    #[serial]
    async fn file_selected_p2pool_config_updates_api_client_from_api_section() {
        use mockito::Server;
        use serde_json::json;
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        redirect_saves_to(&dir);
        let mut server = Server::new_async().await;
        let server_url = url::Url::parse(&server.url()).unwrap();
        let path = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml_with_api(
            &path,
            server_url.host_str().unwrap(),
            server_url.port().unwrap(),
            Some("user"),
            Some("password"),
        );

        let mock = server
            .mock("GET", "/chain_info")
            .match_header("authorization", "Basic dXNlcjpwYXNzd29yZA==")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(json!({ "total_work": "abc" }).to_string())
            .create();

        let mut app = App::new();
        app.explorer_trigger = Some(ExplorerTrigger::P2PoolConfig);
        run(AppAction::FileSelected(path), &mut app);

        let info = app.p2pool_client.fetch_chain_info().await.unwrap();

        assert_eq!(info.total_work, "abc");
        mock.assert();
    }
    #[test]
    #[serial]
    fn file_selected_for_settings_wildcard_field_is_noop() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        redirect_saves_to(&dir);
        let path = dir.path().join("unknown.conf");
        std::fs::write(&path, "").unwrap();

        let mut app = App::new();
        app.explorer_trigger = Some(ExplorerTrigger::Settings(99));
        run(AppAction::FileSelected(path), &mut app);

        // None of the settings fields must have been touched
        assert!(app.settings.p2pool_conf_path.is_none());
        assert!(app.settings.settings_dir_override.is_none());
        assert_eq!(app.current_screen, CurrentScreen::Settings);
    }

    #[test]
    #[serial]
    fn file_selected_for_settings_field_1_sets_dir_override() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        redirect_saves_to(&dir);
        // The "path" returned by the sentinel is the directory itself.
        let settings_dir = tempdir().unwrap();

        let mut app = App::new();
        app.explorer_trigger = Some(ExplorerTrigger::Settings(1));
        run(
            AppAction::FileSelected(settings_dir.path().to_path_buf()),
            &mut app,
        );

        assert_eq!(
            app.settings.settings_dir_override,
            Some(settings_dir.path().to_path_buf())
        );
        assert_eq!(app.current_screen, CurrentScreen::Settings);
        assert!(!app.settings_view.sidebar_focused);
        // allow_dir_select must be reset after selection
        assert!(!app.explorer.allow_dir_select);
    }

    #[test]
    fn open_explorer_for_settings_field1_enables_dir_select() {
        let mut app = App::new();
        run(AppAction::OpenExplorerForSettings(1), &mut app);
        assert!(app.explorer.allow_dir_select);
        assert_eq!(app.current_screen, CurrentScreen::FileExplorer);
    }

    #[test]
    fn open_explorer_for_settings_non_dir_field_disables_dir_select() {
        let mut app = App::new();
        // First enable dir select, then open a file-picker field — must reset.
        app.explorer.allow_dir_select = true;
        run(AppAction::OpenExplorerForSettings(0), &mut app);
        assert!(!app.explorer.allow_dir_select);
    }

    #[test]
    fn close_modal_resets_allow_dir_select() {
        let mut app = App::new();
        app.explorer.allow_dir_select = true;
        app.explorer_trigger = Some(ExplorerTrigger::Settings(1));
        app.current_screen = CurrentScreen::FileExplorer;
        app.sidebar_index = MAX_SIDEBAR_INDEX;

        run(AppAction::CloseModal, &mut app);

        assert!(!app.explorer.allow_dir_select);
        assert!(app.explorer_trigger.is_none());
    }

    // CloseModal clears the ExplorerTrigger when triggered from Settings
    #[test]
    fn close_modal_clears_settings_explorer_trigger() {
        let mut app = App::new();
        app.sidebar_index = MAX_SIDEBAR_INDEX; // Settings
        app.explorer_trigger = Some(ExplorerTrigger::Settings(1));
        app.current_screen = CurrentScreen::FileExplorer;

        run(AppAction::CloseModal, &mut app);

        assert!(app.explorer_trigger.is_none());
        assert_eq!(app.current_screen, CurrentScreen::Settings);
    }

    // --- ClearSettingsField ---

    #[test]
    #[serial]
    fn clear_settings_field_removes_path_and_saves() {
        use std::path::PathBuf;
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        redirect_saves_to(&dir);

        let mut app = App::new();
        app.settings.p2pool_conf_path = Some(PathBuf::from("/tmp/p2pool.toml"));
        app.settings.settings_dir_override = Some(PathBuf::from("/tmp/override"));
        app.p2pool_conf_path = Some(PathBuf::from("/tmp/p2pool.toml"));

        run(AppAction::ClearSettingsField(0), &mut app);
        assert!(app.settings.p2pool_conf_path.is_none());
        assert!(app.p2pool_conf_path.is_none());
        assert!(app.p2pool_config.is_none());

        run(AppAction::ClearSettingsField(1), &mut app);
        assert!(app.settings.settings_dir_override.is_none());
    }

    #[test]
    #[serial]
    fn clear_settings_field_out_of_bounds_is_noop() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        redirect_saves_to(&dir);

        let mut app = App::new();
        // No settings are set; clearing a non-existent index must not panic
        let result = handle_action(AppAction::ClearSettingsField(99), &mut app);
        assert!(result.is_ok());
    }

    #[test]
    #[serial]
    fn clear_settings_field_resets_save_error() {
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        redirect_saves_to(&dir);

        let mut app = App::new();
        app.settings_view.save_error = Some("previous error".to_string());

        run(AppAction::ClearSettingsField(0), &mut app);

        // A successful save clears the error
        assert!(app.settings_view.save_error.is_none());
    }

    #[test]
    fn commit_p2pool_edit_success_clears_warning() {
        let mut app = App::new();

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml(&file);

        let cfg = P2PoolConfig::load(file.to_str().unwrap()).unwrap();
        app.set_p2pool_config(cfg);
        app.p2pool_config_view.warning_message = Some("old warning".to_string());

        run(
            AppAction::CommitP2PoolEdit(0, "/ip4/127.0.0.1/tcp/9999".to_string()),
            &mut app,
        );

        assert!(app.p2pool_config_view.warning_message.is_none());
    }

    #[test]
    fn commit_p2pool_edit_failure_sets_warning() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml(&file);

        let mut app = App::new();
        let cfg = P2PoolConfig::load(file.to_str().unwrap()).unwrap();
        app.set_p2pool_config(cfg);

        // invalid numeric/bool/etc depending on index used by your flatten_config
        run(
            AppAction::CommitP2PoolEdit(9999, "bad-value".to_string()),
            &mut app,
        );

        assert!(app.p2pool_config_view.warning_message.is_some());
    }

    #[test]
    fn save_p2pool_config_action_success_sets_message() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p2pool.toml");
        let prometheus_path = dir.path().join("prometheus.yml");
        write_valid_p2pool_toml(&file);

        let mut app = App::new();
        let cfg = P2PoolConfig::load(file.to_str().unwrap()).unwrap();

        app.p2pool_conf_path = Some(file.clone());
        app.set_p2pool_config(cfg);

        let mut grafana_called = false;
        let _ = handle_action_with_writers(
            AppAction::SaveP2PoolConfig,
            &mut app,
            |cfg| {
                std::fs::write(&prometheus_path, prometheus::generate_prometheus_yaml(cfg))?;
                Ok(())
            },
            || {
                grafana_called = true;
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(
            app.p2pool_config_view.save_message.as_deref(),
            Some("Configuration correctly saved")
        );
        let prometheus_config = std::fs::read_to_string(prometheus_path).unwrap();
        assert!(prometheus_config.contains("\"127.0.0.1:46884\""));
        assert!(grafana_called);
    }

    #[test]
    fn save_p2pool_config_succeeds_when_prometheus_generation_fails() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml(&file);

        let mut app = App::new();
        let mut cfg = P2PoolConfig::load(file.to_str().unwrap()).unwrap();
        cfg.api.port = 9999;
        app.p2pool_conf_path = Some(file.clone());
        app.set_p2pool_config(cfg);

        let mut grafana_called = false;
        let _ = handle_action_with_writers(
            AppAction::SaveP2PoolConfig,
            &mut app,
            |_| Err(anyhow::anyhow!("test generation failure")),
            || {
                grafana_called = true;
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(
            app.p2pool_config_view.save_message.as_deref(),
            Some("Configuration correctly saved")
        );
        assert!(
            app.p2pool_config_view
                .warning_message
                .as_deref()
                .is_some_and(|warning| warning.contains("Prometheus config generation failed"))
        );
        let saved_config = std::fs::read_to_string(file).unwrap();
        assert!(saved_config.contains("port = 9999"));
        assert!(grafana_called);
    }

    #[test]
    fn save_p2pool_config_succeeds_when_grafana_provisioning_fails() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml(&file);

        let mut app = App::new();
        let mut cfg = P2PoolConfig::load(file.to_str().unwrap()).unwrap();
        cfg.api.port = 9999;
        app.p2pool_conf_path = Some(file.clone());
        app.set_p2pool_config(cfg);
        let mut prometheus_called = false;

        let _ = handle_action_with_writers(
            AppAction::SaveP2PoolConfig,
            &mut app,
            |_| {
                prometheus_called = true;
                Ok(())
            },
            || Err(anyhow::anyhow!("test Grafana failure")),
        )
        .unwrap();

        assert_eq!(
            app.p2pool_config_view.save_message.as_deref(),
            Some("Configuration correctly saved")
        );
        assert!(
            app.p2pool_config_view
                .warning_message
                .as_deref()
                .is_some_and(|warning| warning.contains("Grafana provisioning generation failed"))
        );
        assert!(prometheus_called);
        let saved_config = std::fs::read_to_string(file).unwrap();
        assert!(saved_config.contains("port = 9999"));
    }

    #[test]
    fn save_p2pool_config_action_failure_sets_warning() {
        let mut app = App::new();

        let bad_path = std::path::PathBuf::from("/definitely/missing/path.toml");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p2pool.toml");
        write_valid_p2pool_toml(&file);
        let cfg = P2PoolConfig::load(file.to_str().unwrap()).unwrap();

        app.p2pool_conf_path = Some(bad_path);
        app.set_p2pool_config(cfg);

        run(AppAction::SaveP2PoolConfig, &mut app);

        assert!(app.p2pool_config_view.warning_message.is_some());
    }

    #[test]
    fn typed_toml_item_like_integer_success() {
        let existing = toml_edit::value(3333);
        let updated = typed_toml_item_like(&existing, "4444").unwrap();
        assert_eq!(updated.as_integer(), Some(4444));
    }

    #[test]
    fn typed_toml_item_like_float_success() {
        let existing = toml_edit::value(1.5);
        let updated = typed_toml_item_like(&existing, "2.5").unwrap();
        assert_eq!(updated.as_float(), Some(2.5));
    }

    #[test]
    fn typed_toml_item_like_bool_success() {
        let existing = toml_edit::value(true);
        let updated = typed_toml_item_like(&existing, "false").unwrap();
        assert_eq!(updated.as_bool(), Some(false));
    }

    #[test]
    fn typed_toml_item_like_string_success() {
        let existing = toml_edit::value("old");
        let updated = typed_toml_item_like(&existing, "new").unwrap();
        assert_eq!(updated.as_str(), Some("new"));
    }

    #[test]
    fn typed_toml_item_like_invalid_parse_fails() {
        let existing = toml_edit::value(true);
        assert!(typed_toml_item_like(&existing, "not_bool").is_err());

        let existing = toml_edit::value(1);
        assert!(typed_toml_item_like(&existing, "abc").is_err());
    }

    #[test]
    fn save_p2pool_config_missing_file_fails() {
        let dir = tempfile::tempdir().unwrap();
        let valid = dir.path().join("valid.toml");
        write_valid_p2pool_toml(&valid);
        let cfg = P2PoolConfig::load(valid.to_str().unwrap()).unwrap();

        let missing = dir.path().join("missing.toml");
        let result = save_p2pool_config(&missing, &cfg);
        assert!(result.is_err());
    }

    #[test]
    fn save_p2pool_config_invalid_toml_fails() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("bad.toml");
        std::fs::write(&file, "not valid toml = = =").unwrap();

        let valid = dir.path().join("valid.toml");
        write_valid_p2pool_toml(&valid);
        let cfg = P2PoolConfig::load(valid.to_str().unwrap()).unwrap();

        let result = save_p2pool_config(&file, &cfg);
        assert!(result.is_err());
    }

    #[test]
    fn file_selected_p2pool_invalid_hostname_sets_warning() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p2pool.toml");
        write_empty_hostname_toml(&file);

        let mut app = App::new();
        app.explorer_trigger = Some(ExplorerTrigger::P2PoolConfig);

        run(AppAction::FileSelected(file), &mut app);

        assert!(app.p2pool_config_view.warning_message.is_some());
        assert!(app.p2pool_conf_path.is_none());
        assert!(app.p2pool_config.is_none());
    }

    #[test]
    fn file_selected_p2pool_parse_failure_sets_warning() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("bad.toml");
        std::fs::write(&file, "invalid === toml").unwrap();

        let mut app = App::new();
        app.explorer_trigger = Some(ExplorerTrigger::P2PoolConfig);

        run(AppAction::FileSelected(file), &mut app);

        assert!(app.p2pool_config_view.warning_message.is_some());
        assert!(app.p2pool_conf_path.is_none());
    }

    #[test]
    fn bootstrap_from_settings_invalid_p2pool_keeps_none() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("bad.toml");
        std::fs::write(&file, "invalid === toml").unwrap();

        let mut app = App::new();
        app.settings.p2pool_conf_path = Some(file);

        bootstrap_from_settings(&mut app);

        assert!(app.p2pool_conf_path.is_none());
        assert!(app.p2pool_config.is_none());
    }
}

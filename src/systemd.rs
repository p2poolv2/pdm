// SPDX-FileCopyrightText: 2024 PDM Authors
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use anyhow::{Context, Result};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

const SERVICE_PREFIX: &str = "p2poolv2@";

pub fn user_p2pool_config_dir() -> Option<PathBuf> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;

    Some(config_home.join("p2poolv2"))
}

pub fn instance_from_config_path(path: &Path) -> Option<String> {
    let config_dir = user_p2pool_config_dir()?;
    instance_from_config_path_in_dir(path, &config_dir)
}

fn instance_from_config_path_in_dir(path: &Path, config_dir: &Path) -> Option<String> {
    if path.parent()? != config_dir {
        return None;
    }

    let filename = path.file_name()?.to_str()?;
    let instance = filename.strip_prefix("config-")?.strip_suffix(".toml")?;

    if instance.is_empty()
        || !instance.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
    {
        return None;
    }

    Some(instance.to_string())
}

fn service_name(instance: &str) -> String {
    format!("{SERVICE_PREFIX}{instance}")
}

/// A state-changing systemd action that can be applied to a P2Poolv2 service instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

impl ServiceAction {
    fn systemctl_action(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }

    /// Human-readable name for use in UI messages.
    pub fn label(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::Stop => "Stop",
            Self::Restart => "Restart",
        }
    }
}

pub struct P2PoolV2Service;

impl P2PoolV2Service {
    pub fn is_running(instance: &str) -> Result<bool> {
        let service = validated_service_name(instance)?;
        let output = Command::new("systemctl")
            .args(["--user", "is-active", &service])
            .output()
            .context("failed to execute systemctl")?;

        Ok(output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "active")
    }

    pub fn run(action: ServiceAction, instance: &str) -> Result<()> {
        let action = action.systemctl_action();
        let service = validated_service_name(instance)?;
        let output = Command::new("systemctl")
            .args(["--user", action, &service])
            .output()
            .with_context(|| format!("failed to execute systemctl {action}"))?;

        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!(
                "systemctl --user {action} {service} failed: {}",
                stderr.trim()
            );
        }
    }
}

fn validated_service_name(instance: &str) -> Result<String> {
    if instance.is_empty()
        || !instance.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
    {
        anyhow::bail!("invalid P2Poolv2 service instance: {instance}");
    }

    Ok(service_name(instance))
}

const PROMETHEUS_UNIT: &str = "pdm-prometheus.service";
const GRAFANA_UNIT: &str = "pdm-grafana.service";
const PROMETHEUS_UNIT_CONTENT: &str = r#"# Managed by PDM. Changes may be updated by PDM.
[Unit]
Description=PDM Prometheus metrics service
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=300
StartLimitBurst=5

[Service]
Type=simple
StateDirectory=pdm/prometheus
StateDirectoryMode=0750
ExecStart=prometheus --config.file="@PDM_CONFIG_DIR@/monitoring/prometheus.yml" --storage.tsdb.path=%S/pdm/prometheus --web.listen-address=127.0.0.1:9090
Restart=on-failure
RestartSec=5s
StandardOutput=journal
StandardError=journal
SyslogIdentifier=pdm-prometheus
NoNewPrivileges=true
PrivateTmp=true
PrivateDevices=true
ProtectSystem=strict
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictNamespaces=true
RestrictSUIDSGID=true
ReadWritePaths=%S/pdm/prometheus

[Install]
WantedBy=default.target
"#;
const GRAFANA_UNIT_CONTENT: &str = r#"# Managed by PDM. Changes may be updated by PDM.
[Unit]
Description=PDM Grafana dashboards
Wants=pdm-prometheus.service
After=pdm-prometheus.service
StartLimitIntervalSec=300
StartLimitBurst=5

[Service]
Type=simple
StateDirectory=pdm/grafana
StateDirectoryMode=0750
Environment="GF_PATHS_CONFIG=@GRAFANA_CONFIG@"
Environment=GF_PATHS_DATA=%S/pdm/grafana
Environment=GF_PATHS_LOGS=%S/pdm/grafana/logs
Environment=GF_PATHS_PLUGINS=%S/pdm/grafana/plugins
Environment=GF_PLUGINS_PREINSTALL_AUTO_UPDATE=false
Environment=GF_SERVER_HTTP_ADDR=127.0.0.1
Environment=GF_SERVER_HTTP_PORT=3000
Environment="GF_PATHS_PROVISIONING=@PDM_CONFIG_DIR@/monitoring/grafana/provisioning"
Environment="GF_DASHBOARDS_DEFAULT_HOME_DASHBOARD_PATH=@PDM_CONFIG_DIR@/monitoring/grafana/dashboards/pool.json"
EnvironmentFile=@PDM_CONFIG_DIR_PATH@/monitoring/grafana/admin.env
Environment=GF_USERS_ALLOW_SIGN_UP=false
Environment=GF_AUTH_ANONYMOUS_ENABLED=false
# @GRAFANA_HOME_DIRECTIVES@
ExecStart=grafana server
Restart=on-failure
RestartSec=5s
StandardOutput=journal
StandardError=journal
SyslogIdentifier=pdm-grafana
NoNewPrivileges=true
PrivateTmp=true
PrivateDevices=true
ProtectSystem=strict
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictNamespaces=true
RestrictSUIDSGID=true
ReadWritePaths=%S/pdm/grafana

[Install]
WantedBy=default.target
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitoringService {
    Prometheus,
    Grafana,
}

impl MonitoringService {
    fn unit(self) -> &'static str {
        match self {
            Self::Prometheus => PROMETHEUS_UNIT,
            Self::Grafana => GRAFANA_UNIT,
        }
    }
    fn content(self, config_dir: &Path, executables: &NativeExecutables) -> Result<String> {
        let template = match self {
            Self::Prometheus => PROMETHEUS_UNIT_CONTENT,
            Self::Grafana => GRAFANA_UNIT_CONTENT,
        };
        let config_path = config_dir
            .to_str()
            .context("PDM monitoring config path is not valid UTF-8 for systemd")?;
        let escaped_config_path = systemd_escape(config_path)?;
        let escaped_config_file_path = systemd_path(config_dir)?;
        let mut content = template
            .replace("@PDM_CONFIG_DIR@", &escaped_config_path)
            .replace("@PDM_CONFIG_DIR_PATH@", &escaped_config_file_path);
        match self {
            Self::Prometheus => {
                if let Some(executable) = executables.prometheus.as_deref() {
                    content = content.replace(
                        "ExecStart=prometheus ",
                        &format!("ExecStart={} ", systemd_quote(executable)?),
                    );
                }
            }
            Self::Grafana => {
                let home = executables
                    .grafana_home
                    .as_deref()
                    .unwrap_or_else(|| Path::new("/usr/share/grafana"));
                let config = home.join("conf/defaults.ini");
                let executable = executables
                    .grafana
                    .as_deref()
                    .map(systemd_quote)
                    .transpose()?
                    .unwrap_or_else(|| "grafana".to_string());
                let invocation = if executables
                    .grafana
                    .as_deref()
                    .and_then(Path::file_name)
                    .is_some_and(|name| name == "grafana-server")
                {
                    format!(
                        "ExecStart={executable} --config={} --homepath={}",
                        systemd_quote(&config)?,
                        systemd_quote(home)?
                    )
                } else {
                    format!(
                        "ExecStart={executable} server --config={} --homepath={}",
                        systemd_quote(&config)?,
                        systemd_quote(home)?
                    )
                };
                content = content
                    .replace(
                        "@GRAFANA_CONFIG@",
                        &systemd_escape(&config.to_string_lossy())?,
                    )
                    .replace(
                        "# @GRAFANA_HOME_DIRECTIVES@",
                        &format!("WorkingDirectory={}", systemd_path(home)?),
                    )
                    .replace("ExecStart=grafana server", &invocation);
            }
        }
        Ok(content)
    }
}

#[derive(Debug, Default)]
struct NativeExecutables {
    prometheus: Option<PathBuf>,
    grafana: Option<PathBuf>,
    grafana_home: Option<PathBuf>,
}
impl NativeExecutables {
    fn discover() -> Self {
        let prometheus = find_native_executable("prometheus");
        let grafana = find_first_native_executable(&["grafana-server", "grafana"]);
        let grafana_home = grafana
            .as_deref()
            .and_then(|path| resolve_grafana_home(path).ok().flatten());
        Self {
            prometheus,
            grafana,
            grafana_home,
        }
    }
}

pub struct MonitoringServices;
impl MonitoringServices {
    pub fn start(service: MonitoringService) -> Result<()> {
        Self::run("start", service)
    }
    pub fn stop(service: MonitoringService) -> Result<()> {
        Self::run("stop", service)
    }
    pub fn restart(service: MonitoringService) -> Result<()> {
        Self::run("restart", service)
    }
    pub fn status(service: MonitoringService) -> Result<String> {
        let output = Command::new("systemctl")
            .args([
                "--user",
                "show",
                service.unit(),
                "--property=ActiveState",
                "--value",
            ])
            .output()
            .context("failed to execute systemctl --user show")?;
        if !output.status.success() {
            anyhow::bail!(
                "systemctl --user show {} failed: {}",
                service.unit(),
                systemctl_failure_message(&output.stderr)
            );
        }
        let state = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if state.is_empty() {
            anyhow::bail!("systemctl returned an empty status for {}", service.unit());
        }
        Ok(state)
    }
    fn run(action: &str, service: MonitoringService) -> Result<()> {
        if action != "stop" {
            let binary = require_monitoring_executable(service, find_native_executable)?;
            if service == MonitoringService::Grafana {
                resolve_grafana_home(&binary)?.context("Grafana public/ and conf/defaults.ini assets were not found; install the complete Grafana package")?;
                let config_dir = crate::settings::config_dir()?;
                let state_base = std::env::var_os("XDG_STATE_HOME")
                    .map(PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("HOME")
                            .map(|home| PathBuf::from(home).join(".local/state"))
                    })
                    .context("cannot determine Grafana state directory")?;
                ensure_grafana_admin_credentials(&config_dir, &state_base.join("pdm/grafana"))?;
            }
        }
        if action != "stop" {
            Self::prepare_units()?;
        }
        let output = Command::new("systemctl")
            .args(["--user", action, service.unit()])
            .output()
            .with_context(|| format!("failed to execute systemctl --user {action}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "systemctl --user {action} {} failed: {}",
                service.unit(),
                systemctl_failure_message(&output.stderr)
            );
        }
        Ok(())
    }
    fn prepare_units() -> Result<()> {
        let config_home = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .context("cannot determine XDG config directory")?;
        let config_dir = crate::settings::config_dir()?;
        let unit_dir = config_home.join("systemd/user");
        std::fs::create_dir_all(&unit_dir)?;
        let executables = NativeExecutables::discover();
        for service in [MonitoringService::Prometheus, MonitoringService::Grafana] {
            let path = unit_dir.join(service.unit());
            let content = service.content(&config_dir, &executables)?;
            match std::fs::read_to_string(&path) {
                Ok(existing) if existing == content => {}
                Ok(existing) if existing.starts_with("# Managed by PDM.") => {
                    std::fs::write(&path, content)?
                }
                Ok(_) => anyhow::bail!(
                    "refusing to replace unit file not managed by PDM: {}",
                    path.display()
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::write(&path, content)?
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("cannot inspect unit {}", path.display()));
                }
            }
        }
        Self::reload_user_units()
    }
    fn reload_user_units() -> Result<()> {
        let output = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .output()
            .context("failed to execute systemctl --user daemon-reload")?;
        if !output.status.success() {
            anyhow::bail!(
                "systemctl --user daemon-reload failed: {}",
                systemctl_failure_message(&output.stderr)
            );
        }
        Ok(())
    }
}

fn systemctl_failure_message(stderr: &[u8]) -> String {
    let detail = String::from_utf8_lossy(stderr).trim().to_owned();
    if detail.contains("Failed to connect to bus") && detail.contains("No such file or directory") {
        format!(
            "systemd user session is unavailable; run PDM from a logged-in session with a user bus ({detail})"
        )
    } else {
        detail
    }
}

fn require_monitoring_executable(
    service: MonitoringService,
    mut find: impl FnMut(&str) -> Option<PathBuf>,
) -> Result<PathBuf> {
    let (names, error_message): (&[&str], &str) = match service {
        MonitoringService::Prometheus => (
            &["prometheus"],
            "prometheus executable was not found in PATH or standard executable directories; install it before starting the PDM service",
        ),
        MonitoringService::Grafana => (
            &["grafana-server", "grafana"],
            "grafana-server or grafana executable was not found in PATH or standard executable directories; install it before starting the PDM service",
        ),
    };
    names
        .iter()
        .find_map(|name| find(name))
        .with_context(|| error_message)
}

fn find_native_executable(executable: &str) -> Option<PathBuf> {
    let mut dirs =
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect::<Vec<_>>();
    dirs.extend(
        [
            "/usr/local/bin",
            "/usr/bin",
            "/usr/local/sbin",
            "/usr/sbin",
            "/bin",
            "/sbin",
        ]
        .iter()
        .map(PathBuf::from),
    );
    dirs.into_iter()
        .map(|dir| dir.join(executable))
        .find(|path| is_executable_file(path))
}
fn find_first_native_executable(executables: &[&str]) -> Option<PathBuf> {
    executables
        .iter()
        .find_map(|executable| find_native_executable(executable))
}
fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| {
        if !metadata.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            metadata.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            true
        }
    })
}
fn systemd_quote(path: &Path) -> Result<String> {
    let value = path
        .to_str()
        .context("path is not valid UTF-8 for systemd")?;
    Ok(format!("\"{}\"", systemd_escape(value)?))
}
fn systemd_escape(value: &str) -> Result<String> {
    if value.chars().any(char::is_control) {
        anyhow::bail!("path contains characters unsupported by systemd");
    }
    Ok(value
        .replace('%', "%%")
        .replace('\\', "\\\\")
        .replace('"', "\\\""))
}
fn systemd_path(path: &Path) -> Result<String> {
    let value = path
        .to_str()
        .context("systemd unit path is not valid UTF-8")?;
    Ok(systemd_escape(value)?.replace(' ', "\\x20"))
}
fn resolve_grafana_home(binary: &Path) -> Result<Option<PathBuf>> {
    let canonical = std::fs::canonicalize(binary).unwrap_or_else(|_| binary.to_path_buf());
    let Some(bin_dir) = canonical.parent() else {
        return Ok(None);
    };
    if bin_dir.file_name().is_some_and(|name| name == "bin") {
        if let Some(root) = bin_dir.parent() {
            if root.join("public").is_dir() && root.join("conf/defaults.ini").is_file() {
                return Ok(Some(root.to_path_buf()));
            }
            if ![
                "/usr/bin",
                "/usr/sbin",
                "/usr/local/bin",
                "/usr/local/sbin",
                "/bin",
                "/sbin",
            ]
            .iter()
            .any(|standard| bin_dir == Path::new(standard))
            {
                anyhow::bail!(
                    "Grafana tarball installation is missing public/ or conf/defaults.ini assets beside {}",
                    binary.display()
                );
            }
        }
    }
    let package_home = Path::new("/usr/share/grafana");
    if package_home.join("public").is_dir() && package_home.join("conf/defaults.ini").is_file() {
        return Ok(Some(package_home.to_path_buf()));
    }
    Ok(None)
}
fn ensure_grafana_admin_credentials(config_dir: &Path, state_dir: &Path) -> Result<PathBuf> {
    let dir = config_dir.join("monitoring/grafana");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("admin.env");
    match std::fs::read_to_string(&path) {
        Ok(contents) => {
            validate_grafana_admin_credentials(&contents, &path)?;
            return Ok(path);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot read Grafana credentials {}", path.display()));
        }
    }
    if state_dir.join("data/grafana.db").is_file() || state_dir.join("grafana.db").is_file() {
        anyhow::bail!(
            "Grafana admin.env credentials are missing while an existing database is present; restore credentials or reset the Grafana admin password"
        );
    }
    let mut random =
        File::open("/dev/urandom").context("cannot open operating system random source")?;
    let mut bytes = [0u8; 32];
    random.read_exact(&mut bytes)?;
    let password = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let contents = format!("GF_SECURITY_ADMIN_PASSWORD={password}\n");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
    }
    let mut file = match options.open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let contents = std::fs::read_to_string(&path)?;
            validate_grafana_admin_credentials(&contents, &path)?;
            return Ok(path);
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot create Grafana credentials {}", path.display()));
        }
    };
    if let Err(error) = file.write_all(contents.as_bytes()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(error).context("cannot write Grafana credentials");
    }
    Ok(path)
}
fn validate_grafana_admin_credentials(contents: &str, path: &Path) -> Result<()> {
    let password = contents
        .strip_prefix("GF_SECURITY_ADMIN_PASSWORD=")
        .and_then(|value| value.strip_suffix('\n'))
        .context("Grafana admin credentials file has an unsupported format")?;
    if password.len() != 64 || !password.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        anyhow::bail!(
            "Grafana admin credentials file {} is invalid",
            path.display()
        );
    }
    #[cfg(unix)]
    {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;
    use std::fs;
    use tempfile::TempDir;

    #[cfg(unix)]
    fn fake_systemctl(
        fail_actions: bool,
        active: bool,
    ) -> (TempDir, Option<std::ffi::OsString>, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("systemctl");
        let args_file = dir.path().join("args");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nif [ \"$2\" = \"is-active\" ]; then\n  {}\nelse\n  {}\nfi\n",
                args_file.display(),
                if active {
                    "echo active; exit 0"
                } else {
                    "echo inactive; exit 3"
                },
                if fail_actions {
                    "echo permission denied >&2; exit 1"
                } else {
                    "exit 0"
                }
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let old_path = std::env::var_os("PATH");
        let path = match old_path.as_ref() {
            Some(old_path) => format!("{}:{}", dir.path().display(), old_path.to_string_lossy()),
            None => dir.path().display().to_string(),
        };
        unsafe { std::env::set_var("PATH", path) };
        (dir, old_path, args_file)
    }

    #[cfg(unix)]
    fn restore_path(old_path: Option<std::ffi::OsString>) {
        unsafe {
            match old_path {
                Some(path) => std::env::set_var("PATH", path),
                None => std::env::remove_var("PATH"),
            }
        }
    }

    #[cfg(unix)]
    fn fake_monitoring_systemctl(
        failure: Option<&str>,
    ) -> (
        TempDir,
        Option<std::ffi::OsString>,
        Option<std::ffi::OsString>,
        Option<std::ffi::OsString>,
        Option<std::ffi::OsString>,
        PathBuf,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("systemctl");
        let calls = dir.path().join("calls");
        let stamp = dir.path().join("reload-attempted");
        let prometheus = dir.path().join("prometheus");
        fs::write(&prometheus, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&prometheus, fs::Permissions::from_mode(0o755)).unwrap();
        let grafana_home = dir.path().join("grafana-install");
        let grafana_bin = grafana_home.join("bin");
        fs::create_dir_all(&grafana_bin).unwrap();
        fs::create_dir_all(grafana_home.join("public")).unwrap();
        fs::create_dir_all(grafana_home.join("conf")).unwrap();
        fs::write(grafana_home.join("conf/defaults.ini"), "[paths]\n").unwrap();
        let grafana = grafana_bin.join("grafana");
        fs::write(&grafana, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&grafana, fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&grafana, dir.path().join("grafana")).unwrap();
        let failure = failure.unwrap_or("");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$2\" = \"show\" ]; then echo \"${{PDM_FAKE_STATE:-active}}\"; exit 0; fi\nif [ \"{failure}\" = \"reload-once\" ] && [ \"$2\" = \"daemon-reload\" ] && [ ! -f '{}' ]; then touch '{}'; echo transient reload error >&2; exit 1; fi\nif [ \"{failure}\" != \"\" ] && [ \"{failure}\" != \"reload-once\" ] && [ \"$2\" != \"daemon-reload\" ]; then echo \"{failure}\" >&2; exit 1; fi\nexit 0\n",
                calls.display(),
                stamp.display(),
                stamp.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let old_path = std::env::var_os("PATH");
        let old_config = std::env::var_os("XDG_CONFIG_HOME");
        let old_state = std::env::var_os("XDG_STATE_HOME");
        let old_pdm_config = std::env::var_os("PDM_CONFIG_DIR");
        let path = match old_path.as_ref() {
            Some(old) => format!("{}:{}", dir.path().display(), old.to_string_lossy()),
            None => dir.path().display().to_string(),
        };
        unsafe {
            std::env::set_var("PATH", path);
            std::env::set_var("XDG_CONFIG_HOME", dir.path().join("config-home"));
            std::env::set_var("XDG_STATE_HOME", dir.path().join("state"));
            std::env::set_var("PDM_CONFIG_DIR", dir.path().join("pdm-config"));
        }
        (dir, old_path, old_config, old_state, old_pdm_config, calls)
    }

    #[cfg(unix)]
    fn restore_monitoring_env(
        path: Option<std::ffi::OsString>,
        config: Option<std::ffi::OsString>,
        state: Option<std::ffi::OsString>,
        pdm_config: Option<std::ffi::OsString>,
    ) {
        unsafe {
            match path {
                Some(value) => std::env::set_var("PATH", value),
                None => std::env::remove_var("PATH"),
            }
            match config {
                Some(value) => std::env::set_var("XDG_CONFIG_HOME", value),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
            match state {
                Some(value) => std::env::set_var("XDG_STATE_HOME", value),
                None => std::env::remove_var("XDG_STATE_HOME"),
            }
            match pdm_config {
                Some(value) => std::env::set_var("PDM_CONFIG_DIR", value),
                None => std::env::remove_var("PDM_CONFIG_DIR"),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn service_actions_succeed_and_active_service_is_running() -> Result<()> {
        let (_dir, old_path, args_file) = fake_systemctl(false, true);

        let result = (|| {
            P2PoolV2Service::run(ServiceAction::Start, "signet")?;
            P2PoolV2Service::run(ServiceAction::Stop, "signet")?;
            P2PoolV2Service::run(ServiceAction::Restart, "signet")?;
            assert!(P2PoolV2Service::is_running("signet")?);
            assert_eq!(
                fs::read_to_string(args_file)?,
                "--user\nis-active\np2poolv2@signet\n"
            );
            Ok::<_, anyhow::Error>(())
        })();

        restore_path(old_path);
        result
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn service_actions_report_systemctl_failures() {
        let (_dir, old_path, _args_file) = fake_systemctl(true, false);

        let start_error = P2PoolV2Service::run(ServiceAction::Start, "signet")
            .unwrap_err()
            .to_string();
        let stop_error = P2PoolV2Service::run(ServiceAction::Stop, "signet")
            .unwrap_err()
            .to_string();
        let restart_error = P2PoolV2Service::run(ServiceAction::Restart, "signet")
            .unwrap_err()
            .to_string();
        let running = P2PoolV2Service::is_running("signet").unwrap();

        restore_path(old_path);

        assert!(start_error.contains("start p2poolv2@signet failed: permission denied"));
        assert!(stop_error.contains("stop p2poolv2@signet failed: permission denied"));
        assert!(restart_error.contains("restart p2poolv2@signet failed: permission denied"));
        assert!(!running);
    }

    #[test]
    fn instance_validation_accepts_safe_names() {
        for instance in [
            "signet", "main", "testnet4", "regtest", "foo-bar", "foo_bar",
        ] {
            assert!(validated_service_name(instance).is_ok(), "{instance}");
        }
    }

    #[test]
    fn instance_validation_rejects_unsafe_names() {
        for instance in ["foo/bar", "foo bar", "foo@bar", "../foo", ""] {
            assert!(validated_service_name(instance).is_err(), "{instance}");
        }
    }

    #[test]
    fn config_path_derives_instance_only_in_config_directory() {
        let config_dir = PathBuf::from("/home/user/.config/p2poolv2");

        assert_eq!(
            instance_from_config_path_in_dir(&config_dir.join("config-signet.toml"), &config_dir),
            Some("signet".to_string())
        );
        assert_eq!(
            instance_from_config_path_in_dir(&config_dir.join("config-main.toml"), &config_dir),
            Some("main".to_string())
        );

        for path in [
            "/etc/p2poolv2/config-signet.toml",
            "/home/user/p2pool/config-signet.toml",
            "/home/user/p2pool/config.toml",
            "/home/user/.config/p2poolv2/config.toml",
        ] {
            assert_eq!(
                instance_from_config_path_in_dir(Path::new(path), &config_dir),
                None
            );
        }
    }

    #[test]
    #[ignore = "requires a user systemd session and an installed p2poolv2@.service"]
    fn start_and_stop_service() -> Result<()> {
        assert!(!P2PoolV2Service::is_running("signet")?);

        P2PoolV2Service::run(ServiceAction::Start, "signet")?;
        let running = P2PoolV2Service::is_running("signet");
        let stop_result = P2PoolV2Service::run(ServiceAction::Stop, "signet");

        assert!(running?);
        stop_result?;
        assert!(!P2PoolV2Service::is_running("signet")?);

        Ok(())
    }

    #[test]
    fn monitoring_templates_generate_grafana_install_arguments() -> Result<()> {
        let root = PathBuf::from("/opt/grafana");
        let content = MonitoringService::Grafana.content(
            Path::new("/home/user/.config/pdm"),
            &NativeExecutables {
                grafana: Some(root.join("bin/grafana")),
                grafana_home: Some(root.clone()),
                prometheus: None,
            },
        )?;
        assert!(content.contains(&format!("WorkingDirectory={}", root.display())));
        assert!(content.contains(&format!(
            "--config={}",
            systemd_quote(&root.join("conf/defaults.ini"))?
        )));
        assert!(content.contains(&format!("--homepath={}", systemd_quote(&root)?)));
        assert!(content.contains("Environment=GF_PLUGINS_PREINSTALL_AUTO_UPDATE=false"));
        assert!(content.contains("GF_SECURITY_ADMIN_PASSWORD") == false);
        assert!(!content.contains("/etc/grafana/grafana.ini"));
        Ok(())
    }

    #[test]
    fn systemd_path_escapes_spaces_percent_backslashes_and_quotes() -> Result<()> {
        assert_eq!(
            systemd_path(Path::new("/tmp/a b%\\c\"d"))?,
            "/tmp/a\\x20b%%\\\\c\\\"d"
        );
        Ok(())
    }

    #[test]
    fn grafana_credentials_are_persistent_and_private() -> Result<()> {
        let config = tempfile::tempdir()?;
        let state = tempfile::tempdir()?;
        let credentials = ensure_grafana_admin_credentials(config.path(), state.path())?;
        let original = std::fs::read_to_string(&credentials)?;
        assert!(original.starts_with("GF_SECURITY_ADMIN_PASSWORD="));
        ensure_grafana_admin_credentials(config.path(), state.path())?;
        assert_eq!(std::fs::read_to_string(&credentials)?, original);
        #[cfg(unix)]
        {
            assert_eq!(
                std::fs::metadata(credentials)?.permissions().mode() & 0o777,
                0o600
            );
        }
        Ok(())
    }

    #[test]
    fn grafana_credentials_missing_with_database_returns_actionable_error() -> Result<()> {
        let config = tempfile::tempdir()?;
        let state = tempfile::tempdir()?;
        std::fs::write(state.path().join("grafana.db"), "db")?;
        let error = ensure_grafana_admin_credentials(config.path(), state.path()).unwrap_err();
        assert!(error.to_string().contains("existing database"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn monitoring_services_install_units_reload_and_run_actions() -> Result<()> {
        let (_dir, old_path, old_config, old_state, old_pdm_config, calls) =
            fake_monitoring_systemctl(None);
        MonitoringServices::start(MonitoringService::Prometheus)?;
        MonitoringServices::stop(MonitoringService::Prometheus)?;
        MonitoringServices::restart(MonitoringService::Prometheus)?;
        MonitoringServices::start(MonitoringService::Grafana)?;
        MonitoringServices::stop(MonitoringService::Grafana)?;
        MonitoringServices::restart(MonitoringService::Grafana)?;

        let unit_dir =
            PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("systemd/user");
        assert!(unit_dir.join(PROMETHEUS_UNIT).is_file());
        assert!(unit_dir.join(GRAFANA_UNIT).is_file());
        let prometheus = fs::read_to_string(unit_dir.join(PROMETHEUS_UNIT))?;
        let grafana = fs::read_to_string(unit_dir.join(GRAFANA_UNIT))?;
        let config_dir = crate::settings::config_dir()?;
        assert!(prometheus.contains(&format!(
            "--config.file=\"{}/monitoring/prometheus.yml\"",
            config_dir.display()
        )));
        assert!(grafana.contains("Wants=pdm-prometheus.service"));
        assert!(grafana.contains("After=pdm-prometheus.service"));
        assert!(grafana.contains("--config="));
        assert!(grafana.contains("--homepath="));
        assert!(config_dir.join("monitoring/grafana/admin.env").is_file());
        assert_eq!(
            fs::read_to_string(calls)?.lines().collect::<Vec<_>>(),
            [
                "--user daemon-reload",
                "--user start pdm-prometheus.service",
                "--user stop pdm-prometheus.service",
                "--user daemon-reload",
                "--user restart pdm-prometheus.service",
                "--user daemon-reload",
                "--user start pdm-grafana.service",
                "--user stop pdm-grafana.service",
                "--user daemon-reload",
                "--user restart pdm-grafana.service",
            ]
        );
        restore_monitoring_env(old_path, old_config, old_state, old_pdm_config);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn monitoring_services_report_active_and_inactive_status() -> Result<()> {
        let (dir, old_path, old_config, old_state, old_pdm_config, calls) =
            fake_monitoring_systemctl(None);
        assert_eq!(
            MonitoringServices::status(MonitoringService::Prometheus)?,
            "active"
        );
        let script = dir.path().join("systemctl");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$2\" = \"show\" ]; then echo inactive; exit 0; fi\nexit 0\n",
                calls.display()
            ),
        )?;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
        assert_eq!(
            MonitoringServices::status(MonitoringService::Grafana)?,
            "inactive"
        );
        assert_eq!(
            fs::read_to_string(calls)?.lines().collect::<Vec<_>>(),
            [
                "--user show pdm-prometheus.service --property=ActiveState --value",
                "--user show pdm-grafana.service --property=ActiveState --value",
            ]
        );
        restore_monitoring_env(old_path, old_config, old_state, old_pdm_config);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn monitoring_services_report_status_query_errors() -> Result<()> {
        let (dir, old_path, old_config, old_state, old_pdm_config, _calls) =
            fake_monitoring_systemctl(None);
        let script = dir.path().join("systemctl");
        fs::write(
            &script,
            "#!/bin/sh\nif [ \"$2\" = \"show\" ]; then echo 'unit unavailable' >&2; exit 1; fi\nexit 0\n",
        )?;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
        let error = MonitoringServices::status(MonitoringService::Grafana).unwrap_err();
        restore_monitoring_env(old_path, old_config, old_state, old_pdm_config);
        assert!(error.to_string().contains("unit unavailable"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn monitoring_status_explains_missing_user_bus() {
        let (dir, old_path, old_config, old_state, old_pdm_config, _calls) =
            fake_monitoring_systemctl(None);
        let script = dir.path().join("systemctl");
        fs::write(
            &script,
            "#!/bin/sh\necho 'Failed to connect to bus: No such file or directory' >&2\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let error = MonitoringServices::status(MonitoringService::Grafana).unwrap_err();
        restore_monitoring_env(old_path, old_config, old_state, old_pdm_config);
        assert!(
            error
                .to_string()
                .contains("systemd user session is unavailable")
        );
        assert!(
            error
                .to_string()
                .contains("logged-in session with a user bus")
        );
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn monitoring_services_report_systemctl_failures_and_retry_reload() -> Result<()> {
        let (_dir, old_path, old_config, old_state, old_pdm_config, _calls) =
            fake_monitoring_systemctl(Some("permission denied"));
        let error = MonitoringServices::start(MonitoringService::Prometheus).unwrap_err();
        assert!(error.to_string().contains("permission denied"));
        restore_monitoring_env(old_path, old_config, old_state, old_pdm_config);

        let (_dir, old_path, old_config, old_state, old_pdm_config, calls) =
            fake_monitoring_systemctl(Some("reload-once"));
        let first_error = MonitoringServices::start(MonitoringService::Prometheus).unwrap_err();
        assert!(first_error.to_string().contains("daemon-reload failed"));
        MonitoringServices::start(MonitoringService::Prometheus)?;
        assert_eq!(
            fs::read_to_string(calls)?.lines().collect::<Vec<_>>(),
            [
                "--user daemon-reload",
                "--user daemon-reload",
                "--user start pdm-prometheus.service"
            ]
        );
        restore_monitoring_env(old_path, old_config, old_state, old_pdm_config);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn monitoring_services_refuse_to_replace_unmanaged_unit() {
        let (_dir, old_path, old_config, old_state, old_pdm_config, _calls) =
            fake_monitoring_systemctl(None);
        let unit_dir =
            PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("systemd/user");
        fs::create_dir_all(&unit_dir).unwrap();
        fs::write(unit_dir.join(PROMETHEUS_UNIT), "# user-owned\n").unwrap();
        let error = MonitoringServices::start(MonitoringService::Prometheus).unwrap_err();
        restore_monitoring_env(old_path, old_config, old_state, old_pdm_config);
        assert!(error.to_string().contains("refusing to replace unit file"));
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn grafana_server_discovery_and_execstart_use_server_mode() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().join("grafana");
        fs::create_dir_all(home.join("bin"))?;
        fs::create_dir_all(home.join("public"))?;
        fs::create_dir_all(home.join("conf"))?;
        fs::write(home.join("conf/defaults.ini"), "[paths]\n")?;
        let binary = home.join("bin/grafana-server");
        fs::write(&binary, "#!/bin/sh\nexit 0\n")?;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
        let old_path = std::env::var_os("PATH");
        unsafe { std::env::set_var("PATH", dir.path()) };
        std::os::unix::fs::symlink(&binary, dir.path().join("grafana-server"))?;
        assert_eq!(
            find_native_executable("grafana-server"),
            Some(dir.path().join("grafana-server"))
        );
        let content = MonitoringService::Grafana.content(
            Path::new("/home/user/.config/pdm"),
            &NativeExecutables {
                grafana: Some(binary.clone()),
                grafana_home: Some(home.clone()),
                prometheus: None,
            },
        )?;
        assert!(content.contains(&format!("ExecStart={} --config=", systemd_quote(&binary)?)));
        assert!(!content.contains("grafana-server server"));
        unsafe {
            match old_path {
                Some(path) => std::env::set_var("PATH", path),
                None => std::env::remove_var("PATH"),
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn monitoring_start_reports_missing_executable() {
        let error =
            require_monitoring_executable(MonitoringService::Prometheus, |_| None).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("prometheus executable was not found")
        );
    }

    #[test]
    fn monitoring_templates_include_security_and_state_configuration() {
        assert!(PROMETHEUS_UNIT_CONTENT.contains("StateDirectory=pdm/prometheus"));
        assert!(PROMETHEUS_UNIT_CONTENT.contains("StateDirectoryMode=0750"));
        assert!(PROMETHEUS_UNIT_CONTENT.contains("--storage.tsdb.path=%S/pdm/prometheus"));
        assert!(PROMETHEUS_UNIT_CONTENT.contains("RestartSec=5s"));
        assert!(PROMETHEUS_UNIT_CONTENT.contains("StandardOutput=journal"));
        assert!(PROMETHEUS_UNIT_CONTENT.contains("StandardError=journal"));
        assert!(PROMETHEUS_UNIT_CONTENT.contains("ProtectSystem=strict"));
        assert!(PROMETHEUS_UNIT_CONTENT.contains("NoNewPrivileges=true"));
        assert!(GRAFANA_UNIT_CONTENT.contains("Wants=pdm-prometheus.service"));
        assert!(GRAFANA_UNIT_CONTENT.contains("After=pdm-prometheus.service"));
        assert!(GRAFANA_UNIT_CONTENT.contains("StateDirectory=pdm/grafana"));
        assert!(GRAFANA_UNIT_CONTENT.contains("GF_SERVER_HTTP_PORT=3000"));
        assert!(GRAFANA_UNIT_CONTENT.contains("GF_USERS_ALLOW_SIGN_UP=false"));
        assert!(GRAFANA_UNIT_CONTENT.contains("RestartSec=5s"));
        assert!(GRAFANA_UNIT_CONTENT.contains("StandardOutput=journal"));
        assert!(GRAFANA_UNIT_CONTENT.contains("ProtectSystem=strict"));
        assert!(GRAFANA_UNIT_CONTENT.contains("ReadWritePaths=%S/pdm/grafana"));
        assert!(!PROMETHEUS_UNIT_CONTENT.contains("[Install]\nWantedBy=multi-user.target"));
    }
}

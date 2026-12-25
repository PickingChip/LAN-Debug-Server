use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::config::{Config, JLINK_SERIAL_PORT_START, JLINK_SERVER_PORT_START, resolve_rtt_port};
use crate::jlink::JLinkManager;
use crate::rtt::RttManager;
use crate::serial::SerialManager;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PortEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt: Option<u16>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
}

pub type PortConfig = HashMap<String, PortEntry>;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ConnectedDevice {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rtt: Option<u16>,
    pub device: String,
    pub rtt_active: bool,
}

pub struct AppState {
    pub config: Config,
    pub ports: Mutex<PortConfig>,
    pub connected: Mutex<HashMap<String, ConnectedDevice>>,
    pub jlink: JLinkManager,
    pub serial: SerialManager,
    pub rtt: RttManager,
}

impl AppState {
    pub fn new(config: Config, ports: PortConfig) -> Arc<Self> {
        Arc::new(Self {
            jlink: JLinkManager::new(config.clone()),
            serial: SerialManager::new(),
            rtt: RttManager::new(config.clone()),
            config,
            ports: Mutex::new(ports),
            connected: Mutex::new(HashMap::new()),
        })
    }

    pub async fn save_ports(&self) -> anyhow::Result<()> {
        let ports = self.ports.lock().await;
        save_port_config(&self.config.port_json(), &ports)
    }

    pub async fn refresh_devices(&self) -> anyhow::Result<()> {
        let jlink_sns = match self.jlink.enumerate().await {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!("J-Link enumerate failed: {err:#}");
                Vec::new()
            }
        };
        let serial_ports = match self.serial.enumerate() {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!("serial enumerate failed: {err:#}");
                Vec::new()
            }
        };

        {
            let mut ports = self.ports.lock().await;
            fill_missing_rtt_ports(&mut ports);

            let mut live_servers = HashMap::new();
            for sn in &jlink_sns {
                let server = allocate_server_port(&mut ports, sn);
                let rtt = ports
                    .get(sn)
                    .and_then(|entry| entry.rtt)
                    .unwrap_or_else(|| resolve_rtt_port(server));
                live_servers.insert(sn.clone(), (server, rtt));
            }
            drop(ports);

            self.jlink.sync(&live_servers).await?;

            let mut ports = self.ports.lock().await;
            let mut live_serials = HashMap::new();
            for (sn, device_path) in serial_ports {
                let serial_port = allocate_serial_port(&mut ports, &sn);
                live_serials.insert(sn, (device_path, serial_port));
            }
            drop(ports);

            self.serial.sync(live_serials).await?;
        }

        self.rebuild_connected(&jlink_sns).await;
        self.save_ports().await?;
        Ok(())
    }

    async fn rebuild_connected(&self, jlink_sns: &[String]) {
        let ports = self.ports.lock().await;
        let serial_live = self.serial.live_ports().await;
        let rtt_active = self.rtt.active_map().await;
        let mut connected = HashMap::new();

        for sn in jlink_sns {
            let entry = ports.get(sn).cloned().unwrap_or_default();
            connected.insert(
                sn.clone(),
                ConnectedDevice {
                    server: entry.server,
                    serial: serial_live.get(sn).copied().or(entry.serial),
                    rtt: entry.rtt.or_else(|| entry.server.map(resolve_rtt_port)),
                    device: entry.device,
                    rtt_active: *rtt_active.get(sn).unwrap_or(&false),
                },
            );
        }

        for (sn, serial_port) in serial_live {
            connected
                .entry(sn.clone())
                .and_modify(|info| {
                    info.serial = Some(serial_port);
                    if info.server.is_none() {
                        info.server = ports.get(&sn).and_then(|entry| entry.server);
                    }
                })
                .or_insert_with(|| {
                    let entry = ports.get(&sn).cloned().unwrap_or_default();
                    ConnectedDevice {
                        server: entry.server,
                        serial: Some(serial_port),
                        rtt: entry.rtt,
                        device: entry.device,
                        rtt_active: *rtt_active.get(&sn).unwrap_or(&false),
                    }
                });
        }

        *self.connected.lock().await = connected;
    }

    pub async fn shutdown(&self) {
        self.rtt.stop_all().await;
        self.jlink.stop_all().await;
        self.serial.stop_all().await;
    }
}

pub fn load_port_config(path: &Path) -> anyhow::Result<PortConfig> {
    if !path.exists() {
        return Ok(PortConfig::new());
    }
    let text = fs::read_to_string(path)?;
    if text.trim().is_empty() {
        return Ok(PortConfig::new());
    }
    Ok(serde_json::from_str(&text)?)
}

pub fn save_port_config(path: &Path, ports: &PortConfig) -> anyhow::Result<()> {
    let text = serde_json::to_string(ports)?;
    fs::write(path, text)?;
    Ok(())
}

pub fn fill_missing_rtt_ports(ports: &mut PortConfig) {
    for entry in ports.values_mut() {
        if let Some(server) = entry.server {
            entry.rtt.get_or_insert_with(|| resolve_rtt_port(server));
        }
    }
}

pub fn allocate_server_port(ports: &mut PortConfig, sn: &str) -> u16 {
    if let Some(server) = ports.get(sn).and_then(|entry| entry.server) {
        let entry = ports.get_mut(sn).unwrap();
        entry.rtt.get_or_insert_with(|| resolve_rtt_port(server));
        return server;
    }

    let mut max_port = JLINK_SERVER_PORT_START;
    for entry in ports.values() {
        if let Some(server) = entry.server
            && server > max_port
        {
            max_port = server;
        }
    }
    let port = max_port + 1;
    let entry = ports.entry(sn.to_string()).or_default();
    entry.server = Some(port);
    if entry.serial.is_none() {
        entry.serial = Some(JLINK_SERIAL_PORT_START + (port - JLINK_SERVER_PORT_START));
    }
    entry.rtt = Some(resolve_rtt_port(port));
    port
}

pub fn allocate_serial_port(ports: &mut PortConfig, sn: &str) -> u16 {
    if let Some(serial) = ports.get(sn).and_then(|entry| entry.serial) {
        return serial;
    }

    let mut max_port = JLINK_SERIAL_PORT_START;
    for entry in ports.values() {
        if let Some(serial) = entry.serial
            && serial > max_port
        {
            max_port = serial;
        }
    }
    let port = max_port + 1;
    ports.entry(sn.to_string()).or_default().serial = Some(port);
    port
}

pub fn valid_log_sn(sn: &str) -> bool {
    !sn.is_empty() && sn.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn sample_ports() -> PortConfig {
        let mut ports = PortConfig::new();
        ports.insert(
            "111".into(),
            PortEntry {
                server: Some(19012),
                serial: Some(19112),
                rtt: Some(19022),
                device: "STM32F103RC".into(),
            },
        );
        ports.insert(
            "222".into(),
            PortEntry {
                server: Some(19011),
                serial: None,
                rtt: None,
                device: String::new(),
            },
        );
        ports
    }

    #[test]
    fn reuse_existing_server_port() {
        let mut ports = sample_ports();
        assert_eq!(allocate_server_port(&mut ports, "111"), 19012);
        assert_eq!(ports["111"].serial, Some(19112));
    }

    #[test]
    fn new_sn_gets_max_server_plus_one() {
        let mut ports = sample_ports();
        assert_eq!(allocate_server_port(&mut ports, "333"), 19013);
        assert_eq!(ports["333"].serial, Some(19113));
        assert_eq!(ports["333"].rtt, Some(19023));
    }

    #[test]
    fn missing_rtt_and_serial_are_filled() {
        let mut ports = sample_ports();
        fill_missing_rtt_ports(&mut ports);
        assert_eq!(ports["222"].rtt, Some(19021));
        assert_eq!(allocate_serial_port(&mut ports, "222"), 19113);
        assert_eq!(ports["222"].serial, Some(19113));
    }

    #[test]
    fn reuse_existing_serial_port() {
        let mut ports = sample_ports();
        assert_eq!(allocate_serial_port(&mut ports, "111"), 19112);
    }

    #[test]
    fn port_json_roundtrip() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("lan-debug-port-{nanos}.json"));
        let ports = sample_ports();
        save_port_config(&path, &ports).unwrap();
        let loaded = load_port_config(&path).unwrap();
        assert_eq!(loaded["111"].device, "STM32F103RC");
        assert_eq!(loaded["222"].server, Some(19011));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn log_sn_validation() {
        assert!(valid_log_sn("123456"));
        assert!(valid_log_sn("SN_01"));
        assert!(!valid_log_sn(""));
        assert!(!valid_log_sn("../etc"));
        assert!(!valid_log_sn("12-34"));
    }
}

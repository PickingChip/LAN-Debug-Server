use std::collections::{HashMap, HashSet};
use std::time::Duration;

use regex::Regex;
use serialport::{SerialPortType, UsbPortInfo};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_serial::SerialPortBuilderExt;

use crate::config::SERIAL_BAUDRATE;

pub fn parse_serial_sn(hwid: &str) -> Option<String> {
    let re = Regex::new(r"SER=(\d+)").expect("serial regex");
    let caps = re.captures(hwid)?;
    let value: u64 = caps[1].parse().ok()?;
    Some(value.to_string())
}

pub fn usb_hwid(info: &UsbPortInfo) -> String {
    let serial = info.serial_number.clone().unwrap_or_default();
    format!(
        "USB VID:PID={:04X}:{:04X} SER={} ",
        info.vid, info.pid, serial
    )
}

#[derive(Clone)]
struct SerialTarget {
    device: String,
    port: u16,
}

struct SerialBridge {
    target: SerialTarget,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

pub struct SerialManager {
    bridges: Mutex<HashMap<String, SerialBridge>>,
}

impl Default for SerialManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SerialManager {
    pub fn new() -> Self {
        Self {
            bridges: Mutex::new(HashMap::new()),
        }
    }

    pub fn enumerate(&self) -> anyhow::Result<Vec<(String, String)>> {
        let ports = serialport::available_ports()?;
        let mut found = Vec::new();
        for port in ports {
            let SerialPortType::UsbPort(info) = port.port_type else {
                continue;
            };
            let hwid = usb_hwid(&info);
            if let Some(sn) = parse_serial_sn(&hwid) {
                found.push((sn, port.port_name));
            }
        }
        Ok(found)
    }

    pub async fn live_ports(&self) -> HashMap<String, u16> {
        self.bridges
            .lock()
            .await
            .iter()
            .map(|(sn, bridge)| (sn.clone(), bridge.target.port))
            .collect()
    }

    pub async fn sync(&self, live: HashMap<String, (String, u16)>) -> anyhow::Result<()> {
        let mut bridges = self.bridges.lock().await;
        let live_sns: HashSet<_> = live.keys().cloned().collect();
        let stale: Vec<String> = bridges
            .keys()
            .filter(|sn| !live_sns.contains(*sn))
            .cloned()
            .collect();
        for sn in stale {
            if let Some(bridge) = bridges.remove(&sn) {
                stop_bridge(bridge).await;
            }
        }

        for (sn, (device, port)) in live {
            let restart = match bridges.get(&sn) {
                Some(bridge) => bridge.target.device != device || bridge.target.port != port,
                None => true,
            };
            if restart {
                if let Some(old) = bridges.remove(&sn) {
                    stop_bridge(old).await;
                }
                let bridge = start_bridge(sn.clone(), device, port).await?;
                bridges.insert(sn, bridge);
            }
        }
        Ok(())
    }

    pub async fn stop_all(&self) {
        let mut bridges = self.bridges.lock().await;
        for (_, bridge) in bridges.drain() {
            stop_bridge(bridge).await;
        }
    }
}

async fn start_bridge(sn: String, device: String, port: u16) -> anyhow::Result<SerialBridge> {
    let listener = TcpListener::bind(("0.0.0.0", port)).await?;
    let (shutdown, shutdown_rx) = watch::channel(false);
    let target = SerialTarget {
        device: device.clone(),
        port,
    };
    let task = tokio::spawn(run_bridge(sn, device, listener, shutdown_rx));
    Ok(SerialBridge {
        target,
        shutdown,
        task,
    })
}

async fn stop_bridge(bridge: SerialBridge) {
    let _ = bridge.shutdown.send(true);
    let _ = timeout(Duration::from_secs(2), bridge.task).await;
}

async fn run_bridge(
    sn: String,
    device: String,
    listener: TcpListener,
    mut shutdown: watch::Receiver<bool>,
) {
    tracing::info!("JLink SN: {sn}, serial bridge listening");
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, addr)) => {
                        tracing::info!("serial {sn} accepted {addr}");
                        if let Err(err) = serve_client(&device, stream, shutdown.clone()).await {
                            tracing::warn!("serial {sn} client ended: {err:#}");
                        }
                    }
                    Err(err) => {
                        tracing::warn!("serial {sn} accept failed: {err}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        }
    }
}

async fn serve_client(
    device: &str,
    stream: TcpStream,
    mut shutdown: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let serial = tokio_serial::new(device, SERIAL_BAUDRATE)
        .timeout(Duration::from_secs(1))
        .open_native_async()?;
    let (mut tcp_read, mut tcp_write) = stream.into_split();
    let (mut serial_read, mut serial_write) = tokio::io::split(serial);

    let mut shutdown_tx = shutdown.clone();
    let tx = tokio::spawn(async move {
        let mut buf = [0u8; 1024];
        loop {
            tokio::select! {
                _ = shutdown_tx.changed() => {
                    if *shutdown_tx.borrow() { break; }
                }
                read = tcp_read.read(&mut buf) => {
                    match read {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if serial_write.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        }
    });

    let mut pending = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
            }
            read = serial_read.read(&mut buf) => {
                match read {
                    Ok(0) => break,
                    Ok(n) => {
                        pending.extend_from_slice(&buf[..n]);
                        while let Some(pos) = pending.iter().position(|b| *b == b'\n') {
                            let mut line: Vec<u8> = pending.drain(..=pos).collect();
                            if tcp_write.write_all(&line).await.is_err() {
                                tx.abort();
                                return Ok(());
                            }
                            line.clear();
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {
                        if !pending.is_empty() {
                            if tcp_write.write_all(&pending).await.is_err() {
                                break;
                            }
                            pending.clear();
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }

    if !pending.is_empty() {
        let _ = tcp_write.write_all(&pending).await;
    }
    tx.abort();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_serial_strips_leading_zeros() {
        assert_eq!(
            parse_serial_sn("USB VID:PID=1366:0105 SER=000123456 LOCATION=1-1"),
            Some("123456".into())
        );
    }

    #[test]
    fn parse_serial_ignores_ports_without_ser() {
        assert_eq!(parse_serial_sn("PCI SER=abc"), None);
        assert_eq!(parse_serial_sn("USB VID:PID=1366:0105"), None);
    }
}

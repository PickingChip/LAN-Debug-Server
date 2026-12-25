use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::fs::{self, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use crate::config::{Config, JLINK_RTT_LOGGER_EXEC, RTT_CHANNEL, RTT_INTERFACE, RTT_SPEED};
use crate::process::prepare_child;

const MAX_BUFFER: usize = 5000;
const TRIM_SIZE: usize = 2000;
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
pub struct RttBuffer {
    lines: Vec<String>,
}

impl RttBuffer {
    pub fn push_line(&mut self, line: impl Into<String>) {
        let line = line.into();
        let line = line.trim_end_matches(['\r', '\n']).to_string();
        if line.is_empty() {
            return;
        }
        self.lines.push(line);
        if self.lines.len() > MAX_BUFFER {
            let keep_from = self.lines.len() - TRIM_SIZE;
            self.lines.drain(..keep_from);
        }
    }

    pub fn get_lines(&self, since: usize) -> (Vec<String>, usize) {
        if since >= self.lines.len() {
            (Vec::new(), self.lines.len())
        } else {
            (self.lines[since..].to_vec(), self.lines.len())
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
    }
}

struct RttClient {
    device: String,
    remote_port: u16,
    active: Arc<Mutex<bool>>,
    buffer: Arc<Mutex<RttBuffer>>,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

pub struct RttManager {
    config: Config,
    clients: Mutex<HashMap<String, RttClient>>,
}

impl RttManager {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            clients: Mutex::new(HashMap::new()),
        }
    }

    pub async fn active_map(&self) -> HashMap<String, bool> {
        let clients = self.clients.lock().await;
        let mut map = HashMap::new();
        for (sn, client) in clients.iter() {
            map.insert(sn.clone(), *client.active.lock().await);
        }
        map
    }

    pub async fn is_active(&self, sn: &str) -> bool {
        let clients = self.clients.lock().await;
        match clients.get(sn) {
            Some(client) => *client.active.lock().await,
            None => false,
        }
    }

    pub async fn start(&self, sn: &str, device: &str, remote_port: u16) -> anyhow::Result<()> {
        if device.trim().is_empty() {
            anyhow::bail!("device is required to start RTT logger");
        }

        let mut clients = self.clients.lock().await;
        if let Some(existing) = clients.get(sn) {
            let same = existing.device == device && existing.remote_port == remote_port;
            if same {
                if !*existing.active.lock().await {
                    drop(clients);
                    self.restart(sn, device, remote_port).await?;
                }
                return Ok(());
            }
        }
        if let Some(old) = clients.remove(sn) {
            stop_client(old).await;
        }

        let client = spawn_client(
            self.config.clone(),
            sn.to_string(),
            device.to_string(),
            remote_port,
        );
        clients.insert(sn.to_string(), client);
        Ok(())
    }

    async fn restart(&self, sn: &str, device: &str, remote_port: u16) -> anyhow::Result<()> {
        let mut clients = self.clients.lock().await;
        if let Some(old) = clients.remove(sn) {
            stop_client(old).await;
        }
        let client = spawn_client(
            self.config.clone(),
            sn.to_string(),
            device.to_string(),
            remote_port,
        );
        clients.insert(sn.to_string(), client);
        Ok(())
    }

    pub async fn stop(&self, sn: &str) {
        let mut clients = self.clients.lock().await;
        if let Some(client) = clients.remove(sn) {
            stop_client(client).await;
        }
    }

    pub async fn stop_all(&self) {
        let mut clients = self.clients.lock().await;
        for (_, client) in clients.drain() {
            stop_client(client).await;
        }
    }

    pub async fn get_lines(&self, sn: &str, since: usize) -> (Vec<String>, usize, bool) {
        let clients = self.clients.lock().await;
        match clients.get(sn) {
            Some(client) => {
                let buffer = client.buffer.lock().await;
                let (lines, index) = buffer.get_lines(since);
                let active = *client.active.lock().await;
                (lines, index, active)
            }
            None => (Vec::new(), 0, false),
        }
    }

    pub async fn clear_lines(&self, sn: &str) -> bool {
        let clients = self.clients.lock().await;
        match clients.get(sn) {
            Some(client) => {
                client.buffer.lock().await.clear();
                *client.active.lock().await
            }
            None => false,
        }
    }

    pub fn session_log_path(&self, sn: &str) -> PathBuf {
        self.config.log_dir().join(format!("rtt_{sn}.log"))
    }
}

fn spawn_client(config: Config, sn: String, device: String, remote_port: u16) -> RttClient {
    let (shutdown, shutdown_rx) = watch::channel(false);
    let buffer = Arc::new(Mutex::new(RttBuffer::default()));
    let active = Arc::new(Mutex::new(true));
    let task = tokio::spawn(run_client(
        config,
        sn,
        device.clone(),
        remote_port,
        buffer.clone(),
        active.clone(),
        shutdown_rx,
    ));
    RttClient {
        device,
        remote_port,
        active,
        buffer,
        shutdown,
        task,
    }
}

async fn stop_client(client: RttClient) {
    let _ = client.shutdown.send(true);
    let _ = timeout(Duration::from_secs(3), client.task).await;
}

async fn run_client(
    config: Config,
    sn: String,
    device: String,
    remote_port: u16,
    buffer: Arc<Mutex<RttBuffer>>,
    active: Arc<Mutex<bool>>,
    mut shutdown: watch::Receiver<bool>,
) {
    *active.lock().await = true;
    while !*shutdown.borrow() {
        if let Err(err) = run_logger_once(
            &config,
            &sn,
            &device,
            remote_port,
            buffer.clone(),
            &mut shutdown,
        )
        .await
        {
            tracing::warn!("RTT {sn}: {err:#}");
        }
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            _ = shutdown.changed() => {}
            _ = sleep(RECONNECT_DELAY) => {}
        }
    }
    *active.lock().await = false;
}

async fn run_logger_once(
    config: &Config,
    sn: &str,
    device: &str,
    remote_port: u16,
    buffer: Arc<Mutex<RttBuffer>>,
    shutdown: &mut watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let log_dir = config.log_dir();
    fs::create_dir_all(&log_dir).await?;
    let capture_path = log_dir.join(format!("rtt_{sn}.tmp"));
    let session_path = log_dir.join(format!("rtt_{sn}.log"));
    let control_path = log_dir.join(format!("rtt_{sn}_control.log"));

    fs::write(&capture_path, b"").await.ok();

    let control_log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&control_path)?;
    let control_log_err = control_log.try_clone()?;

    let mut cmd = Command::new(config.jlink_exe(JLINK_RTT_LOGGER_EXEC));
    cmd.args([
        "-Device",
        device,
        "-If",
        RTT_INTERFACE,
        "-Speed",
        &RTT_SPEED.to_string(),
        "-IP",
        &format!("127.0.0.1:{remote_port}"),
        "-RTTChannel",
        &RTT_CHANNEL.to_string(),
    ])
    .arg(&capture_path)
    .current_dir(&log_dir)
    .stdin(Stdio::null())
    .stdout(Stdio::from(control_log))
    .stderr(Stdio::from(control_log_err))
    .env("LD_LIBRARY_PATH", config.jlink_path.display().to_string());
    prepare_child(&mut cmd);
    let mut child = cmd.spawn()?;

    let result = tail_capture(&capture_path, &session_path, &mut child, buffer, shutdown).await;
    stop_child(&mut child).await;
    result
}

async fn tail_capture(
    capture_path: &Path,
    session_path: &Path,
    child: &mut Child,
    buffer: Arc<Mutex<RttBuffer>>,
    shutdown: &mut watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let mut session = OpenOptions::new()
        .create(true)
        .append(true)
        .open(session_path)
        .await?;
    let mut position = 0u64;
    let mut pending = String::new();

    loop {
        if *shutdown.borrow() {
            break;
        }

        match fs::File::open(capture_path).await {
            Ok(mut file) => {
                file.seek(std::io::SeekFrom::Start(position)).await?;
                let mut chunk = String::new();
                file.read_to_string(&mut chunk).await.unwrap_or(0);
                position = file.stream_position().await.unwrap_or(position);
                if !chunk.is_empty() {
                    pending.push_str(&chunk);
                    while let Some(idx) = pending.find('\n') {
                        let line = pending[..idx].to_string();
                        pending = pending[idx + 1..].to_string();
                        emit_line(&line, &buffer, &mut session).await;
                    }
                    continue;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }

        if child.try_wait()?.is_some() {
            break;
        }

        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
            }
            _ = sleep(Duration::from_millis(100)) => {}
        }
    }

    if !pending.is_empty() {
        emit_line(&pending, &buffer, &mut session).await;
    }
    Ok(())
}

async fn emit_line(text: &str, buffer: &Arc<Mutex<RttBuffer>>, session: &mut fs::File) {
    let text = text.trim_end_matches(['\r', '\n']);
    if text.is_empty() {
        return;
    }
    buffer.lock().await.push_line(text);
    let _ = session.write_all(text.as_bytes()).await;
    let _ = session.write_all(b"\n").await;
    let _ = session.flush().await;
}

async fn stop_child(child: &mut Child) {
    let _ = child.start_kill();
    let _ = timeout(Duration::from_secs(2), child.wait()).await;
}

pub fn clear_all_session_logs(log_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(log_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("rtt_") && name.ends_with(".log") && !name.ends_with("_control.log") {
            let _ = std::fs::write(entry.path(), b"");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_returns_incremental_lines() {
        let mut buf = RttBuffer::default();
        buf.push_line("one");
        buf.push_line("two");
        let (lines, index) = buf.get_lines(0);
        assert_eq!(lines, vec!["one".to_string(), "two".to_string()]);
        assert_eq!(index, 2);
        let (lines, index) = buf.get_lines(2);
        assert!(lines.is_empty());
        assert_eq!(index, 2);
        let (lines, _) = buf.get_lines(1);
        assert_eq!(lines, vec!["two".to_string()]);
    }

    #[test]
    fn buffer_trims_after_max() {
        let mut buf = RttBuffer::default();
        for i in 0..5001 {
            buf.push_line(format!("line-{i}"));
        }
        let (lines, index) = buf.get_lines(0);
        assert_eq!(index, 2000);
        assert_eq!(lines.len(), 2000);
        assert_eq!(lines[0], "line-3001");
    }

    #[test]
    fn clear_only_affects_memory() {
        let mut buf = RttBuffer::default();
        buf.push_line("keep?");
        buf.clear();
        let (lines, index) = buf.get_lines(0);
        assert!(lines.is_empty());
        assert_eq!(index, 0);
    }

    #[test]
    fn session_log_cleanup_skips_control_logs() {
        let dir = std::env::temp_dir().join(format!(
            "lan-debug-rtt-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rtt_1.log"), b"session").unwrap();
        std::fs::write(dir.join("rtt_1_control.log"), b"control").unwrap();
        clear_all_session_logs(&dir);
        assert_eq!(std::fs::read_to_string(dir.join("rtt_1.log")).unwrap(), "");
        assert_eq!(
            std::fs::read_to_string(dir.join("rtt_1_control.log")).unwrap(),
            "control"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

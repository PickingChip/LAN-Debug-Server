use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use regex::Regex;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::config::{Config, JLINK_COMMANDER_EXEC, JLINK_REMOTE_SERVER_EXEC};
use crate::process::prepare_child;

pub fn parse_jlink_list(output: &str) -> Vec<String> {
    let re = Regex::new(r"J-Link\[(\d+)].*?Serial number: (\d+)").expect("jlink regex");
    re.captures_iter(output)
        .map(|caps| caps[2].to_string())
        .collect()
}

struct JLinkServer {
    port: u16,
    child: Child,
}

pub struct JLinkManager {
    config: Config,
    servers: Mutex<HashMap<String, JLinkServer>>,
}

impl JLinkManager {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            servers: Mutex::new(HashMap::new()),
        }
    }

    pub async fn enumerate(&self) -> anyhow::Result<Vec<String>> {
        enumerate_jlinks(
            &self.config.jlink_exe(JLINK_COMMANDER_EXEC),
            &self.config.jlink_path,
        )
        .await
    }

    pub async fn sync(&self, live: &HashMap<String, (u16, u16)>) -> anyhow::Result<()> {
        let mut servers = self.servers.lock().await;
        let live_sns: HashSet<_> = live.keys().cloned().collect();

        let stale: Vec<String> = servers
            .keys()
            .filter(|sn| !live_sns.contains(*sn))
            .cloned()
            .collect();
        for sn in stale {
            if let Some(mut server) = servers.remove(&sn) {
                stop_child(&mut server.child).await;
            }
        }

        for (sn, (port, _)) in live {
            let needs_start = match servers.get_mut(sn) {
                Some(server) => {
                    if server.port != *port {
                        true
                    } else {
                        match server.child.try_wait() {
                            Ok(Some(_)) => true,
                            Ok(None) => false,
                            Err(_) => true,
                        }
                    }
                }
                None => true,
            };
            if needs_start {
                if let Some(mut old) = servers.remove(sn) {
                    stop_child(&mut old.child).await;
                }
                let child = spawn_remote_server(&self.config, sn, *port).await?;
                servers.insert(sn.clone(), JLinkServer { port: *port, child });
            }
        }
        Ok(())
    }

    pub async fn stop_all(&self) {
        let mut servers = self.servers.lock().await;
        for (_, mut server) in servers.drain() {
            stop_child(&mut server.child).await;
        }
    }
}

pub async fn enumerate_jlinks(jlink_exe: &Path, jlink_path: &Path) -> anyhow::Result<Vec<String>> {
    let mut cmd = Command::new(jlink_exe);
    cmd.args(["-NoGui", "1", "-ExitOnError", "1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("LD_LIBRARY_PATH", jlink_path);
    prepare_child(&mut cmd);
    let mut child = cmd.spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(b"ShowEmuList USB\nq\n").await?;
        stdin.shutdown().await?;
    }

    let output = timeout(Duration::from_secs(10), child.wait_with_output()).await??;
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_jlink_list(&stdout))
}

async fn spawn_remote_server(config: &Config, sn: &str, port: u16) -> anyhow::Result<Child> {
    let log_dir = config.log_dir();
    tokio::fs::create_dir_all(&log_dir).await?;
    let mut cmd = Command::new(config.jlink_exe(JLINK_REMOTE_SERVER_EXEC));
    cmd.args(["-select", &format!("USB={sn}"), "-port", &port.to_string()])
        .current_dir(&log_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("LD_LIBRARY_PATH", ld_library_path(config));
    prepare_child(&mut cmd);
    Ok(cmd.spawn()?)
}

fn ld_library_path(config: &Config) -> String {
    match std::env::var("LD_LIBRARY_PATH") {
        Ok(existing) if !existing.is_empty() => {
            format!("{}:{existing}", config.jlink_path.display())
        }
        _ => config.jlink_path.display().to_string(),
    }
}

async fn stop_child(child: &mut Child) {
    let _ = child.start_kill();
    let _ = timeout(Duration::from_secs(2), child.wait()).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_show_emu_list() {
        let output = "\
J-Link[0]: Connection: USB, Serial number: 123456789, ProductName: J-Link
J-Link[1]: Connection: USB, Serial number: 42, ProductName: J-Link EDU
";
        assert_eq!(
            parse_jlink_list(output),
            vec!["123456789".to_string(), "42".to_string()]
        );
    }

    #[test]
    fn parse_empty_output() {
        assert!(parse_jlink_list("No emulators connected.\n").is_empty());
    }
}

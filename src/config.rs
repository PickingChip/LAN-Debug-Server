use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use clap::Parser;
use thiserror::Error;

pub const DEFAULT_JLINK_PATH: &str = "/opt/SEGGER/JLink";
pub const JLINK_COMMANDER_EXEC: &str = "JLinkExe";
pub const JLINK_REMOTE_SERVER_EXEC: &str = "JLinkRemoteServerCLExe";
pub const JLINK_RTT_LOGGER_EXEC: &str = "JLinkRTTLoggerExe";

pub const JLINK_SERVER_PORT_START: u16 = 19010;
pub const JLINK_SERIAL_PORT_START: u16 = 19110;
pub const RTT_TELNET_PORT_START: u16 = 19021;

pub const RTT_INTERFACE: &str = "SWD";
pub const RTT_SPEED: u32 = 4000;
pub const RTT_CHANNEL: u32 = 0;
pub const SERIAL_BAUDRATE: u32 = 115200;
pub const DEFAULT_BIND: &str = "0.0.0.0:8000";

const REQUIRED_EXECS: [&str; 3] = [
    JLINK_COMMANDER_EXEC,
    JLINK_REMOTE_SERVER_EXEC,
    JLINK_RTT_LOGGER_EXEC,
];

#[derive(Parser, Debug, Clone)]
#[command(name = "lan-debug-server", about = "J-Link LAN debug server")]
pub struct Cli {
    /// HTTP listen address
    #[arg(long, default_value = DEFAULT_BIND)]
    pub bind: String,

    /// SEGGER J-Link installation directory
    #[arg(long)]
    pub jlink_path: Option<PathBuf>,

    /// Directory for port.json and log/
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: String,
    pub jlink_path: PathBuf,
    pub data_dir: PathBuf,
}

impl Config {
    pub fn from_cli(cli: Cli) -> Result<Self, ConfigError> {
        let jlink_path = resolve_jlink_path(
            cli.jlink_path.as_deref(),
            env::var("JLINK_PATH").ok().as_deref(),
            Path::new(DEFAULT_JLINK_PATH),
            env::var("PATH").ok().as_deref(),
        )?;
        let data_dir = match cli.data_dir {
            Some(path) => path,
            None => env::current_dir().map_err(ConfigError::CurrentDir)?,
        };
        Ok(Self {
            bind: cli.bind,
            jlink_path,
            data_dir,
        })
    }

    pub fn log_dir(&self) -> PathBuf {
        self.data_dir.join("log")
    }

    pub fn port_json(&self) -> PathBuf {
        self.data_dir.join("port.json")
    }

    pub fn jlink_exe(&self, name: &str) -> PathBuf {
        self.jlink_path.join(name)
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("J-Link path is invalid: {0}")]
    InvalidJlinkPath(String),
    #[error("failed to resolve current directory: {0}")]
    CurrentDir(std::io::Error),
    #[error("failed to initialize data directory: {0}")]
    DataDir(std::io::Error),
}

pub fn resolve_jlink_path(
    explicit: Option<&Path>,
    env_path: Option<&str>,
    default_path: &Path,
    path_var: Option<&str>,
) -> Result<PathBuf, ConfigError> {
    if let Some(path) = explicit {
        return validate_jlink_dir(path);
    }
    if let Some(path) = env_path.filter(|value| !value.is_empty()) {
        return validate_jlink_dir(Path::new(path));
    }
    if validate_jlink_dir(default_path).is_ok() {
        return Ok(default_path.to_path_buf());
    }
    if let Some(found) = find_jlink_on_path(path_var) {
        return validate_jlink_dir(&found);
    }
    Err(ConfigError::InvalidJlinkPath(format!(
        "could not find {} (tried --jlink-path, JLINK_PATH, {}, and PATH)",
        JLINK_COMMANDER_EXEC,
        default_path.display()
    )))
}

pub fn validate_jlink_dir(path: &Path) -> Result<PathBuf, ConfigError> {
    if !path.is_dir() {
        return Err(ConfigError::InvalidJlinkPath(format!(
            "{} is not a directory",
            path.display()
        )));
    }
    for name in REQUIRED_EXECS {
        let exe = path.join(name);
        if !exe.is_file() {
            return Err(ConfigError::InvalidJlinkPath(format!(
                "missing {} in {}",
                name,
                path.display()
            )));
        }
    }
    Ok(path.to_path_buf())
}

fn find_jlink_on_path(path_var: Option<&str>) -> Option<PathBuf> {
    let path_var = path_var?;
    for dir in env::split_paths(path_var) {
        let candidate = dir.join(JLINK_COMMANDER_EXEC);
        if candidate.is_file() {
            return Some(dir);
        }
    }
    None
}

pub fn init_data_dir(data_dir: &Path) -> Result<(), ConfigError> {
    fs::create_dir_all(data_dir).map_err(ConfigError::DataDir)?;
    fs::create_dir_all(data_dir.join("log")).map_err(ConfigError::DataDir)?;
    let port_json = data_dir.join("port.json");
    if !port_json.exists() {
        fs::write(&port_json, "{}\n").map_err(ConfigError::DataDir)?;
    }
    Ok(())
}

pub fn resolve_rtt_port(server_port: u16) -> u16 {
    let offset = server_port.saturating_sub(JLINK_SERVER_PORT_START);
    RTT_TELNET_PORT_START + offset.saturating_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("lan-debug-server-{name}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_fake_jlink_dir(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        for name in REQUIRED_EXECS {
            File::create(dir.join(name)).unwrap();
        }
    }

    #[test]
    fn explicit_jlink_path_must_exist() {
        let err = resolve_jlink_path(
            Some(Path::new("/definitely/missing/jlink")),
            None,
            Path::new(DEFAULT_JLINK_PATH),
            None,
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::InvalidJlinkPath(_)));
    }

    #[test]
    fn explicit_jlink_path_requires_tools() {
        let dir = unique_temp_dir("empty-jlink");
        let err =
            resolve_jlink_path(Some(&dir), None, Path::new(DEFAULT_JLINK_PATH), None).unwrap_err();
        assert!(matches!(err, ConfigError::InvalidJlinkPath(_)));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn explicit_jlink_path_accepts_complete_dir() {
        let dir = unique_temp_dir("good-jlink");
        write_fake_jlink_dir(&dir);
        let resolved =
            resolve_jlink_path(Some(&dir), None, Path::new("/missing/default"), None).unwrap();
        assert_eq!(resolved, dir);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn env_jlink_path_is_used_when_cli_missing() {
        let dir = unique_temp_dir("env-jlink");
        write_fake_jlink_dir(&dir);
        let resolved = resolve_jlink_path(
            None,
            Some(dir.to_str().unwrap()),
            Path::new("/missing/default"),
            None,
        )
        .unwrap();
        assert_eq!(resolved, dir);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn path_lookup_finds_jlink_exe_parent() {
        let dir = unique_temp_dir("path-jlink");
        write_fake_jlink_dir(&dir);
        let resolved = resolve_jlink_path(
            None,
            None,
            Path::new("/missing/default"),
            Some(dir.to_str().unwrap()),
        )
        .unwrap();
        assert_eq!(resolved, dir);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn init_data_dir_creates_log_and_port_json() {
        let dir = unique_temp_dir("data");
        let nested = dir.join("runtime");
        init_data_dir(&nested).unwrap();
        assert!(nested.join("log").is_dir());
        assert_eq!(
            fs::read_to_string(nested.join("port.json")).unwrap(),
            "{}\n"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rtt_port_matches_python_formula() {
        assert_eq!(resolve_rtt_port(19011), 19021);
        assert_eq!(resolve_rtt_port(19012), 19022);
        assert_eq!(resolve_rtt_port(19010), 19021);
    }
}

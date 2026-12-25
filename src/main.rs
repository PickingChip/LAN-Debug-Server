use std::process::ExitCode;

use clap::Parser;
use lan_debug_server::config::{Cli, Config, init_data_dir};
use lan_debug_server::http::{HttpState, router};
use lan_debug_server::rtt::clear_all_session_logs;
use lan_debug_server::state::{AppState, load_port_config};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();

    let cli = Cli::parse();
    let config = match Config::from_cli(cli) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };

    if let Err(err) = init_data_dir(&config.data_dir) {
        eprintln!("{err}");
        return ExitCode::from(1);
    }

    let ports = match load_port_config(&config.port_json()) {
        Ok(ports) => ports,
        Err(err) => {
            eprintln!("failed to load port.json: {err:#}");
            return ExitCode::from(1);
        }
    };

    clear_all_session_logs(&config.log_dir());
    let state = AppState::new(config.clone(), ports);
    if let Err(err) = state.refresh_devices().await {
        tracing::warn!("initial device refresh failed: {err:#}");
    }
    if let Err(err) = state.save_ports().await {
        tracing::warn!("save_port_config failed: {err:#}");
    }

    let listener = match TcpListener::bind(&config.bind).await {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("failed to bind {}: {err}", config.bind);
            return ExitCode::from(1);
        }
    };
    tracing::info!("LAN Debug Server listening on http://{}", config.bind);

    let app = router(HttpState { app: state.clone() });
    let server = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal());

    if let Err(err) = server.await {
        eprintln!("server error: {err}");
        state.shutdown().await;
        return ExitCode::from(1);
    }

    state.shutdown().await;
    ExitCode::SUCCESS
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

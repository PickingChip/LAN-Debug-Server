use std::net::UdpSocket;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::embed::{StaticAssets, TemplateAssets};
use crate::state::{AppState, valid_log_sn};

#[derive(Clone)]
pub struct HttpState {
    pub app: Arc<AppState>,
}

pub fn router(state: HttpState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/static/{*path}", get(static_file))
        .route("/get_jlink_list", get(get_jlink_list))
        .route("/set_device", get(set_device).post(set_device))
        .route("/start_rtt", get(start_rtt))
        .route("/stop_rtt", get(stop_rtt))
        .route("/get_rtt_data", get(get_rtt_data))
        .route("/clear_rtt_data", get(clear_rtt_data))
        .route("/download_rtt_log", get(download_rtt_log))
        .with_state(state)
}

async fn index() -> Response {
    match TemplateAssets::get("index.html") {
        Some(file) => bytes_response(file.data.into_owned(), "text/html; charset=utf-8"),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn static_file(axum::extract::Path(path): axum::extract::Path<String>) -> Response {
    match StaticAssets::get(&path) {
        Some(file) => {
            let mime = mime_guess::from_path(&path)
                .first_or_octet_stream()
                .to_string();
            bytes_response(file.data.into_owned(), &mime)
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn bytes_response(bytes: Vec<u8>, content_type: &str) -> Response {
    let mut response = Response::new(Body::from(bytes));
    if let Ok(value) = HeaderValue::from_str(content_type) {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    response
}

async fn get_jlink_list(State(state): State<HttpState>) -> Response {
    if let Err(err) = state.app.refresh_devices().await {
        tracing::error!("refresh_devices failed: {err:#}");
    }

    let connected = state.app.connected.lock().await;
    let mut payload = Map::new();
    payload.insert("ip".into(), Value::String(get_local_ip()));
    for (sn, info) in connected.iter() {
        let mut obj = serde_json::to_value(info).unwrap_or_else(|_| json!({}));
        if let Some(map) = obj.as_object_mut() {
            let active = state.app.rtt.is_active(sn).await;
            map.insert("rtt_active".into(), Value::Bool(active));
            map.insert("device".into(), Value::String(info.device.clone()));
        }
        payload.insert(sn.clone(), obj);
    }
    Json(Value::Object(payload)).into_response()
}

#[derive(Debug, Deserialize)]
struct DeviceQuery {
    sn: Option<String>,
    device: Option<String>,
}

async fn set_device(State(state): State<HttpState>, Query(query): Query<DeviceQuery>) -> Response {
    let sn = query.sn.unwrap_or_default();
    let device = query.device.unwrap_or_default().trim().to_string();
    if sn.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "sn required"})),
        )
            .into_response();
    }

    {
        let ports = state.app.ports.lock().await;
        let connected = state.app.connected.lock().await;
        if !ports.contains_key(&sn) && !connected.contains_key(&sn) {
            return (StatusCode::NOT_FOUND, Json(json!({"error": "unknown sn"}))).into_response();
        }
    }

    {
        let mut ports = state.app.ports.lock().await;
        ports.entry(sn.clone()).or_default().device = device.clone();
    }
    if let Err(err) = state.app.save_ports().await {
        tracing::warn!("save_port_config failed: {err:#}");
    }
    Json(json!({"status": "ok", "sn": sn, "device": device})).into_response()
}

async fn start_rtt(State(state): State<HttpState>, Query(query): Query<DeviceQuery>) -> Response {
    let sn = query.sn.unwrap_or_default();
    let device_arg = query.device.unwrap_or_default().trim().to_string();

    let (server, rtt_port, stored_device) = {
        let connected = state.app.connected.lock().await;
        let ports = state.app.ports.lock().await;
        match connected.get(&sn) {
            Some(info) if info.server.is_some() => (
                info.server.unwrap(),
                info.rtt,
                ports
                    .get(&sn)
                    .map(|entry| entry.device.clone())
                    .unwrap_or_default(),
            ),
            _ => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": "JLink not found"})),
                )
                    .into_response();
            }
        }
    };

    let device = if !device_arg.is_empty() {
        device_arg
    } else {
        stored_device.trim().to_string()
    };
    if device.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "device required"})),
        )
            .into_response();
    }

    {
        let mut ports = state.app.ports.lock().await;
        let entry = ports.entry(sn.clone()).or_default();
        if entry.device != device {
            entry.device = device.clone();
        }
    }
    let _ = state.app.save_ports().await;

    if let Err(err) = state.app.rtt.start(&sn, &device, server).await {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": err.to_string()})),
        )
            .into_response();
    }

    Json(json!({
        "status": "started",
        "rtt_port": rtt_port,
        "active": state.app.rtt.is_active(&sn).await,
        "device": device,
    }))
    .into_response()
}

async fn stop_rtt(State(state): State<HttpState>, Query(query): Query<DeviceQuery>) -> Response {
    let sn = query.sn.unwrap_or_default();
    state.app.rtt.stop(&sn).await;
    Json(json!({"status": "stopped"})).into_response()
}

#[derive(Debug, Deserialize)]
struct RttDataQuery {
    sn: Option<String>,
    since: Option<usize>,
}

async fn get_rtt_data(
    State(state): State<HttpState>,
    Query(query): Query<RttDataQuery>,
) -> Response {
    let sn = query.sn.unwrap_or_default();
    let since = query.since.unwrap_or(0);
    let (lines, index, active) = state.app.rtt.get_lines(&sn, since).await;
    Json(json!({"lines": lines, "index": index, "active": active})).into_response()
}

async fn clear_rtt_data(
    State(state): State<HttpState>,
    Query(query): Query<DeviceQuery>,
) -> Response {
    let sn = query.sn.unwrap_or_default();
    let active = state.app.rtt.clear_lines(&sn).await;
    Json(json!({"status": "cleared", "active": active})).into_response()
}

async fn download_rtt_log(
    State(state): State<HttpState>,
    Query(query): Query<DeviceQuery>,
) -> Response {
    let sn = query.sn.unwrap_or_default();
    if !valid_log_sn(&sn) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid sn"})),
        )
            .into_response();
    }

    let filename = format!("rtt_{sn}.log");
    let path = state.app.config.log_dir().join(&filename);
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let mut response = Response::new(Body::from(bytes));
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            if let Ok(value) =
                HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
            {
                headers.insert(header::CONTENT_DISPOSITION, value);
            }
            response
        }
        Err(_) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "log not found"})),
        )
            .into_response(),
    }
}

pub fn get_local_ip() -> String {
    let socket = match UdpSocket::bind("0.0.0.0:0") {
        Ok(socket) => socket,
        Err(_) => return "127.0.0.1".into(),
    };
    if socket.connect("8.8.8.8:80").is_err() {
        return "127.0.0.1".into();
    }
    socket
        .local_addr()
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, init_data_dir};
    use crate::rtt::clear_all_session_logs;
    use crate::state::load_port_config;
    use axum::body::to_bytes;
    use axum::http::Request;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tower::ServiceExt;

    fn test_config() -> Config {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let data_dir = std::env::temp_dir().join(format!("lan-debug-http-{nanos}"));
        init_data_dir(&data_dir).unwrap();
        Config {
            bind: "127.0.0.1:0".into(),
            jlink_path: std::env::temp_dir(),
            data_dir,
        }
    }

    async fn test_app() -> (Router, Arc<AppState>) {
        let config = test_config();
        clear_all_session_logs(&config.log_dir());
        let ports = load_port_config(&config.port_json()).unwrap();
        let app_state = AppState::new(config, ports);
        let router = router(HttpState {
            app: app_state.clone(),
        });
        (router, app_state)
    }

    #[tokio::test]
    async fn index_is_embedded() {
        let (app, state) = test_app().await;
        let response = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(html.contains("LAN-Debug-Server"));
        let _ = std::fs::remove_dir_all(&state.config.data_dir);
    }

    #[tokio::test]
    async fn download_rejects_invalid_sn() {
        let (app, state) = test_app().await;
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/download_rtt_log?sn=../x")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let _ = std::fs::remove_dir_all(&state.config.data_dir);
    }
}

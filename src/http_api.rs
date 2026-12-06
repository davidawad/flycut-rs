//! Optional loopback HTTP, WebSocket, and MCP HTTP transports.

use flycut_core::config::{HttpApiConfig, McpConfig};
use serde_json::Value;
use std::{net::IpAddr, sync::mpsc, time::Duration};

#[derive(Clone)]
struct State {
    token: Option<String>,
    cors: bool,
}

/// Start the configured optional loopback listener.
pub(crate) fn start(config: &HttpApiConfig, mcp: &McpConfig) {
    if !config.enabled {
        return;
    }
    let address = match config.bind.parse::<IpAddr>() {
        Ok(address) if address.is_loopback() => address,
        _ => {
            tracing::warn!("HTTP API requires a valid loopback bind address");
            return;
        }
    };
    let listener = match std::net::TcpListener::bind((address, config.port)) {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(%error, "HTTP API listener unavailable");
            return;
        }
    };
    if let Err(error) = listener.set_nonblocking(true) {
        tracing::warn!(%error, "HTTP API listener could not become nonblocking");
        return;
    }
    let token = if config.bearer_token_file.trim().is_empty() {
        None
    } else {
        match std::fs::read_to_string(&config.bearer_token_file) {
            Ok(token) if !token.trim().is_empty() => Some(token.trim().to_owned()),
            Ok(_) => {
                tracing::warn!("HTTP API bearer token file is empty; listener disabled");
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "HTTP API bearer token file unreadable; listener disabled");
                return;
            }
        }
    };
    let state = State {
        token,
        cors: config.cors,
    };
    let mcp = mcp.clone();
    let spawned = std::thread::Builder::new().name("flycut-http-api".into()).spawn(move || {
        let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::warn!(%error, "HTTP API runtime could not start");
                return;
            }
        };
        runtime.block_on(async move {
            use axum::{routing::{get, post}, Router};
            let mut app = Router::new()
                .route("/v1", post(post_request).options(options))
                .route("/v1/events", get(events).options(options));
            if mcp.enabled {
                use rmcp::transport::streamable_http_server::{session::local::LocalSessionManager, StreamableHttpService};
                let server = crate::mcp::McpServer::configured(&mcp);
                let service = StreamableHttpService::new(
                    move || Ok(server.clone()),
                    std::sync::Arc::new(LocalSessionManager::default()),
                    rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default(),
                );
                app = app.route_service("/mcp", service).route_layer(
                    axum::middleware::from_fn_with_state(state.clone(), auth_layer),
                );
            }
            let app = app.with_state(state);
            let listener = match tokio::net::TcpListener::from_std(listener) {
                Ok(listener) => listener,
                Err(error) => {
                    tracing::warn!(%error, "HTTP API listener initialization failed");
                    return;
                }
            };
            tracing::info!(address = %listener.local_addr().map_or_else(|_| "loopback".to_owned(), |value| value.to_string()), "HTTP API listener running");
            if let Err(error) = axum::serve(listener, app).await {
                tracing::warn!(%error, "HTTP API listener exited");
            }
        });
    });
    if let Err(error) = spawned {
        tracing::warn!(%error, "HTTP API thread could not start");
    }
}

async fn post_request(
    axum::extract::State(state): axum::extract::State<State>,
    headers: axum::http::HeaderMap,
    axum::Json(request): axum::Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    if !authorized(&state, &headers) {
        return cors(
            axum::http::StatusCode::UNAUTHORIZED.into_response(),
            state.cors,
        );
    }
    let id = request.get("id").cloned();
    let request = match flycut_core::service::parse_value(request) {
        Ok(request) => request,
        Err(error) => {
            let response = flycut_core::api::Response::error(id, error);
            return cors(
                (
                    axum::http::StatusCode::BAD_REQUEST,
                    axum::Json(serde_json::to_value(response).unwrap_or_default()),
                )
                    .into_response(),
                state.cors,
            );
        }
    };
    let correlation = request.id.clone();
    let response = tokio::task::spawn_blocking(move || {
        let request = serde_json::to_value(&request).map_err(|error| error.to_string())?;
        crate::send_request(&request).map_err(|error| error.to_string())
    })
    .await;
    let json = response
        .ok()
        .and_then(Result::ok)
        .and_then(|response| serde_json::from_str::<Value>(&response).ok())
        .unwrap_or_else(|| {
            let error = flycut_core::api::ApiError::new(
                flycut_core::api::ErrorCode::Unavailable,
                "daemon request failed",
            );
            serde_json::to_value(flycut_core::api::Response::error(correlation, error))
                .unwrap_or_default()
        });
    cors(
        (axum::http::StatusCode::OK, axum::Json(json)).into_response(),
        state.cors,
    )
}

async fn options(
    axum::extract::State(state): axum::extract::State<State>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    cors(
        axum::http::StatusCode::NO_CONTENT.into_response(),
        state.cors,
    )
}

async fn events(
    axum::extract::State(state): axum::extract::State<State>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
    upgrade: axum::extract::WebSocketUpgrade,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    if !authorized(&state, &headers) {
        return cors(
            axum::http::StatusCode::UNAUTHORIZED.into_response(),
            state.cors,
        );
    }
    let cors_enabled = state.cors;
    let cursor = query.get("cursor").cloned();
    cors(
        upgrade.on_upgrade(move |socket| stream_events(socket, cursor)),
        cors_enabled,
    )
}

/// Relay the daemon's sequenced event stream, resuming after `cursor` when given.
async fn stream_events(mut socket: axum::extract::ws::WebSocket, cursor: Option<String>) {
    let receiver = crate::subscribe_events(cursor);
    loop {
        match receiver.try_recv() {
            Ok(event) => {
                if socket
                    .send(axum::extract::ws::Message::Text(event.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Err(mpsc::TryRecvError::Empty) => tokio::time::sleep(Duration::from_millis(100)).await,
            Err(mpsc::TryRecvError::Disconnected) => break,
        }
    }
}

async fn auth_layer(
    axum::extract::State(state): axum::extract::State<State>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    if request.method() != axum::http::Method::OPTIONS && !authorized(&state, request.headers()) {
        return cors(
            axum::http::StatusCode::UNAUTHORIZED.into_response(),
            state.cors,
        );
    }
    cors(next.run(request).await, state.cors)
}

fn authorized(state: &State, headers: &axum::http::HeaderMap) -> bool {
    let authorization = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    flycut_core::api::bearer_token_matches(state.token.as_deref(), authorization)
}

fn cors(mut response: axum::response::Response, enabled: bool) -> axum::response::Response {
    if enabled {
        let headers = response.headers_mut();
        headers.insert(
            axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
            axum::http::HeaderValue::from_static("*"),
        );
        headers.insert(
            axum::http::header::ACCESS_CONTROL_ALLOW_HEADERS,
            axum::http::HeaderValue::from_static("authorization,content-type"),
        );
        headers.insert(
            axum::http::header::ACCESS_CONTROL_ALLOW_METHODS,
            axum::http::HeaderValue::from_static("GET,POST,OPTIONS"),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::{authorized, State};
    use axum::http::{header::AUTHORIZATION, HeaderMap};

    #[test]
    fn bearer_auth_rejects_missing_and_invalid_tokens() {
        let state = State {
            token: Some("local-token".into()),
            cors: false,
        };
        assert!(!authorized(&state, &HeaderMap::new()));
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            "Bearer invalid".parse().expect("header literal is valid"),
        );
        assert!(!authorized(&state, &headers));
        headers.insert(
            AUTHORIZATION,
            "bEaReR local-token"
                .parse()
                .expect("header literal is valid"),
        );
        assert!(authorized(&state, &headers));
    }
}

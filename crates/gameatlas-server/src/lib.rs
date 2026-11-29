//! GameAtlas HTTP + WebSocket server.
//!
//! | Route | What |
//! |---|---|
//! | `GET /` and other paths | the embedded web UI (`web/`) |
//! | `GET /api/packs` | packs found (`id`, `name`, `game_id`) |
//! | `GET /api/pack` | the active pack: manifest + markers |
//! | `GET /api/state` | latest frame + waypoints |
//! | `GET /api/packs/{id}/assets/{*path}` | a pack's image layers and other files |
//! | `GET /ws` | WebSocket: `hello`, then `frame` / `waypoints` messages as they change |
//! | `POST /api/waypoints` | replace the waypoints (saved per game and slot) |

use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, State, WebSocketUpgrade, ws},
    http::{HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use gameatlas_core::{Hub, Pack, WaypointStore};
use gameatlas_protocol::{PROTOCOL_VERSION, ServerMessage, WaypointState};
use rust_embed::RustEmbed;
use serde::Serialize;
use std::sync::Arc;

#[derive(RustEmbed)]
#[folder = "../../web/"]
struct WebAssets;

/// Most pins a waypoint file may hold.
pub const MAX_PINS: usize = 1000;

#[derive(Clone)]
pub struct AppState {
    pub hub: Hub,
    pub packs: Arc<Vec<Pack>>,
    /// Index into `packs` of the pack the UI shows.
    pub active: Option<usize>,
    pub store: Option<WaypointStore>,
}

impl AppState {
    fn active_pack(&self) -> Option<&Pack> {
        self.active.and_then(|i| self.packs.get(i))
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/packs", get(list_packs))
        .route("/api/pack", get(active_pack))
        .route("/api/state", get(get_state))
        .route("/api/packs/{id}/assets/{*path}", get(pack_asset))
        .route("/api/waypoints", post(post_waypoints))
        .route("/ws", get(ws_upgrade))
        .fallback(get(web_asset))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .with_state(state)
}

#[derive(Serialize)]
struct PackInfo<'a> {
    id: &'a str,
    name: &'a str,
    game_id: &'a str,
    active: bool,
}

async fn list_packs(State(st): State<AppState>) -> impl IntoResponse {
    let list: Vec<PackInfo> = st
        .packs
        .iter()
        .enumerate()
        .map(|(i, p)| PackInfo {
            id: &p.bundle.manifest.id,
            name: &p.bundle.manifest.name,
            game_id: &p.bundle.manifest.game_id,
            active: Some(i) == st.active,
        })
        .collect();
    Json(serde_json::to_value(list).unwrap_or_default())
}

async fn active_pack(State(st): State<AppState>) -> Response {
    match st.active_pack() {
        Some(p) => Json(&p.bundle).into_response(),
        None => (StatusCode::NOT_FOUND, "no pack loaded").into_response(),
    }
}

async fn get_state(State(st): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({ "frame": st.hub.latest(), "waypoints": st.hub.waypoints() }))
}

async fn pack_asset(State(st): State<AppState>, Path((id, path)): Path<(String, String)>) -> Response {
    let Some(pack) = st.packs.iter().find(|p| p.id() == id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(file) = pack.asset_path(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(&file).await {
        Ok(bytes) => {
            let mime = mime_guess::from_path(&file).first_or_octet_stream();
            (
                [
                    (header::CONTENT_TYPE, HeaderValue::from_str(mime.as_ref()).unwrap()),
                    (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=300")),
                ],
                bytes,
            )
                .into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn post_waypoints(State(st): State<AppState>, Json(mut w): Json<WaypointState>) -> Response {
    if w.user_pins.len() > MAX_PINS {
        return (StatusCode::PAYLOAD_TOO_LARGE, format!("at most {MAX_PINS} pins")).into_response();
    }
    w.v = PROTOCOL_VERSION;
    if w.game_id.is_empty()
        && let Some(p) = st.active_pack()
    {
        w.game_id = p.bundle.manifest.game_id.clone();
    }
    if let Some(store) = &st.store
        && let Err(e) = store.save(&w)
    {
        tracing::error!("saving waypoints: {e:#}");
        return (StatusCode::INTERNAL_SERVER_ERROR, "could not save waypoints").into_response();
    }
    st.hub.set_waypoints(w.clone());
    Json(w).into_response()
}

async fn ws_upgrade(State(st): State<AppState>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| ws_session(socket, st))
}

fn to_msg(m: &ServerMessage) -> ws::Message {
    ws::Message::Text(serde_json::to_string(m).unwrap_or_default().into())
}

async fn ws_session(mut socket: ws::WebSocket, st: AppState) {
    let mut frames = st.hub.subscribe_frames();
    let mut waypoints = st.hub.subscribe_waypoints();
    let game_id = st.active_pack().map(|p| p.bundle.manifest.game_id.clone());

    let mut hello = vec![to_msg(&ServerMessage::Hello { protocol: PROTOCOL_VERSION, game_id })];
    if let Some(f) = frames.borrow_and_update().clone() {
        hello.push(to_msg(&ServerMessage::Frame { frame: f }));
    }
    hello.push(to_msg(&ServerMessage::Waypoints { waypoints: waypoints.borrow_and_update().clone() }));
    for m in hello {
        if socket.send(m).await.is_err() {
            return;
        }
    }

    loop {
        let msg = tokio::select! {
            r = frames.changed() => {
                if r.is_err() { return; }
                match frames.borrow_and_update().clone() {
                    Some(frame) => to_msg(&ServerMessage::Frame { frame }),
                    None => continue,
                }
            }
            r = waypoints.changed() => {
                if r.is_err() { return; }
                to_msg(&ServerMessage::Waypoints { waypoints: waypoints.borrow_and_update().clone() })
            }
            incoming = socket.recv() => match incoming {
                // Clients only listen; pings are answered by axum.
                Some(Ok(ws::Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(_)) => continue,
            },
        };
        if socket.send(msg).await.is_err() {
            return;
        }
    }
}

async fn web_asset(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() || path.ends_with('/') { format!("{path}index.html") } else { path.to_string() };
    match WebAssets::get(&path) {
        Some(file) => {
            let mime = mime_guess::from_path(&path).first_or_octet_stream();
            let cache = if path.starts_with("vendor/") { "public, max-age=86400" } else { "no-cache" };
            Response::builder()
                .header(header::CONTENT_TYPE, mime.as_ref())
                .header(header::CACHE_CONTROL, cache)
                .body(Body::from(file.data.into_owned()))
                .unwrap()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use futures_util::StreamExt;
    use gameatlas_core::load_pack;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn state(store: Option<WaypointStore>) -> AppState {
        let demo = load_pack(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/demo")).unwrap();
        AppState { hub: Hub::new(WaypointState::default()), packs: Arc::new(vec![demo]), active: Some(0), store }
    }

    async fn get(app: Router, uri: &str) -> (StatusCode, Vec<u8>) {
        let res = app.oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        (status, res.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    #[tokio::test]
    async fn serves_index_pack_and_state() {
        let app = router(state(None));
        let (s, body) = get(app.clone(), "/").await;
        assert_eq!(s, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("GameAtlas"));
        let (s, _) = get(app.clone(), "/vendor/leaflet/leaflet.js").await;
        assert_eq!(s, StatusCode::OK);

        let (s, body) = get(app.clone(), "/api/pack").await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["manifest"]["id"], "demo");

        let (s, body) = get(app.clone(), "/api/state").await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(v["frame"].is_null());

        let (s, body) = get(app, "/api/packs").await;
        assert_eq!(s, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains(r#""active":true"#));
    }

    #[tokio::test]
    async fn pack_assets_and_traversal() {
        let app = router(state(None));
        let res = app
            .clone()
            .oneshot(Request::get("/api/packs/demo/assets/layers/tower-1f.svg").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "image/svg+xml");
        for bad in [
            "/api/packs/demo/assets/..%2F..%2FCargo.toml",
            "/api/packs/demo/assets/%2Fetc%2Fpasswd",
            "/api/packs/nope/assets/manifest.json",
            "/no-such-file.txt",
        ] {
            assert_eq!(get(app.clone(), bad).await.0, StatusCode::NOT_FOUND, "{bad}");
        }
    }

    #[tokio::test]
    async fn waypoints_are_saved_and_broadcast() {
        let dir = tempfile::tempdir().unwrap();
        let store = WaypointStore::new(dir.path());
        let st = state(Some(store.clone()));
        let mut rx = st.hub.subscribe_waypoints();
        let body = r#"{"profile_slot":"01","user_pins":[{"id":"a","scene_id":"meadow","coords":[1,0,2],"kind":"star"}]}"#;
        let res = router(st)
            .oneshot(
                Request::post("/api/waypoints")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        rx.changed().await.unwrap();
        assert_eq!(rx.borrow().user_pins.len(), 1);
        let saved = store.load("demo", Some("01")).unwrap();
        assert_eq!(saved.user_pins[0].id, "a");
    }

    #[tokio::test]
    async fn websocket_streams_frames() {
        let st = state(None);
        let hub = st.hub.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router(st)).await.unwrap() });

        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws")).await.unwrap();
        let mut next = async || -> serde_json::Value {
            let m = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
            serde_json::from_str(m.to_text().unwrap()).unwrap()
        };
        assert_eq!(next().await["type"], "hello");
        assert_eq!(next().await["type"], "waypoints");
        hub.publish(serde_json::from_str(r#"{"game_id":"demo","ts_ms":42}"#).unwrap());
        let f = next().await;
        assert_eq!(f["type"], "frame");
        assert_eq!(f["frame"]["ts_ms"], 42);
    }
}

//! GameAtlas HTTP + WebSocket server.
//!
//! One server serves every game on the PC ([`games::hub_router`]):
//!
//! | Route | What |
//! |---|---|
//! | `GET /` | the game list (`web/games.html`): opens the game played now, or the last one picked |
//! | `GET /api/games` | the games, the one played now first, and the address phones open (`url`) |
//! | `GET /qr.svg` | a QR code of that address ("Add a phone") |
//! | `/g/<id>/…` | one game: the routes below |
//! | other paths | the embedded web UI files (`web/`) |
//!
//! Each game's routes ([`router`]), relative to `/g/<id>/`:
//!
//! | Route | What |
//! |---|---|
//! | `GET /` and other paths | the map page (`web/index.html`) and its files |
//! | `GET /api/packs` | packs found (`id`, `name`, `game_id`) |
//! | `GET /api/pack` | the active pack: manifest + markers |
//! | `GET /api/state` | latest frame + waypoints |
//! | `GET /api/packs/{id}/assets/{*path}` | a pack's image layers and other files |
//! | `GET /ws` | WebSocket: `hello`, then `frame` / `waypoints` / `now_playing` messages as they change |
//! | `POST /api/waypoints` | replace one slot's waypoints, pins and hand ticks (`rev` must match; `?force=true` skips that) |
//!
//! The waypoints shown (and broadcast) follow the save slot of the latest frame: when the game reports another
//! slot, [`spawn_slot_follower`] loads that slot's `waypoints.json`.

pub mod address;
pub mod config;
pub mod games;
pub mod setup;
pub mod updater;
pub mod wwhd_qr;

pub use config::{CollectorConfig, Config, GameConfig};
pub use games::{Games, hub_router};

use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, OriginalUri, Path, State, WebSocketUpgrade, ws},
    http::{HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use gameatlas_core::{Hub, Pack, WaypointStore};
use gameatlas_protocol::{PROTOCOL_VERSION, Pin, ServerMessage, WaypointState};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::{Mutex, watch};

#[derive(RustEmbed)]
#[folder = "../../web/"]
struct WebAssets;

/// Most pins a waypoint file may hold.
pub const MAX_PINS: usize = 1000;
/// Most hand-ticked markers a waypoint file may hold.
pub const MAX_FOUND: usize = 20_000;
/// Longest id or label accepted (characters).
const MAX_TEXT: usize = 200;

#[derive(Clone)]
pub struct AppState {
    pub hub: Hub,
    pub packs: Arc<Vec<Pack>>,
    /// Index into `packs` of the pack the UI shows.
    pub active: Option<usize>,
    pub store: Option<WaypointStore>,
    /// Serialises waypoint writes and slot switches (read-modify-write of `rev`).
    pub write_lock: Arc<Mutex<()>>,
    /// The game played now on this PC, shared by every game ([`Games`] keeps it up to date).
    pub now_playing: Arc<watch::Sender<Option<NowPlaying>>>,
    /// Signals active WebSocket sessions to close when the server stops or restarts.
    pub shutdown: watch::Receiver<bool>,
}

/// The game played now: its id (address `/g/<id>/`) and name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NowPlaying {
    pub id: String,
    pub name: String,
}

impl AppState {
    pub fn new(hub: Hub, packs: Vec<Pack>, active: Option<usize>, store: Option<WaypointStore>) -> Self {
        Self::with_packs(hub, Arc::new(packs), active, store)
    }

    /// The same, sharing one pack list between games.
    pub fn with_packs(hub: Hub, packs: Arc<Vec<Pack>>, active: Option<usize>, store: Option<WaypointStore>) -> Self {
        let now_playing = Arc::new(watch::channel(None).0);
        let shutdown = watch::channel(false).1;
        Self { hub, packs, active, store, write_lock: Arc::new(Mutex::new(())), now_playing, shutdown }
    }

    fn active_pack(&self) -> Option<&Pack> {
        self.active.and_then(|i| self.packs.get(i))
    }

    /// The saved state of one game and slot: the hub's copy when it is the one shown, else the file.
    fn current(&self, game_id: &str, slot: Option<&str>) -> WaypointState {
        let shown = self.hub.waypoints();
        if shown.game_id == game_id && shown.profile_slot.as_deref() == slot {
            return shown;
        }
        match &self.store {
            Some(store) => store.load(game_id, slot).unwrap_or_else(|e| {
                tracing::warn!("{e:#}");
                fresh(game_id, slot)
            }),
            None => fresh(game_id, slot),
        }
    }
}

fn fresh(game_id: &str, slot: Option<&str>) -> WaypointState {
    WaypointState { game_id: game_id.into(), profile_slot: slot.map(str::to_string), ..Default::default() }
}

/// Watch the frames and, when the game's save slot changes, show (and broadcast) that slot's waypoints.
pub fn spawn_slot_follower(st: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut frames = st.hub.subscribe_frames();
        loop {
            let want = frames.borrow_and_update().as_ref().map(|f| (f.game_id.clone(), f.session.profile_slot.clone()));
            let differs = |w: &WaypointState, game: &str, slot: &Option<String>| w.game_id != game || &w.profile_slot != slot;
            if let Some((game, slot)) = want
                && !game.is_empty()
                && differs(&st.hub.waypoints(), &game, &slot)
            {
                let _guard = st.write_lock.lock().await;
                if differs(&st.hub.waypoints(), &game, &slot) {
                    tracing::info!("waypoints: now {game} slot {}", slot.as_deref().unwrap_or("default"));
                    let next = st.current(&game, slot.as_deref());
                    st.hub.set_waypoints(next);
                }
            }
            if frames.changed().await.is_err() {
                return;
            }
        }
    })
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

#[derive(Deserialize)]
struct PostOpts {
    #[serde(default)]
    force: bool,
}

fn check_pin(p: &Pin) -> Result<(), String> {
    let long = |s: &Option<String>| s.as_ref().is_some_and(|s| s.chars().count() > MAX_TEXT);
    if p.id.is_empty() || p.id.chars().count() > MAX_TEXT || p.scene_id.chars().count() > MAX_TEXT {
        return Err("pin id or scene missing or too long".into());
    }
    if long(&p.label) || long(&p.kind) || long(&p.floor_id) || long(&p.marker_id) {
        return Err(format!("pin text longer than {MAX_TEXT} characters"));
    }
    if !p.coords.iter().all(|c| c.is_finite()) {
        return Err("pin coordinates must be numbers".into());
    }
    Ok(())
}

async fn post_waypoints(
    State(st): State<AppState>,
    axum::extract::Query(opts): axum::extract::Query<PostOpts>,
    Json(mut w): Json<WaypointState>,
) -> Response {
    if w.user_pins.len() > MAX_PINS {
        return (StatusCode::PAYLOAD_TOO_LARGE, format!("at most {MAX_PINS} pins")).into_response();
    }
    if w.found.len() > MAX_FOUND {
        return (StatusCode::PAYLOAD_TOO_LARGE, format!("at most {MAX_FOUND} found markers")).into_response();
    }
    if let Some(e) = w.user_pins.iter().chain(w.active_waypoint.iter()).find_map(|p| check_pin(p).err()) {
        return (StatusCode::UNPROCESSABLE_ENTITY, e).into_response();
    }
    if w.found.iter().any(|id| id.is_empty() || id.chars().count() > MAX_TEXT) {
        return (StatusCode::UNPROCESSABLE_ENTITY, "found marker id missing or too long").into_response();
    }
    w.found.sort();
    w.found.dedup();
    w.v = PROTOCOL_VERSION;
    if w.game_id.is_empty()
        && let Some(p) = st.active_pack()
    {
        w.game_id = p.bundle.manifest.game_id.clone();
    }

    let _guard = st.write_lock.lock().await;
    let current = st.current(&w.game_id, w.profile_slot.as_deref());
    if !opts.force && w.rev != current.rev {
        // Someone saved since this client last looked: send it the current state to redo its change on.
        return (StatusCode::CONFLICT, Json(current)).into_response();
    }
    w.rev = current.rev + 1;
    if let Some(store) = &st.store
        && let Err(e) = store.save(&w)
    {
        tracing::error!("saving waypoints: {e:#}");
        return (StatusCode::INTERNAL_SERVER_ERROR, "could not save waypoints").into_response();
    }
    // Only the slot being shown is broadcast; a write for another slot just lands in its file.
    let shown = st.hub.waypoints();
    if shown.game_id == w.game_id && shown.profile_slot == w.profile_slot {
        st.hub.set_waypoints(w.clone());
    }
    Json(w).into_response()
}

async fn ws_upgrade(State(st): State<AppState>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| ws_session(socket, st))
}

fn to_msg(m: &ServerMessage) -> ws::Message {
    ws::Message::Text(serde_json::to_string(m).unwrap_or_default().into())
}

fn now_playing_msg(np: Option<NowPlaying>) -> ws::Message {
    let (id, name) = np.map(|n| (n.id, n.name)).unzip();
    to_msg(&ServerMessage::NowPlaying { id, name })
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    while !*rx.borrow_and_update() {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn ws_session(mut socket: ws::WebSocket, st: AppState) {
    let mut shutdown = st.shutdown.clone();
    if *shutdown.borrow_and_update() {
        let _ = socket.send(ws::Message::Close(None)).await;
        return;
    }
    let mut frames = st.hub.subscribe_frames();
    let mut waypoints = st.hub.subscribe_waypoints();
    let mut playing = st.now_playing.subscribe();
    let game_id = st.active_pack().map(|p| p.bundle.manifest.game_id.clone());

    let mut hello = vec![to_msg(&ServerMessage::Hello { protocol: PROTOCOL_VERSION, game_id, now_ms: gameatlas_core::now_ms() })];
    if let Some(f) = frames.borrow_and_update().clone() {
        hello.push(to_msg(&ServerMessage::Frame { frame: f }));
    }
    hello.push(to_msg(&ServerMessage::Waypoints { waypoints: waypoints.borrow_and_update().clone() }));
    hello.push(now_playing_msg(playing.borrow_and_update().clone()));
    for m in hello {
        if socket.send(m).await.is_err() {
            return;
        }
    }

    loop {
        let msg = tokio::select! {
            _ = wait_shutdown(&mut shutdown) => {
                let _ = socket.send(ws::Message::Close(None)).await;
                return;
            }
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
            r = playing.changed() => {
                if r.is_err() { return; }
                now_playing_msg(playing.borrow_and_update().clone())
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

async fn web_asset(OriginalUri(original): OriginalUri, uri: Uri) -> Response {
    // `/g/<id>` without the slash: the page's relative links (`api/pack`, `ws`) need it.
    if uri.path() == "/" && !original.path().ends_with('/') {
        return Redirect::permanent(&format!("{}/", original.path())).into_response();
    }
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() || path.ends_with('/') { format!("{path}index.html") } else { path.to_string() };
    web_file(&path)
}

/// One embedded `web/` file.
fn web_file(path: &str) -> Response {
    match WebAssets::get(path) {
        Some(file) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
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
        let hub = Hub::new(WaypointState { game_id: "demo".into(), ..Default::default() });
        AppState::new(hub, vec![demo], Some(0), store)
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

    async fn post(app: Router, uri: &str, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
        let res = app
            .oneshot(
                Request::post(uri).header(header::CONTENT_TYPE, "application/json").body(Body::from(body.to_string())).unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
    }

    fn pin(id: &str) -> serde_json::Value {
        serde_json::json!({"id": id, "scene_id": "meadow", "coords": [1, 0, 2], "kind": "star"})
    }

    /// Two phones edit the same slot: the second one, still on the old revision, is refused with the current state.
    #[tokio::test]
    async fn stale_write_gets_conflict_and_current_state() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(Some(WaypointStore::new(dir.path())));
        let app = router(st.clone());
        let (s, a) = post(app.clone(), "/api/waypoints", serde_json::json!({"rev": 0, "user_pins": [pin("a")]})).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(a["rev"], 1);
        let (s, cur) = post(app.clone(), "/api/waypoints", serde_json::json!({"rev": 0, "found": ["m1"]})).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert_eq!(cur["rev"], 1);
        assert_eq!(cur["user_pins"][0]["id"], "a");
        // Redone on the current state, it goes through and keeps the other phone's pin.
        let (s, b) =
            post(app.clone(), "/api/waypoints", serde_json::json!({"rev": 1, "user_pins": [pin("a")], "found": ["m1", "m1"]})).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b["rev"], 2);
        assert_eq!(b["found"], serde_json::json!(["m1"]));
        assert_eq!(st.hub.waypoints().rev, 2);
        // `force` overwrites whatever is there.
        let (s, c) = post(app, "/api/waypoints?force=true", serde_json::json!({"rev": 0})).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(c["rev"], 3);
    }

    #[tokio::test]
    async fn bad_pins_are_refused() {
        let app = router(state(None));
        let mut p = pin("a");
        p["label"] = serde_json::json!("x".repeat(300));
        let (s, _) = post(app.clone(), "/api/waypoints", serde_json::json!({"user_pins": [p]})).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        let (s, _) = post(app, "/api/waypoints", serde_json::json!({"user_pins": [pin("")]})).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    }

    /// The shown waypoints follow the frame's save slot, and each slot keeps its own pins and ticks.
    #[tokio::test]
    async fn waypoints_follow_the_save_slot() {
        let dir = tempfile::tempdir().unwrap();
        let store = WaypointStore::new(dir.path());
        let mut saved = store.load("demo", Some("02")).unwrap();
        saved.found = vec!["m1".into()];
        saved.rev = 7;
        store.save(&saved).unwrap();

        let st = state(Some(store.clone()));
        let mut rx = st.hub.subscribe_waypoints();
        spawn_slot_follower(st.clone());
        let frame = |slot: &str| -> gameatlas_protocol::TelemetryFrame {
            serde_json::from_value(serde_json::json!({"game_id": "demo", "session": {"profile_slot": slot}})).unwrap()
        };
        let wait = async |rx: &mut tokio::sync::watch::Receiver<WaypointState>| {
            tokio::time::timeout(std::time::Duration::from_secs(2), rx.changed()).await.unwrap().unwrap();
            rx.borrow_and_update().clone()
        };
        st.hub.publish(frame("02"));
        let w = wait(&mut rx).await;
        assert_eq!((w.profile_slot.as_deref(), w.rev, w.found.len()), (Some("02"), 7, 1));

        // A pin dropped in slot 01 stays in slot 01.
        st.hub.publish(frame("01"));
        assert_eq!(wait(&mut rx).await.profile_slot.as_deref(), Some("01"));
        let body = serde_json::json!({"profile_slot": "01", "rev": 0, "user_pins": [pin("p")]});
        assert_eq!(post(router(st.clone()), "/api/waypoints", body).await.0, StatusCode::OK);
        wait(&mut rx).await;
        st.hub.publish(frame("02"));
        let w = wait(&mut rx).await;
        assert_eq!(w.profile_slot.as_deref(), Some("02"));
        assert!(w.user_pins.is_empty());
        assert_eq!(store.load("demo", Some("01")).unwrap().user_pins[0].id, "p");
    }

    #[tokio::test]
    async fn waypoints_are_saved_and_broadcast() {
        let dir = tempfile::tempdir().unwrap();
        let store = WaypointStore::new(dir.path());
        let st = state(Some(store.clone()));
        let mut rx = st.hub.subscribe_waypoints();
        // The shown slot (none yet): saved and broadcast.
        let (s, _) = post(router(st.clone()), "/api/waypoints", serde_json::json!({"user_pins": [pin("a")]})).await;
        assert_eq!(s, StatusCode::OK);
        rx.changed().await.unwrap();
        assert_eq!(rx.borrow_and_update().user_pins.len(), 1);
        assert_eq!(store.load("demo", None).unwrap().user_pins[0].id, "a");
        // Another slot: saved to its own file, not broadcast over the shown one.
        let (s, _) = post(router(st.clone()), "/api/waypoints", serde_json::json!({"profile_slot": "01", "user_pins": [pin("b")]})).await;
        assert_eq!(s, StatusCode::OK);
        assert!(!rx.has_changed().unwrap());
        assert_eq!(store.load("demo", Some("01")).unwrap().user_pins[0].id, "b");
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
        let hello = next().await;
        assert_eq!(hello["type"], "hello");
        assert!(hello["now_ms"].as_u64().unwrap() > 0);
        assert_eq!(next().await["type"], "waypoints");
        assert_eq!(next().await["type"], "now_playing");
        hub.publish(serde_json::from_str(r#"{"game_id":"demo","ts_ms":42}"#).unwrap());
        let f = next().await;
        assert_eq!(f["type"], "frame");
        assert_eq!(f["frame"]["ts_ms"], 42);
    }
}

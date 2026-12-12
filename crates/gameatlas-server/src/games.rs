//! Every game on this PC behind one address: one hub and collector per game, each game's page under
//! `/g/<id>/`, the game list at `/`, and which game is being played now.

use crate::address::{PublicUrl, QrCache};
use crate::config::{CollectorConfig, GameConfig, valid_id};
use crate::setup::{SetupBuildRequest, SetupManager, SetupRemoveRequest};
use crate::updater::{UpdateStatus, Updater};
use crate::{AppState, NowPlaying, router, spawn_slot_follower};
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    body::Body,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use gameatlas_core::{
    FileWatcherCollector, Hub, LongshotCollector, LongshotRules, MockCollector, Pack, SaveRules, StellarBladeCollector,
    TeamCherryCollector, TeamCherryRules, WaypointStore, WwhdCollector, load_pack, longshot, now_ms, spawn_collector, team_cherry, wwhd,
};
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// A game counts as played while its last live frame is at most this old.
pub const LIVE_FOR_MS: u64 = 10_000;

pub struct Game {
    /// The pack id: the game's address (`/g/<id>/`).
    pub id: String,
    pub name: String,
    pub collector: &'static str,
    pub state: AppState,
}

#[derive(Clone)]
pub struct Games {
    inner: Arc<Inner>,
}

struct Inner {
    games: Vec<Game>,
    /// The address phones open (`http://<LAN IP>:<port>/`).
    url: PublicUrl,
    qr: QrCache,
    live_for_ms: u64,
    now_playing: Arc<watch::Sender<Option<NowPlaying>>>,
    updater: Updater,
    setup: SetupManager,
}

impl Games {
    /// Set up one hub per game (its pack from `packs`, or from the game's `pack_path`), start every collector,
    /// the slot followers and the now-playing tracker.
    pub fn start(configs: &[GameConfig], packs: Vec<Pack>, store: Option<WaypointStore>, url: impl Into<PublicUrl>) -> Result<Self> {
        let tmp = std::env::temp_dir().join("gameatlas-test-setup");
        Self::start_with_setup(configs, packs, store, url.into(), LIVE_FOR_MS, Updater::disabled(), SetupManager::disabled(tmp.clone(), tmp))
    }

    pub fn start_hub(
        configs: &[GameConfig],
        packs: Vec<Pack>,
        store: Option<WaypointStore>,
        url: impl Into<PublicUrl>,
        updater: Updater,
    ) -> Result<Self> {
        let tmp = std::env::temp_dir().join("gameatlas-test-setup");
        Self::start_with_setup(configs, packs, store, url.into(), LIVE_FOR_MS, updater, SetupManager::disabled(tmp.clone(), tmp))
    }

    /// [`Games::start`] with another live window (tests).
    pub fn start_with(
        configs: &[GameConfig],
        packs: Vec<Pack>,
        store: Option<WaypointStore>,
        url: PublicUrl,
        live_for_ms: u64,
    ) -> Result<Self> {
        let tmp = std::env::temp_dir().join("gameatlas-test-setup");
        Self::start_with_setup(configs, packs, store, url, live_for_ms, Updater::disabled(), SetupManager::disabled(tmp.clone(), tmp))
    }

    pub fn start_with_setup(
        configs: &[GameConfig],
        mut packs: Vec<Pack>,
        store: Option<WaypointStore>,
        url: PublicUrl,
        live_for_ms: u64,
        updater: Updater,
        setup: SetupManager,
    ) -> Result<Self> {
        // Each id becomes a route (`/g/<id>/`): one that can't (a pack folder named oddly) is left out, not a crash.
        let configs: Vec<&GameConfig> = configs
            .iter()
            .filter(|c| {
                let ok = valid_id(&c.pack);
                if !ok {
                    tracing::warn!("game `{}` left out: an id may only hold letters, digits, -, _ and .", c.pack);
                }
                ok
            })
            .collect();
        for c in &configs {
            if let Some(dir) = &c.pack_path {
                let p = load_pack(dir).with_context(|| format!("loading pack {}", dir.display()))?;
                if p.id() != c.pack {
                    anyhow::bail!("{} holds pack `{}`, not `{}`", dir.display(), p.id(), c.pack);
                }
                packs.retain(|q| q.id() != c.pack);
                packs.push(p);
            }
        }
        let packs = Arc::new(packs);
        let now_playing = Arc::new(watch::channel(None).0);
        let mut games = Vec::new();
        for c in &configs {
            let active = packs.iter().position(|p| p.id() == c.pack);
            let pack = active.map(|i| &packs[i]);
            if pack.is_none() {
                tracing::warn!("game {}: no pack `{}` found, its page will have no map", c.pack, c.pack);
            }
            let game_id = pack.map(|p| p.bundle.manifest.game_id.clone()).unwrap_or_else(|| c.pack.clone());
            let initial = match &store {
                Some(s) => s.load(&game_id, None).unwrap_or_else(|e| {
                    tracing::warn!("{e:#}");
                    Default::default()
                }),
                None => Default::default(),
            };
            let initial = gameatlas_protocol::WaypointState { game_id: game_id.clone(), ..initial };
            let hub = Hub::new(initial);
            spawn_game_collector(&c.pack, &c.collector, pack, &hub, &url)?;
            let mut state = AppState::with_packs(hub, packs.clone(), active, store.clone());
            state.now_playing = now_playing.clone();
            state.shutdown = updater.subscribe_shutdown();
            spawn_slot_follower(state.clone());
            let name = pack.map(|p| p.bundle.manifest.name.clone()).unwrap_or_else(|| c.pack.clone());
            tracing::info!("game {} ({name}): collector {}", c.pack, c.collector.name());
            games.push(Game { id: c.pack.clone(), name, collector: c.collector.name(), state });
        }
        let me = Self { inner: Arc::new(Inner { games, url, qr: QrCache::default(), live_for_ms, now_playing, updater, setup }) };
        spawn_now_playing(me.clone());
        Ok(me)
    }

    pub fn list(&self) -> &[Game] {
        &self.inner.games
    }

    /// The address phones open, as it is now.
    pub fn url(&self) -> String {
        self.inner.url.get()
    }

    /// The game being played now, as last worked out by the tracker.
    pub fn now_playing(&self) -> Option<NowPlaying> {
        self.inner.now_playing.borrow().clone()
    }

    /// When each game last sent a live frame (this PC's clock, ms).
    fn live_times(&self) -> Vec<Option<u64>> {
        self.inner.games.iter().map(|g| live_time(&g.state.hub)).collect()
    }

    fn recompute(&self) {
        let now = now_ms();
        let times = self.live_times();
        let current = self.now_playing().and_then(|np| self.inner.games.iter().position(|g| g.id == np.id));
        let next = pick_now_playing(current, &times, now, self.inner.live_for_ms)
            .map(|i| NowPlaying { id: self.inner.games[i].id.clone(), name: self.inner.games[i].name.clone() });
        self.inner.now_playing.send_if_modified(|np| {
            if *np == next {
                return false;
            }
            match &next {
                Some(n) => tracing::info!("now playing: {} ({})", n.id, n.name),
                None => tracing::info!("now playing: nothing"),
            }
            *np = next;
            true
        });
    }
}

/// When the game last sent a live frame (not a save read); kept after the game closes, for "played X ago".
fn live_time(hub: &Hub) -> Option<u64> {
    hub.last_live_ms()
}

/// The game played now: the one shown stays while it is live (two games sending at once don't flip back and
/// forth), else the newest live one, else none.
pub fn pick_now_playing(current: Option<usize>, times: &[Option<u64>], now: u64, live_for_ms: u64) -> Option<usize> {
    let live = |i: usize| times.get(i).copied().flatten().filter(|t| now.saturating_sub(*t) <= live_for_ms);
    if let Some(c) = current
        && live(c).is_some()
    {
        return Some(c);
    }
    (0..times.len()).filter_map(|i| live(i).map(|t| (t, i))).max_by_key(|&(t, i)| (t, std::cmp::Reverse(i))).map(|(_, i)| i)
}

fn spawn_now_playing(games: Games) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // Frames come in many times a second; a check every half second is plenty and also notices a game going quiet.
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if Arc::strong_count(&games.inner) == 1 {
                return; // the server is gone
            }
            games.recompute();
        }
    })
}

fn spawn_game_collector(id: &str, c: &CollectorConfig, pack: Option<&Pack>, hub: &Hub, url: &PublicUrl) -> Result<()> {
    match c {
        CollectorConfig::None => {}
        CollectorConfig::Mock => {
            let Some(p) = pack else { anyhow::bail!("a mock collector needs a pack") };
            spawn_collector(MockCollector::new(p.bundle.clone()), hub.clone());
        }
        CollectorConfig::TelemetryFile { telemetry_file } => {
            spawn_collector(FileWatcherCollector::new(telemetry_file), hub.clone());
        }
        CollectorConfig::Longshot { socket } => {
            let socket = longshot::socket_path(socket.as_deref().filter(|s| !s.as_os_str().is_empty()));
            let rules = match pack {
                Some(p) => LongshotRules::load(&p.dir)?.unwrap_or_default(),
                None => {
                    tracing::warn!("no {} pack: the map stays empty (build one with gameatlas-pack-oot-longshot)", longshot::GAME_ID);
                    LongshotRules::default()
                }
            };
            let north = pack.map(|p| p.bundle.manifest.north).unwrap_or_default();
            spawn_collector(LongshotCollector::new(socket, rules, north), hub.clone());
        }
        CollectorConfig::StellarBlade { telemetry_file, save_dir, slot } => {
            let rules = match pack {
                Some(p) => SaveRules::load(&p.dir)?.unwrap_or_else(|| {
                    tracing::warn!("{id}: the pack has no save_rules.toml: only items and cans will show as done");
                    Default::default()
                }),
                None => SaveRules::default(),
            };
            spawn_collector(StellarBladeCollector::new(telemetry_file, save_dir, *slot).with_rules(rules), hub.clone());
        }
        CollectorConfig::TeamCherry { game, telemetry_file, save_dir, slot } => {
            // Without its pack this one game has no collector; the other games carry on.
            let Some(p) = pack else {
                tracing::warn!("{id}: no live data: build its pack with gameatlas-pack-{game} (the collector needs save_rules.toml and rooms.json)");
                return Ok(());
            };
            let rules = match TeamCherryRules::load(&p.dir) {
                Ok(Some(r)) => r,
                Ok(None) => {
                    tracing::warn!("{id}: the pack has no save_rules.toml: no live data (build the pack again)");
                    return Ok(());
                }
                Err(e) => {
                    tracing::warn!("{id}: {e:#}: no live data");
                    return Ok(());
                }
            };
            let rooms = team_cherry::Rooms::load(&p.dir)?.unwrap_or_else(|| {
                tracing::warn!("{id}: the pack has no rooms.json: no position unless the mod sends map_x/map_y");
                Default::default()
            });
            spawn_collector(TeamCherryCollector::new(telemetry_file, save_dir, *slot, rules, rooms), hub.clone());
        }
        CollectorConfig::Wwhd { live, save, slot, qr } => {
            let stages = match pack {
                Some(p) => wwhd::load_stages(&p.dir)?.unwrap_or_default(),
                None => {
                    tracing::warn!("no {} pack: build one with gameatlas-pack-wwhd", wwhd::GAME_ID);
                    Default::default()
                }
            };
            // The in-game QR goes in the mod's Data folder (where it writes live.bin), only if that exists.
            if *qr {
                match live.parent().filter(|d| d.is_dir()) {
                    None => tracing::warn!("{id}: no Phone Map QR mod folder for {}: in-game QR not written", live.display()),
                    Some(mod_data) => spawn_wwhd_qr(id.to_string(), url.clone(), mod_data.to_path_buf()),
                }
            }
            spawn_collector(WwhdCollector::new(live, save).with_stages(stages).with_slot(*slot), hub.clone());
        }
    }
    Ok(())
}

/// Keep the in-game QR on this server's current address: written at start, and again when the LAN address
/// changes (checked every 30 s).
fn spawn_wwhd_qr(id: String, url: PublicUrl, mod_data: std::path::PathBuf) {
    tokio::spawn(async move {
        let mut written: Option<String> = None;
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            tick.tick().await;
            let now = url.get();
            if written.as_deref() == Some(now.as_str()) {
                continue;
            }
            match crate::wwhd_qr::publish(&now, &mod_data) {
                Ok(name) => {
                    tracing::info!("{id}: in-game QR {name} ({now}) in {}", mod_data.display());
                    written = Some(now);
                }
                Err(e) => tracing::warn!("{id}: in-game QR: {e:#}"),
            }
        }
    });
}

/// The whole server: `/` the game list, `/api/games`, `/api/update*`, `/qr.svg`, and each game under `/g/<id>/`.
pub fn hub_router(games: Games) -> Router {
    let mut r = Router::new()
        .route("/", get(games_page))
        .route("/setup", get(setup_page))
        .route("/api/games", get(list_games))
        .route("/api/setup", get(get_setup))
        .route("/api/setup/build", post(post_setup_build))
        .route("/api/setup/remove", post(post_setup_remove))
        .route("/api/setup/restart", post(post_setup_restart))
        .route("/api/update", get(get_update))
        .route("/api/update/check", post(post_update_check))
        .route("/api/update/apply", post(post_update_apply))
        .route("/qr.svg", get(qr))
        .with_state(games.clone());
    for g in games.list() {
        // `nest` doesn't match the bare `/g/<id>/` (an empty tail), so the page gets its own route.
        r = r
            .route(&format!("/g/{}/", g.id), get(|| async { crate::web_file("index.html") }))
            .nest(&format!("/g/{}", g.id), router(g.state.clone()));
    }
    r.fallback(get(crate::web_asset))
}

async fn games_page() -> Response {
    crate::web_file("games.html")
}

async fn setup_page() -> Response {
    crate::web_file("setup.html")
}

async fn qr(State(games): State<Games>) -> Response {
    let svg = games.inner.qr.svg(&games.url());
    if svg.is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }
    ([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "no-cache")], Body::from(svg)).into_response()
}

#[derive(Serialize)]
struct GameInfo<'a> {
    id: &'a str,
    name: &'a str,
    game_id: Option<&'a str>,
    collector: &'a str,
    has_pack: bool,
    /// Sending live frames now.
    live: bool,
    /// When it last sent a live frame (server clock, ms).
    last_live_ms: Option<u64>,
}

/// The games, the one played now first, then by when each was last played, then in config order.
async fn list_games(State(games): State<Games>) -> impl IntoResponse {
    let now = now_ms();
    let times = games.live_times();
    let playing = games.now_playing().map(|n| n.id);
    let mut list: Vec<(usize, GameInfo)> = games
        .list()
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let pack = g.state.active.and_then(|a| g.state.packs.get(a));
            let t = times[i];
            (
                i,
                GameInfo {
                    id: &g.id,
                    name: &g.name,
                    game_id: pack.map(|p| p.bundle.manifest.game_id.as_str()),
                    collector: g.collector,
                    has_pack: pack.is_some(),
                    live: t.is_some_and(|t| now.saturating_sub(t) <= games.inner.live_for_ms),
                    last_live_ms: t,
                },
            )
        })
        .collect();
    list.sort_by_key(|(i, g)| (playing.as_deref() != Some(g.id), std::cmp::Reverse(g.last_live_ms), *i));
    let list: Vec<GameInfo> = list.into_iter().map(|(_, g)| g).collect();
    Json(serde_json::json!({ "url": games.url(), "now_ms": now, "now_playing": playing, "games": list }))
}

async fn get_setup(State(games): State<Games>) -> impl IntoResponse {
    let ov = games.inner.setup.overview().await;
    let np = games.now_playing();
    Json(serde_json::json!({
        "config_path": ov.config_path,
        "packs_dir": ov.packs_dir,
        "games": ov.games,
        "job": ov.job,
        "playing": np.is_some(),
        "playing_name": np.map(|n| n.name),
    }))
}

async fn post_setup_build(
    headers: HeaderMap,
    State(games): State<Games>,
    Json(req): Json<SetupBuildRequest>,
) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }
    match games.inner.setup.start_build(req).await {
        Ok(job) => (StatusCode::ACCEPTED, Json(job)).into_response(),
        Err((true, msg)) => (StatusCode::CONFLICT, msg).into_response(),
        Err((false, msg)) => (StatusCode::UNPROCESSABLE_ENTITY, msg).into_response(),
    }
}

async fn post_setup_remove(
    headers: HeaderMap,
    State(games): State<Games>,
    Json(req): Json<SetupRemoveRequest>,
) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }
    match games.inner.setup.remove_game(&req.game).await {
        Ok(job) => Json(job).into_response(),
        Err(e) => (StatusCode::CONFLICT, format!("{e:#}")).into_response(),
    }
}

async fn post_setup_restart(
    headers: HeaderMap,
    Query(opts): Query<ApplyOpts>,
    State(games): State<Games>,
) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }
    if !opts.force
        && let Some(np) = games.now_playing()
    {
        return (StatusCode::CONFLICT, format!("{} is currently playing — finish playing before restarting.", np.name)).into_response();
    }
    let up = games.inner.updater.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        up.trigger_restart();
    });
    Json(serde_json::json!({ "ok": true, "restarting": true })).into_response()
}

#[derive(Serialize)]
struct UpdatePayload {
    #[serde(flatten)]
    status: UpdateStatus,
    enabled: bool,
    playing: bool,
    playing_name: Option<String>,
}

#[derive(Deserialize)]
struct ApplyOpts {
    #[serde(default)]
    force: bool,
}

fn same_origin(headers: &HeaderMap) -> bool {
    if headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.eq_ignore_ascii_case("cross-site"))
    {
        return false;
    }
    let Some(orig) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Ok(url) = reqwest::Url::parse(orig) else {
        return false;
    };
    let Some(orig_host) = url.host_str() else {
        return false;
    };
    let orig_authority = match url.port() {
        Some(p) => format!("{orig_host}:{p}"),
        None => orig_host.to_string(),
    };
    orig_authority.eq_ignore_ascii_case(host)
}

fn update_payload(games: &Games, status: UpdateStatus) -> UpdatePayload {
    let np = games.now_playing();
    UpdatePayload { status, enabled: games.inner.updater.is_enabled(), playing: np.is_some(), playing_name: np.map(|n| n.name) }
}

async fn get_update(State(games): State<Games>) -> impl IntoResponse {
    let status = games.inner.updater.status().await;
    Json(update_payload(&games, status))
}

async fn post_update_check(headers: HeaderMap, State(games): State<Games>) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }
    if !games.inner.updater.is_enabled() {
        return (StatusCode::FORBIDDEN, "Updates are disabled in config.toml.").into_response();
    }
    let status = games.inner.updater.check().await;
    Json(update_payload(&games, status)).into_response()
}

async fn post_update_apply(
    headers: HeaderMap,
    Query(opts): Query<ApplyOpts>,
    State(games): State<Games>,
) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }
    if !opts.force
        && let Some(np) = games.now_playing()
    {
        return (StatusCode::CONFLICT, format!("{} is currently playing — finish playing before updating.", np.name)).into_response();
    }
    match games.inner.updater.apply().await {
        Ok(res) => {
            let up = games.inner.updater.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                up.trigger_restart();
            });
            Json(serde_json::json!({
                "ok": true,
                "version": res.version,
                "updated_binaries": res.updated_binaries,
                "restarting": true,
            }))
            .into_response()
        }
        Err(e) => (StatusCode::BAD_GATEWAY, format!("{e:#}")).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_playing_sticks_while_live_then_moves_to_the_newest() {
        let w = 1000;
        // Nothing sent yet, or only long ago.
        assert_eq!(pick_now_playing(None, &[None, Some(1)], 10_000, w), None);
        // The newest live one.
        assert_eq!(pick_now_playing(None, &[Some(9_500), Some(9_900)], 10_000, w), Some(1));
        // The current one stays while live, even if another is newer.
        assert_eq!(pick_now_playing(Some(0), &[Some(9_500), Some(9_900)], 10_000, w), Some(0));
        // Once it goes quiet, the other takes over.
        assert_eq!(pick_now_playing(Some(0), &[Some(8_000), Some(9_900)], 10_000, w), Some(1));
        // Same time: the first in the config wins.
        assert_eq!(pick_now_playing(None, &[Some(9_900), Some(9_900)], 10_000, w), Some(0));
    }

    use crate::config::Config;
    use axum::http::Request;
    use futures_util::StreamExt;
    use gameatlas_core::discover_packs;
    use gameatlas_protocol::TelemetryFrame;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    /// A packs folder holding the demo pack twice: `demo` and `demo2` (its own game id).
    fn two_packs() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/demo");
        for (id, name) in [("demo", "Demo one"), ("demo2", "Demo two")] {
            let to = dir.path().join(id);
            std::fs::create_dir_all(to.join("layers")).unwrap();
            for f in std::fs::read_dir(demo.join("layers")).unwrap() {
                let f = f.unwrap();
                std::fs::copy(f.path(), to.join("layers").join(f.file_name())).unwrap();
            }
            std::fs::copy(demo.join("markers.json"), to.join("markers.json")).unwrap();
            let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(demo.join("manifest.json")).unwrap()).unwrap();
            m["id"] = id.into();
            m["game_id"] = id.into();
            m["name"] = name.into();
            std::fs::write(to.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        }
        dir
    }

    fn start(packs: &std::path::Path, toml: &str, live_for_ms: u64) -> Games {
        let cfg = Config::parse(toml).unwrap();
        let store = WaypointStore::new(packs.join("state"));
        Games::start_with(&cfg.games, discover_packs(packs).unwrap(), Some(store), "http://192.0.2.7:8791/".into(), live_for_ms)
            .unwrap()
    }

    async fn get(app: &Router, uri: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let res = app.clone().oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
        let (parts, body) = res.into_parts();
        (parts.status, parts.headers, body.collect().await.unwrap().to_bytes().to_vec())
    }

    async fn get_json(app: &Router, uri: &str) -> serde_json::Value {
        let (s, _, body) = get(app, uri).await;
        assert_eq!(s, StatusCode::OK, "{uri}");
        serde_json::from_slice(&body).unwrap()
    }

    /// Wait (up to 3 s) until `f` holds.
    async fn until(mut f: impl AsyncFnMut() -> bool) {
        for _ in 0..60 {
            if f().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out");
    }

    #[tokio::test]
    async fn two_mock_games_at_once() {
        let packs = two_packs();
        let games = start(packs.path(), "[[game]]\npack = \"demo\"\ncollector = \"mock\"\n[[game]]\npack = \"demo2\"\ncollector = \"mock\"", LIVE_FOR_MS);
        let app = hub_router(games.clone());

        // Each game's page and API under its own address, each fed by its own collector.
        for id in ["demo", "demo2"] {
            let (s, _, body) = get(&app, &format!("/g/{id}/")).await;
            assert_eq!(s, StatusCode::OK);
            assert!(String::from_utf8_lossy(&body).contains("id=\"map\""));
            assert_eq!(get_json(&app, &format!("/g/{id}/api/pack")).await["manifest"]["id"], id);
            let uri = format!("/g/{id}/api/state");
            until(async || get_json(&app, &uri).await["frame"]["game_id"] == id).await;
            assert_eq!(get_json(&app, &uri).await["waypoints"]["game_id"], id);
            let (s, _, _) = get(&app, &format!("/g/{id}/api/packs/{id}/assets/layers/tower-1f.svg")).await;
            assert_eq!(s, StatusCode::OK);
        }
        // Without the slash: sent to the slash, so the page's relative links work.
        let (s, h, _) = get(&app, "/g/demo2").await;
        assert_eq!((s, h[header::LOCATION].to_str().unwrap()), (StatusCode::PERMANENT_REDIRECT, "/g/demo2/"));
        assert_eq!(get(&app, "/g/nope/").await.0, StatusCode::NOT_FOUND);

        // The list: both, one of them playing now and first.
        until(async || !get_json(&app, "/api/games").await["now_playing"].is_null()).await;
        let list = get_json(&app, "/api/games").await;
        assert_eq!(list["url"], "http://192.0.2.7:8791/");
        let g = list["games"].as_array().unwrap();
        assert_eq!(g.len(), 2);
        assert_eq!(g[0]["id"], list["now_playing"]);
        assert!(g.iter().all(|g| g["live"] == true && g["has_pack"] == true && g["collector"] == "mock"));

        // The root page, the shared web files, and the QR of the address.
        let (s, _, body) = get(&app, "/").await;
        assert_eq!(s, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("games.js"));
        assert_eq!(get(&app, "/app.css").await.0, StatusCode::OK);
        let (s, h, body) = get(&app, "/qr.svg").await;
        assert_eq!((s, h[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "image/svg+xml"));
        assert!(String::from_utf8_lossy(&body).contains("<svg"));
    }

    #[tokio::test]
    async fn a_game_without_its_pack_or_with_a_bad_id_leaves_the_others_running() {
        let packs = two_packs();
        let dir = tempfile::tempdir().unwrap();
        let games = vec![
            GameConfig { pack: "demo".into(), pack_path: None, collector: CollectorConfig::Mock },
            // A Hollow Knight game whose pack isn't built yet: its page, no collector.
            GameConfig {
                pack: "hollow-knight".into(),
                pack_path: None,
                collector: CollectorConfig::TeamCherry {
                    game: "hollow-knight",
                    telemetry_file: dir.path().join("hk.json"),
                    save_dir: dir.path().to_path_buf(),
                    slot: None,
                },
            },
            // An id that can't be an address (no-config mode takes pack folder names as they are).
            GameConfig { pack: "bad/{id}".into(), pack_path: None, collector: CollectorConfig::None },
        ];
        let g = Games::start(&games, discover_packs(packs.path()).unwrap(), None, "http://192.0.2.7:8791/").unwrap();
        let ids: Vec<&str> = g.list().iter().map(|g| g.id.as_str()).collect();
        assert_eq!(ids, ["demo", "hollow-knight"]);
        let app = hub_router(g);
        assert_eq!(get(&app, "/g/hollow-knight/").await.0, StatusCode::OK);
        until(async || get_json(&app, "/g/demo/api/state").await["frame"]["game_id"] == "demo").await;
    }

    fn frame(game: &str, source: &str) -> TelemetryFrame {
        serde_json::from_value(serde_json::json!({
            "game_id": game, "source": source, "ts_ms": now_ms(),
            "location": {"scene_id": "meadow", "coords": [0.0, 0.0, 0.0]}
        }))
        .unwrap()
    }

    /// The page of one game hears when another game starts being played, and the list puts it first.
    #[tokio::test]
    async fn now_playing_follows_the_game_being_played() {
        let packs = two_packs();
        let games = start(packs.path(), "[[game]]\npack = \"demo\"\n[[game]]\npack = \"demo2\"", 400);
        let (a, b) = (games.list()[0].state.hub.clone(), games.list()[1].state.hub.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = hub_router(games.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        // Connected to demo2's page; nothing played yet.
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/g/demo2/ws")).await.unwrap();
        let mut now_playing = async || -> serde_json::Value {
            loop {
                let m = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
                let v: serde_json::Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
                if v["type"] == "now_playing" {
                    return v;
                }
            }
        };
        assert!(now_playing().await["id"].is_null());

        // A save read is not playing.
        a.publish(frame("demo", "save_watcher"));
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(games.now_playing().is_none());

        // demo is played: demo2's page is told.
        a.publish(frame("demo", "file"));
        let m = now_playing().await;
        assert_eq!((m["id"].as_str(), m["name"].as_str()), (Some("demo"), Some("Demo one")));

        // demo2 starts while demo still sends: demo stays (no flip-flopping)...
        let feed = |hub: Hub, game: &'static str| {
            tokio::spawn(async move {
                for _ in 0..40 {
                    hub.publish(frame(game, "mod_bridge"));
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
        };
        let fa = feed(a.clone(), "demo");
        let fb = feed(b.clone(), "demo2");
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(games.now_playing().unwrap().id, "demo");
        // ...until demo goes quiet; then demo2 is playing, and first in the list.
        fa.abort();
        let m = now_playing().await;
        assert_eq!(m["id"], "demo2");
        let list = get_json(&hub_router(games.clone()), "/api/games").await;
        assert_eq!((list["games"][0]["id"].as_str(), list["games"][1]["id"].as_str()), (Some("demo2"), Some("demo")));
        // Both quiet: nothing playing; the list still puts the last played first.
        fb.await.unwrap();
        assert!(now_playing().await["id"].is_null());
        let list = get_json(&hub_router(games.clone()), "/api/games").await;
        assert_eq!(list["games"][0]["id"], "demo2");
        assert_eq!(list["games"][0]["live"], false);
    }

    #[tokio::test]
    async fn a_game_without_its_pack_still_runs() {
        let packs = two_packs();
        let games = start(packs.path(), "[[game]]\npack = \"missing\"", LIVE_FOR_MS);
        let app = hub_router(games);
        assert_eq!(get(&app, "/g/missing/api/pack").await.0, StatusCode::NOT_FOUND);
        let list = get_json(&app, "/api/games").await;
        assert_eq!((list["games"][0]["name"].as_str(), list["games"][0]["has_pack"].as_bool()), (Some("missing"), Some(false)));
    }

    #[tokio::test]
    async fn update_routes_enforce_origin_and_playing_guard() {
        let packs = two_packs();
        let games = start(packs.path(), "[[game]]\npack = \"demo\"\ncollector = \"mock\"", LIVE_FOR_MS);
        let app = hub_router(games.clone());

        let u = get_json(&app, "/api/update").await;
        assert_eq!(u["current_version"], crate::updater::CURRENT_VERSION);
        assert_eq!(u["has_update"], false);

        // Cross-origin POSTs must be rejected
        let res = app
            .clone()
            .oneshot(
                Request::post("/api/update/check")
                    .header(header::HOST, "192.0.2.7:8791")
                    .header(header::ORIGIN, "http://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);

        let res = app
            .clone()
            .oneshot(
                Request::post("/api/update/check")
                    .header(header::HOST, "192.0.2.7:8791")
                    .header("sec-fetch-site", "cross-site")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);

        // Wait for mock collector to mark demo as playing, then ensure /api/update/apply returns 409 Conflict
        until(async || !get_json(&app, "/api/games").await["now_playing"].is_null()).await;
        let res = app
            .clone()
            .oneshot(
                Request::post("/api/update/apply")
                    .header(header::HOST, "192.0.2.7:8791")
                    .header(header::ORIGIN, "http://192.0.2.7:8791")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn restart_signal_closes_open_websocket_and_exits_serve() {
        let packs = two_packs();
        let cfg = Config::parse("[[game]]\npack = \"demo\"\ncollector = \"none\"").unwrap();
        let updater = Updater::new(Default::default());
        let games = Games::start_hub(
            &cfg.games,
            discover_packs(packs.path()).unwrap(),
            None,
            "http://192.0.2.7:8791/",
            updater.clone(),
        )
        .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut shutdown_rx = updater.subscribe_shutdown();
        let srv = tokio::spawn(async move {
            axum::serve(listener, hub_router(games))
                .with_graceful_shutdown(async move {
                    while !*shutdown_rx.borrow_and_update() {
                        if shutdown_rx.changed().await.is_err() {
                            break;
                        }
                    }
                })
                .await
        });

        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/g/demo/ws")).await.unwrap();
        let first = tokio::time::timeout(Duration::from_secs(2), ws.next()).await.unwrap().unwrap().unwrap();
        assert!(first.to_text().unwrap().contains("\"hello\""));

        updater.trigger_restart();
        let res = tokio::time::timeout(Duration::from_secs(2), srv).await.unwrap().unwrap();
        assert!(res.is_ok());
        assert!(updater.should_restart());
    }

    #[tokio::test]
    async fn setup_routes_serve_overview_and_enforce_same_origin() {
        let packs = two_packs();
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        Config::parse(
            r#"
            [update]
            github_token = "ghp_super_secret"
            "#,
        )
        .unwrap()
        .save(&cfg_path)
        .unwrap();
        let setup = SetupManager::new(cfg_path, packs.path().to_path_buf(), dir.path().to_path_buf());
        let games = Games::start_with_setup(
            &[],
            discover_packs(packs.path()).unwrap(),
            None,
            "http://192.0.2.7:8791/".into(),
            LIVE_FOR_MS,
            Updater::disabled(),
            setup,
        )
        .unwrap();
        let app = hub_router(games);

        let (s, _, body) = get(&app, "/setup").await;
        assert_eq!(s, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("setup.js"));

        let ov = get_json(&app, "/api/setup").await;
        assert_eq!(ov["games"].as_array().unwrap().len(), 5);
        assert!(!ov.to_string().contains("ghp_super_secret"), "token leaked in /api/setup");

        let res = app
            .clone()
            .oneshot(
                Request::post("/api/setup/build")
                    .header(header::HOST, "192.0.2.7:8791")
                    .header(header::ORIGIN, "http://evil.example")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"game":"oot-longshot"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }
}


//! Live collector for Longshot (the Ocarina of Time recompilation) over its control bridge
//! (`HOS_CONTROL`: newline-delimited JSON on a same-user Unix socket, or a named pipe on Windows).
//!
//! The bridge is opt-in: one line `HOS_CONTROL=longshot.sock` in the game folder's `longshot_env.txt` opens
//! `<game folder>/longshot.sock` (Windows: `\\.\pipe\longshot.sock`). The collector reconnects while the game starts,
//! stops and restarts, and never sends anything but `saves` and `subscribe`.
//!
//! Per-pack knowledge (which floor a dungeon room is on, which save flags mark a marker collected) comes from the
//! pack's `longshot.json` ([`LongshotRules`]), written by `gameatlas-pack-oot-longshot`.

use crate::{Collector, Hub, geo, now_ms};
use anyhow::{Context, Result};
use gameatlas_protocol::{Location, North, Progress, Session, Source, TelemetryFrame};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

pub const GAME_ID: &str = "oot-longshot";
/// File name of the rules inside a pack folder.
pub const RULES_FILE: &str = "longshot.json";
/// Flag names the bridge accepts per subscription.
const MAX_FLAGS: usize = 64;
/// The Int flag holding the dungeon room index (MurmurHash3 `0x9b529f63`).
const ROOM_FLAG: &str = "DungeonRoom";
/// Flags that change on every sample (timers): never useful as hints.
const NOISY_HASHES: [&str; 2] = ["0xe53eb6d1", "0xe573f564"];

/// `longshot.json`: what the collector needs to know about the pack's scenes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LongshotRules {
    /// Keyed by GameAtlas scene id (the bridge's map name without `_Child` / `_Adult`).
    #[serde(default)]
    pub scenes: BTreeMap<String, SceneRules>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SceneRules {
    /// Dungeons: the floor ids of each room, indexed by the `DungeonRoom` value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rooms: Vec<Vec<String>>,
    /// Save flags (GameData names) to read while in this scene, mapped to the progress flag they set when nonzero.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub flags: BTreeMap<String, String>,
}

impl LongshotRules {
    pub fn load(pack_dir: &Path) -> Result<Option<Self>> {
        let path = pack_dir.join(RULES_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Some(serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?))
    }
}

/// Split a bridge map name into the GameAtlas scene id and the era it names, if any.
/// `HyruleField_Child` -> (`HyruleField`, Some(`child`)); `FireTemple` -> (`FireTemple`, None).
pub fn split_map(map: &str) -> (&str, Option<&'static str>) {
    if let Some(s) = map.strip_suffix("_Child") {
        (s, Some("child"))
    } else if let Some(s) = map.strip_suffix("_Adult") {
        (s, Some("adult"))
    } else {
        (map, None)
    }
}

/// Where the bridge listens when the user names a game folder, a socket, or nothing.
pub fn socket_path(arg: Option<&Path>) -> PathBuf {
    match arg {
        Some(p) if p.is_dir() => p.join("longshot.sock"),
        Some(p) => p.to_path_buf(),
        None if cfg!(windows) => PathBuf::from(r"\\.\pipe\longshot.sock"),
        None => PathBuf::from("longshot.sock"),
    }
}

/// Turns bridge events into frames. Kept free of I/O so it can be tested with recorded events.
#[derive(Debug, Default)]
pub struct Translator {
    rules: LongshotRules,
    north: North,
    /// Progress flags seen set during this connection (they are only read while in their scene).
    collected: BTreeSet<String>,
    /// Newest save slot, from `saves` (what Continue loads).
    pub slot: Option<String>,
    /// Map name from the last `map` event or sample.
    pub map: Option<String>,
    pub state: Option<String>,
}

impl Translator {
    pub fn new(rules: LongshotRules, north: North) -> Self {
        Self { rules, north, ..Default::default() }
    }

    /// Flag names to subscribe to while on `map` (the room index first; at most 64).
    pub fn flags_for(&self, map: Option<&str>) -> Vec<String> {
        let mut out = vec![ROOM_FLAG.to_string()];
        if let Some(scene) = map.map(|m| split_map(m).0).and_then(|s| self.rules.scenes.get(s)) {
            out.extend(scene.flags.keys().take(MAX_FLAGS - 1).cloned());
        }
        out
    }

    /// Forget everything tied to one game session (new connection or another save).
    pub fn reset(&mut self) {
        self.collected.clear();
        self.map = None;
        self.state = None;
    }

    /// Note the newest slot from a `saves` reply. Returns true if it changed.
    pub fn on_saves(&mut self, reply: &Value) -> bool {
        let slot = reply["slots"]
            .as_array()
            .and_then(|s| s.iter().find(|x| x["newest"].as_bool() == Some(true)))
            .and_then(|s| s["slot"].as_str())
            .map(str::to_string);
        if slot.is_some() && slot != self.slot {
            self.slot = slot;
            self.collected.clear();
            true
        } else {
            false
        }
    }

    /// One `oot` event's `game` object to a frame (None while the map is unknown).
    pub fn frame(&mut self, game: &Value) -> Option<TelemetryFrame> {
        if let Some(m) = game["map"].as_str() {
            self.map = Some(m.to_string());
        }
        let map = self.map.clone()?;
        let (scene_id, map_era) = split_map(&map);
        let scene = self.rules.scenes.get(scene_id);

        // Progress flags read in this scene.
        if let (Some(scene), Some(values)) = (scene, game["flags"].as_object()) {
            for (name, progress) in &scene.flags {
                if values.get(name).is_some_and(truthy) {
                    self.collected.insert(progress.clone());
                }
            }
        }

        let pos = game["pos"].as_array().and_then(|p| {
            let v: Vec<f64> = p.iter().filter_map(Value::as_f64).collect();
            (v.len() == 3).then(|| [v[0], v[1], v[2]])
        });
        let room = game["flags"][ROOM_FLAG].as_i64();
        let floor_id = match (scene, room) {
            (Some(s), Some(r)) if r >= 0 => s.rooms.get(r as usize).filter(|f| f.len() == 1).map(|f| f[0].clone()),
            _ => None,
        };

        let mut context = BTreeMap::new();
        let era = game["age"].as_str().or(map_era);
        if let Some(era) = era {
            context.insert("era".into(), json!(era));
        }
        for key in ["loading", "event"] {
            if let Some(b) = game[key].as_bool() {
                context.insert(key.into(), json!(b));
            }
        }
        if let Some(s) = &self.state {
            context.insert("state".into(), json!(s));
        }
        if let Some(r) = room {
            context.insert("room".into(), json!(r));
        }
        if let Some(changed) = game["changed"].as_object() {
            let hints: BTreeMap<&String, &Value> =
                changed.iter().filter(|(k, _)| !NOISY_HASHES.contains(&k.as_str())).collect();
            if !hints.is_empty() {
                context.insert("changed".into(), json!(hints));
            }
        }

        let mut counters = BTreeMap::new();
        if let Some(v) = game["rupees"].as_i64() {
            counters.insert("rupees".to_string(), v);
        }
        if let (Some(l), Some(m)) = (game["life"].as_i64(), game["max_life"].as_i64()) {
            context.insert("hearts".into(), json!(format!("{}/{}", l as f64 / 4.0, m / 4)));
        }

        Some(TelemetryFrame {
            v: gameatlas_protocol::PROTOCOL_VERSION,
            game_id: GAME_ID.into(),
            source: Source::ModBridge,
            ts_ms: now_ms(),
            session: Session { profile_slot: self.slot.clone() },
            location: pos.map(|coords| Location {
                scene_id: scene_id.to_string(),
                region_id: None,
                floor_id,
                coords,
                heading_deg: game["facing"]
                    .as_f64()
                    .map(|f| geo::normalize_deg((geo::heading_from_yaw_z0_x90(f, self.north) * 10.0).round() / 10.0)),
            }),
            context,
            progress: Progress { flags_set: self.collected.iter().cloned().collect(), counters },
        })
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        _ => false,
    }
}

/// Connects to Longshot's control bridge and publishes a frame for every `oot` sample.
pub struct LongshotCollector {
    pub socket: PathBuf,
    pub rules: LongshotRules,
    pub north: North,
    /// Presents between samples (60 a second): 12 gives five frames a second.
    pub every: u32,
    pub retry: Duration,
}

impl LongshotCollector {
    pub fn new(socket: PathBuf, rules: LongshotRules, north: North) -> Self {
        Self { socket, rules, north, every: 12, retry: Duration::from_secs(2) }
    }
}

impl Collector for LongshotCollector {
    fn name(&self) -> &'static str {
        "longshot"
    }

    async fn run(self, hub: Hub) -> Result<()> {
        let mut tr = Translator::new(self.rules.clone(), self.north);
        let mut waiting_logged = false;
        loop {
            match connect(&self.socket).await {
                Ok(stream) => {
                    waiting_logged = false;
                    tracing::info!("longshot: connected to {}", self.socket.display());
                    tr.reset();
                    match session(stream, &mut tr, &hub, self.every).await {
                        Ok(()) => tracing::info!("longshot: the game closed the bridge"),
                        Err(e) => tracing::warn!("longshot: connection lost: {e:#}"),
                    }
                }
                Err(e) => {
                    if !waiting_logged {
                        tracing::info!("longshot: waiting for the game at {} ({e})", self.socket.display());
                        waiting_logged = true;
                    }
                }
            }
            tokio::time::sleep(self.retry).await;
        }
    }
}

#[cfg(unix)]
async fn connect(path: &Path) -> std::io::Result<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect(path).await
}

#[cfg(windows)]
async fn connect(path: &Path) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    let mut name = path.as_os_str().to_string_lossy().into_owned();
    if !name.starts_with(r"\\.\pipe\") {
        name = format!(r"\\.\pipe\{name}");
    }
    tokio::net::windows::named_pipe::ClientOptions::new().open(name)
}

/// The subscribe request for the current map.
fn subscribe_line(id: u64, tr: &Translator, every: u32) -> String {
    let req = json!({
        "id": id, "cmd": "subscribe", "events": ["map", "oot", "state"], "every": every,
        "changes": true, "flags": tr.flags_for(tr.map.as_deref()),
    });
    format!("{req}\n")
}

/// One connection: list saves, subscribe, and turn events into frames until the bridge closes.
pub async fn session<S: AsyncRead + AsyncWrite + Unpin>(stream: S, tr: &mut Translator, hub: &Hub, every: u32) -> Result<()> {
    let (rd, mut wr) = tokio::io::split(stream);
    let mut lines = BufReader::new(rd).lines();
    let mut next_id = 1u64;
    wr.write_all(format!("{}\n", json!({"id": next_id, "cmd": "saves"})).as_bytes()).await?;
    next_id += 1;
    let mut flags = tr.flags_for(None);
    wr.write_all(subscribe_line(next_id, tr, every).as_bytes()).await?;
    next_id += 1;

    while let Some(line) = lines.next_line().await? {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            tracing::debug!("longshot: unreadable line");
            continue;
        };
        // `resubscribe`: the scene's flag list may have changed. `force`: the bridge dropped changes (`more > 0`),
        // so subscribe again even with the same flags; the reply's samples re-read them (a subscribe replaces the last).
        let mut resubscribe = false;
        let mut force = false;
        match msg["event"].as_str() {
            Some("oot") => {
                let game = &msg["game"];
                let before = tr.map.clone();
                if let Some(f) = tr.frame(game) {
                    hub.publish(f);
                }
                resubscribe |= tr.map != before;
                // The bridge holds 32 changes; past that, re-read the scene's flags.
                force |= game["more"].as_u64().unwrap_or(0) > 0;
            }
            Some("map") => {
                tr.map = msg["map"].as_str().map(str::to_string);
                resubscribe = true;
            }
            Some("state") => {
                let state = msg["state"].as_str().map(str::to_string);
                // Back in play after a menu or load: the newest save may have changed.
                if state.as_deref() == Some("play") && tr.state.as_deref() != Some("play") {
                    wr.write_all(format!("{}\n", json!({"id": next_id, "cmd": "saves"})).as_bytes()).await?;
                    next_id += 1;
                }
                tr.state = state;
            }
            Some(_) => {}
            None => {
                if msg["ok"].as_bool() == Some(true) && msg.get("slots").is_some() {
                    tr.on_saves(&msg);
                } else if msg["ok"].as_bool() == Some(false) {
                    tracing::debug!("longshot: {} {}", msg["error"], msg["message"]);
                }
            }
        }
        if resubscribe || force {
            let want = tr.flags_for(tr.map.as_deref());
            if force || want != flags {
                flags = want;
                wr.write_all(subscribe_line(next_id, tr, every).as_bytes()).await?;
                next_id += 1;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gameatlas_protocol::WaypointState;

    fn rules() -> LongshotRules {
        let mut scenes = BTreeMap::new();
        scenes.insert(
            "FireTemple".into(),
            SceneRules { rooms: vec![vec!["1F".into()], vec!["1F".into()], vec!["1F".into(), "2F".into()]], flags: BTreeMap::new() },
        );
        let mut flags = BTreeMap::new();
        flags.insert("HyruleField_Enemy_Scrub_Business_HeartPiece_01".into(), "gd:HyruleField_Enemy_Scrub_Business_HeartPiece_01".into());
        scenes.insert("HyruleField".into(), SceneRules { rooms: vec![], flags });
        LongshotRules { scenes }
    }

    /// A sample recorded in Phase 0 (2026-11-29).
    fn sample() -> Value {
        json!({"t":1989.816,"frame":15778,"map":"HyruleField_Child","pos":[87.62,149.25,97.24],"facing":50.8,"camera":28.4,
               "event":false,"loading":false,"age":"child","life":46,"max_life":48,"rupees":97,"prompt":"Empty","music":"",
               "flags":{"DungeonRoom":0,"HyruleField_Enemy_Scrub_Business_HeartPiece_01":0},
               "changed":{"0xe53eb6d1":3,"0xa77921d7":98}})
    }

    #[test]
    fn split_map_names() {
        assert_eq!(split_map("HyruleField_Child"), ("HyruleField", Some("child")));
        assert_eq!(split_map("Market_Adult"), ("Market", Some("adult")));
        assert_eq!(split_map("FireTemple"), ("FireTemple", None));
    }

    #[test]
    fn translates_phase0_sample() {
        let mut tr = Translator::new(rules(), North::NegZ);
        let f = tr.frame(&sample()).unwrap();
        let loc = f.location.unwrap();
        assert_eq!(loc.scene_id, "HyruleField");
        assert_eq!(loc.coords, [87.62, 149.25, 97.24]);
        assert_eq!(f.context["era"], json!("child"));
        assert_eq!(f.progress.counters["rupees"], 97);
        // facing 50.8 (0 = +z, 90 = +x) with north -z: down-right on the map.
        assert!((loc.heading_deg.unwrap() - 129.2).abs() < 0.11, "{:?}", loc.heading_deg);
        // Timer noise filtered, the rupee change kept.
        let changed = f.context["changed"].as_object().unwrap();
        assert!(changed.contains_key("0xa77921d7") && !changed.contains_key("0xe53eb6d1"));
        assert!(f.progress.flags_set.is_empty());
    }

    #[test]
    fn heart_piece_flag_sticks_after_leaving_scene() {
        let mut tr = Translator::new(rules(), North::NegZ);
        let mut g = sample();
        g["flags"]["HyruleField_Enemy_Scrub_Business_HeartPiece_01"] = json!(true);
        tr.frame(&g).unwrap();
        let f = tr.frame(&json!({"map":"FireTemple","pos":[0.0,100.0,24.0],"age":"adult","flags":{"DungeonRoom":0}})).unwrap();
        assert_eq!(f.progress.flags_set, vec!["gd:HyruleField_Enemy_Scrub_Business_HeartPiece_01".to_string()]);
    }

    #[test]
    fn dungeon_room_picks_floor() {
        let mut tr = Translator::new(rules(), North::NegZ);
        let mut g = json!({"map":"FireTemple","pos":[-25.5,105.0,0.0],"age":"adult","flags":{"DungeonRoom":1}});
        assert_eq!(tr.frame(&g).unwrap().location.unwrap().floor_id.as_deref(), Some("1F"));
        // A room on two floors leaves the choice to the layer's y_range.
        g["flags"]["DungeonRoom"] = json!(2);
        assert_eq!(tr.frame(&g).unwrap().location.unwrap().floor_id, None);
        assert_eq!(tr.flags_for(Some("FireTemple")), vec!["DungeonRoom".to_string()]);
        assert_eq!(tr.flags_for(Some("HyruleField_Adult")).len(), 2);
    }

    #[test]
    fn newest_slot_from_saves() {
        let mut tr = Translator::new(rules(), North::NegZ);
        let reply = json!({"ok":true,"slots":[{"slot":"05","newest":true},{"slot":"03","newest":false}]});
        assert!(tr.on_saves(&reply));
        assert_eq!(tr.slot.as_deref(), Some("05"));
        assert!(!tr.on_saves(&reply));
    }

    /// A fake bridge on an in-memory pipe: the collector subscribes, re-subscribes on a map change and publishes.
    #[tokio::test]
    async fn session_against_fake_bridge() {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let hub2 = hub.clone();
        let task = tokio::spawn(async move {
            let mut tr = Translator::new(rules(), North::NegZ);
            session(client, &mut tr, &hub2, 12).await
        });
        let (srd, mut swr) = tokio::io::split(server);
        let mut lines = BufReader::new(srd).lines();
        let saves: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(saves["cmd"], "saves");
        let sub: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(sub["cmd"], "subscribe");
        assert_eq!(sub["flags"], json!(["DungeonRoom"]));
        swr.write_all(b"{\"id\":1,\"ok\":true,\"frame\":1,\"slots\":[{\"slot\":\"02\",\"newest\":true}]}\n").await.unwrap();
        swr.write_all(format!("{}\n", json!({"event":"oot","sub":2,"frame":2,"game":sample()})).as_bytes()).await.unwrap();
        // Entering Hyrule Field asks for its heart-piece flag.
        let resub: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(resub["flags"], json!(["DungeonRoom", "HyruleField_Enemy_Scrub_Business_HeartPiece_01"]));
        rx.changed().await.unwrap();
        let f = rx.borrow_and_update().clone().unwrap();
        assert_eq!(f.session.profile_slot.as_deref(), Some("02"));
        assert_eq!(f.location.unwrap().scene_id, "HyruleField");
        // Same scene, but the bridge dropped changes: subscribe again with the same flags.
        let mut g = sample();
        g["more"] = json!(11);
        swr.write_all(format!("{}\n", json!({"event":"oot","sub":3,"frame":3,"game":g})).as_bytes()).await.unwrap();
        let again: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(again["cmd"], "subscribe");
        assert_eq!(again["flags"], resub["flags"]);
        assert_ne!(again["id"], resub["id"]);
        drop(swr);
        drop(lines);
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }
}

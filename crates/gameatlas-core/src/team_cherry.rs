//! Hollow Knight and Silksong: one collector for the BepInEx mod's live file and the save folder.
//!
//! - **Live** (`~/.local/share/gameatlas/telemetry/<game>.json`, written by the mod about 5 times a second):
//!   `{"scene", "x", "y", "facing_right", "slot", "ts_ms"}`, optionally `"map_x"`, `"map_y"` worked out in the game.
//!   Without those the scene position is put on the map with the pack's `rooms.json` (the game's compass formula).
//! - **Save** (`userN.dat`, see [`crate::team_cherry_save`]): what is done, by the pack's `save_rules.toml`
//!   ([`TeamCherryRules`]), plus counters. The slot is the live one, else the configured one, else the newest file.
//!   While the game is closed the Knight is shown at the bench the save respawns at.

use crate::collector::{Collector, modified, watch_file};
use crate::team_cherry_save::{self, slot_of, slot_path};
use crate::{Hub, now_ms};
use anyhow::{Context, Result};
use gameatlas_protocol::{Location, PROTOCOL_VERSION, Progress, Session, Source, TelemetryFrame};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const RULES_FILE: &str = "save_rules.toml";
pub const ROOMS_FILE: &str = "rooms.json";

/// A live file older than this means the game is closed.
const LIVE_FOR_MS: u64 = 10_000;

/// The pack's `save_rules.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamCherryRules {
    pub game_id: String,
    #[serde(default)]
    pub scene_list: Vec<SceneList>,
    /// `playerData` bools reported as `pd:<name>` when true.
    #[serde(default)]
    pub player_bools: Vec<String>,
    /// `playerData` keys naming the respawn scene and the bench object in it.
    #[serde(default)]
    pub respawn_scene: Option<String>,
    #[serde(default)]
    pub respawn_marker: Option<String>,
    /// Counter name → `playerData` key (numbers; fractions are dropped).
    #[serde(default)]
    pub counters: BTreeMap<String, String>,
}

/// A `sceneData` list whose entries become flags `<prefix>:<scene>:<id>`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneList {
    /// Dotted path from the save's root, e.g. `sceneData.persistentBoolItems`.
    pub path: String,
    pub scene: String,
    pub id: String,
    pub value: String,
    pub prefix: String,
    pub done: Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Done {
    /// The value is `true`.
    True,
    /// The value is a number ≤ 0 (geo rocks: no hits left).
    Zero,
}

fn at<'a>(v: &'a Value, dotted: &str) -> Option<&'a Value> {
    dotted.split('.').try_fold(v, |v, k| v.get(k))
}

impl TeamCherryRules {
    /// `None` if the pack has no rules file.
    pub fn load(pack_dir: &Path) -> Result<Option<Self>> {
        let path = pack_dir.join(RULES_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Some(toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?))
    }

    /// Every done flag in a decoded save, sorted.
    pub fn flags(&self, save: &Value) -> Vec<String> {
        let mut out = Vec::new();
        for l in &self.scene_list {
            for e in at(save, &l.path).and_then(Value::as_array).into_iter().flatten() {
                let done = match (l.done, e.get(&l.value)) {
                    (Done::True, Some(v)) => v.as_bool() == Some(true),
                    (Done::Zero, Some(v)) => v.as_f64().is_some_and(|n| n <= 0.0),
                    _ => false,
                };
                if let (true, Some(scene), Some(id)) = (done, e.get(&l.scene).and_then(Value::as_str), e.get(&l.id).and_then(Value::as_str)) {
                    out.push(format!("{}:{scene}:{id}", l.prefix));
                }
            }
        }
        let pd = save.get("playerData");
        for b in &self.player_bools {
            if pd.and_then(|p| p.get(b)).and_then(Value::as_bool) == Some(true) {
                out.push(format!("pd:{b}"));
            }
        }
        out.sort();
        out.dedup();
        out
    }

    pub fn counters(&self, save: &Value) -> BTreeMap<String, i64> {
        let pd = save.get("playerData");
        self.counters
            .iter()
            .filter_map(|(name, key)| Some((name.clone(), pd?.get(key)?.as_f64()? as i64)))
            .collect()
    }

    /// The respawn scene and bench object name.
    pub fn respawn(&self, save: &Value) -> Option<(String, String)> {
        let pd = save.get("playerData")?;
        let scene = pd.get(self.respawn_scene.as_deref()?)?.as_str()?.to_string();
        let marker = self.respawn_marker.as_deref().and_then(|k| pd.get(k)).and_then(Value::as_str).unwrap_or_default();
        Some((scene, marker.to_string()))
    }
}

/// The pack's `rooms.json`: where each scene sits on the map.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Rooms {
    pub scene_id: String,
    #[serde(default)]
    pub rooms: HashMap<String, RoomGeom>,
    /// Scenes off the map → a map point (the door leading there).
    #[serde(default)]
    pub fallback: HashMap<String, [f64; 2]>,
    /// Scene → bench object → map point.
    #[serde(default)]
    pub spots: HashMap<String, HashMap<String, [f64; 2]>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RoomGeom {
    pub center: [f64; 2],
    pub size: [f64; 2],
    pub tilemap: [u32; 2],
    #[serde(default)]
    pub area: String,
}

impl Rooms {
    pub fn load(pack_dir: &Path) -> Result<Option<Self>> {
        let path = pack_dir.join(ROOMS_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Some(serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?))
    }

    /// A scene position on the map, by the game's compass formula: `centre − size/2 + pos / tilemap × size`.
    /// `tilemap` overrides the pack's (the mod reads it live). Scenes off the map give their door's point.
    pub fn project(&self, scene: &str, pos: [f64; 2], tilemap: Option<[u32; 2]>) -> Option<[f64; 2]> {
        let Some(r) = self.rooms.get(scene) else { return self.fallback.get(scene).copied() };
        let t = tilemap.filter(|t| t[0] > 0 && t[1] > 0).unwrap_or(r.tilemap);
        Some([
            r.center[0] - r.size[0] / 2.0 + pos[0] / f64::from(t[0].max(1)) * r.size[0],
            r.center[1] - r.size[1] / 2.0 + pos[1] / f64::from(t[1].max(1)) * r.size[1],
        ])
    }

    /// Where a bench (or other respawn object) is; else the scene's room centre or door.
    pub fn spot(&self, scene: &str, marker: &str) -> Option<[f64; 2]> {
        self.spots
            .get(scene)
            .and_then(|s| s.get(marker))
            .copied()
            .or_else(|| self.rooms.get(scene).map(|r| r.center))
            .or_else(|| self.fallback.get(scene).copied())
    }
}

/// What the mod writes.
#[derive(Debug, Clone, Deserialize)]
pub struct Live {
    pub scene: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub facing_right: Option<bool>,
    /// The save slot the game plays (1–4).
    #[serde(default)]
    pub slot: Option<u8>,
    #[serde(default)]
    pub ts_ms: u64,
    #[serde(default)]
    pub map_x: Option<f64>,
    #[serde(default)]
    pub map_y: Option<f64>,
    #[serde(default)]
    pub tilemap: Option<[u32; 2]>,
}

impl Live {
    fn is_live(&self) -> bool {
        self.ts_ms == 0 || now_ms().saturating_sub(self.ts_ms) < LIVE_FOR_MS
    }
}

fn read_live(path: &Path) -> Result<Live> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
}

/// The newest `userN.dat` in the folder (version copies such as `user1_1.5.78.dat` don't count).
pub fn newest_slot(dir: &Path) -> Option<(u8, SystemTime)> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let slot = slot_of(e.file_name().to_str()?)?;
            let meta = std::fs::metadata(e.path()).ok().filter(|m| m.is_file())?;
            Some((slot, meta.modified().ok()?))
        })
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
}

/// The current slot's save, read again when the file changes.
#[derive(Default)]
struct Saved {
    slot: Option<u8>,
    /// The file as last read successfully; `failed` = as it was when a read last failed (logged once).
    stamp: Option<(SystemTime, u64)>,
    failed: Option<(SystemTime, u64)>,
    flags: Vec<String>,
    counters: BTreeMap<String, i64>,
    respawn: Option<(String, String)>,
}

impl Saved {
    async fn refresh(&mut self, dir: &Path, slot: Option<u8>, rules: &TeamCherryRules) -> bool {
        let mut changed = false;
        if self.slot != slot {
            *self = Self { slot, ..Self::default() };
            changed = true;
        }
        let Some(n) = slot else { return changed };
        let path = slot_path(dir, n);
        let stamp = std::fs::metadata(&path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        if stamp.is_none() || stamp == self.stamp {
            return changed;
        }
        let read = tokio::task::spawn_blocking(move || team_cherry_save::read(&path)).await;
        match read.map_err(anyhow::Error::from).and_then(|r| r) {
            Ok(save) => {
                // Only now: a file caught half-written is read again at the next poll, even if its stamp stays.
                self.stamp = stamp;
                self.failed = None;
                self.flags = rules.flags(&save);
                self.counters = rules.counters(&save);
                self.respawn = rules.respawn(&save);
                tracing::info!("{} save slot {n}: {} done", rules.game_id, self.flags.len());
                true
            }
            // Probably still being written: keep what we had and try again at the next poll.
            Err(e) => {
                if self.failed != stamp {
                    tracing::warn!("{e:#}");
                    self.failed = stamp;
                }
                changed
            }
        }
    }
}

pub struct TeamCherryCollector {
    telemetry: PathBuf,
    save_dir: PathBuf,
    slot: Option<u8>,
    rules: TeamCherryRules,
    rooms: Rooms,
    pub poll: Duration,
}

impl TeamCherryCollector {
    pub fn new(telemetry: impl Into<PathBuf>, save_dir: impl Into<PathBuf>, slot: Option<u8>, rules: TeamCherryRules, rooms: Rooms) -> Self {
        Self { telemetry: telemetry.into(), save_dir: save_dir.into(), slot, rules, rooms, poll: Duration::from_secs(2) }
    }

    fn frame(&self, live: Option<&Live>, saved: &Saved, save_time: Option<SystemTime>) -> Option<TelemetryFrame> {
        let live = live.filter(|l| l.is_live());
        let mut context = BTreeMap::new();
        let (source, ts_ms, location) = match live {
            Some(l) => {
                let at = match (l.map_x, l.map_y) {
                    (Some(x), Some(y)) => Some([x, y]),
                    _ => self.rooms.project(&l.scene, [l.x, l.y], l.tilemap),
                };
                context.insert("room".into(), l.scene.clone().into());
                context.insert("scene_pos".into(), serde_json::json!([l.x, l.y]));
                let location = at.map(|[x, y]| Location {
                    scene_id: self.rooms.scene_id.clone(),
                    region_id: self.rooms.rooms.get(&l.scene).map(|r| r.area.clone()).filter(|a| !a.is_empty()),
                    floor_id: None,
                    coords: [x, 0.0, y],
                    heading_deg: l.facing_right.map(|r| if r { 90.0 } else { 270.0 }),
                });
                (Source::File, if l.ts_ms == 0 { now_ms() } else { l.ts_ms }, location)
            }
            None => {
                saved.slot?;
                let location = saved.respawn.as_ref().and_then(|(scene, marker)| {
                    context.insert("room".into(), scene.clone().into());
                    let [x, y] = self.rooms.spot(scene, marker)?;
                    Some(Location { scene_id: self.rooms.scene_id.clone(), region_id: None, floor_id: None, coords: [x, 0.0, y], heading_deg: None })
                });
                // Never 0: that means "no timestamp", which the UI treats as just sampled.
                let ts = save_time.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(1, |d| (d.as_millis() as u64).max(1));
                (Source::SaveWatcher, ts, location)
            }
        };
        Some(TelemetryFrame {
            v: PROTOCOL_VERSION,
            game_id: self.rules.game_id.clone(),
            source,
            ts_ms,
            session: Session { profile_slot: saved.slot.map(|n| n.to_string()) },
            location,
            context,
            progress: Progress { flags_set: saved.flags.clone(), counters: saved.counters.clone() },
        })
    }

    /// The slot to read: the game's own while it runs, else the configured one, else the newest file.
    fn current_slot(&self, live: Option<&Live>, current: Option<u8>) -> (Option<u8>, Option<SystemTime>) {
        let live = live.filter(|l| l.is_live());
        // Slot 0 (the title menu) or anything outside 1–4 isn't a save: never read `user0.dat`; while the game
        // runs, keep the slot shown until it reports a real one again.
        let live_slot = live.and_then(|l| l.slot).filter(|n| (1..=4).contains(n));
        let pick = live_slot.or_else(|| live.and(current)).or(self.slot);
        match pick {
            Some(n) => (Some(n), modified(&slot_path(&self.save_dir, n))),
            None => newest_slot(&self.save_dir).map_or((None, None), |(n, t)| (Some(n), Some(t))),
        }
    }
}

impl Collector for TeamCherryCollector {
    fn name(&self) -> &'static str {
        "team-cherry"
    }

    async fn run(self, hub: Hub) -> Result<()> {
        let (_watcher, mut rx) = watch_file(&self.telemetry)?;
        if !self.save_dir.is_dir() {
            tracing::warn!("no save folder yet at {}", self.save_dir.display());
        }
        let mut live: Option<Live> = None;
        let mut seen_mtime = None;
        let mut saved = Saved::default();
        let mut save_time = None;
        let mut was_live = false;
        let mut poll = tokio::time::interval(self.poll);
        loop {
            let (read_now, check_save) = tokio::select! {
                got = rx.recv() => {
                    if got.is_none() { return Ok(()); }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    while rx.try_recv().is_ok() {}
                    (true, false)
                }
                _ = poll.tick() => {
                    let m = modified(&self.telemetry);
                    (m.is_some() && m != seen_mtime, true)
                }
            };
            let mut changed = false;
            if read_now || (live.is_none() && self.telemetry.is_file()) {
                seen_mtime = modified(&self.telemetry);
                match read_live(&self.telemetry) {
                    Ok(l) => {
                        live = Some(l);
                        changed = true;
                    }
                    Err(e) => tracing::debug!("{e:#}"),
                }
            }
            let (slot, time) = self.current_slot(live.as_ref(), saved.slot);
            if check_save || slot != saved.slot {
                save_time = time;
                changed |= saved.refresh(&self.save_dir, slot, &self.rules).await;
            }
            let now_live = live.as_ref().is_some_and(Live::is_live);
            changed |= now_live != was_live;
            was_live = now_live;
            if changed && let Some(frame) = self.frame(live.as_ref(), &saved, save_time) {
                hub.publish(frame);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spawn_collector;
    use gameatlas_protocol::WaypointState;
    use serde_json::json;

    const RULES: &str = r#"
game_id = "hollow-knight"
player_bools = ["gotCharm_35", "hasDash"]
respawn_scene = "respawnScene"
respawn_marker = "respawnMarkerName"
[[scene_list]]
path = "sceneData.persistentBoolItems"
scene = "sceneName"
id = "id"
value = "activated"
prefix = "pbi"
done = "true"
[[scene_list]]
path = "sceneData.geoRocks"
scene = "sceneName"
id = "id"
value = "hitsLeft"
prefix = "geo"
done = "zero"
[counters]
seconds = "playTime"
grubs = "grubsCollected"
"#;

    fn rules() -> TeamCherryRules {
        toml::from_str(RULES).unwrap()
    }

    fn rooms() -> Rooms {
        serde_json::from_value(json!({
            "scene_id": "hallownest",
            "rooms": {"Crossroads_01": {"center": [-1.113, 6.614], "size": [1.58, 0.69], "tilemap": [100, 42], "area": "Crossroads"}},
            "fallback": {"Room_Bretta": [3.0, 4.0]},
            "spots": {"Town": {"RestBench": [1.5, 7.25]}}
        }))
        .unwrap()
    }

    fn save(grub: bool, rock_hits: i64) -> Value {
        json!({
            "playerData": {"gotCharm_35": true, "hasDash": false, "playTime": 1234.7, "grubsCollected": 5,
                           "respawnScene": "Town", "respawnMarkerName": "RestBench"},
            "sceneData": {
                "persistentBoolItems": [
                    {"sceneName": "Crossroads_35", "id": "Grub Bottle", "activated": grub, "semiPersistent": false},
                    {"sceneName": "Crossroads_01", "id": "Shiny Item", "activated": true, "semiPersistent": false}
                ],
                "geoRocks": [{"sceneName": "Crossroads_01", "id": "Geo Rock 2", "hitsLeft": rock_hits, "semiPersistent": false}],
                "persistentIntItems": []
            }
        })
    }

    #[test]
    fn flags_counters_and_respawn() {
        let r = rules();
        assert_eq!(r.flags(&save(true, 0)), ["geo:Crossroads_01:Geo Rock 2", "pbi:Crossroads_01:Shiny Item", "pbi:Crossroads_35:Grub Bottle", "pd:gotCharm_35"]);
        assert_eq!(r.flags(&save(false, 2)), ["pbi:Crossroads_01:Shiny Item", "pd:gotCharm_35"]);
        assert_eq!(r.counters(&save(true, 0)), BTreeMap::from([("grubs".to_string(), 5), ("seconds".to_string(), 1234)]));
        assert_eq!(r.respawn(&save(true, 0)), Some(("Town".into(), "RestBench".into())));
        assert!(toml::from_str::<TeamCherryRules>("game_id = \"x\"\ntypo = 1").is_err());
    }

    #[test]
    fn projection_matches_the_compass() {
        let r = rooms();
        let p = r.project("Crossroads_01", [50.0, 21.0], None).unwrap();
        assert!((p[0] + 1.113).abs() < 1e-9 && (p[1] - 6.614).abs() < 1e-9);
        let p = r.project("Crossroads_01", [0.0, 42.0], None).unwrap();
        assert!((p[0] - (-1.113 - 0.79)).abs() < 1e-9 && (p[1] - (6.614 + 0.345)).abs() < 1e-9);
        assert_eq!(r.project("Room_Bretta", [9.0, 9.0], None), Some([3.0, 4.0]));
        assert_eq!(r.project("Nowhere", [0.0, 0.0], None), None);
        assert_eq!(r.spot("Town", "RestBench"), Some([1.5, 7.25]));
        assert_eq!(r.spot("Crossroads_01", "Bench"), Some([-1.113, 6.614]));
    }

    async fn next(rx: &mut tokio::sync::watch::Receiver<Option<TelemetryFrame>>, want: impl Fn(&TelemetryFrame) -> bool) -> TelemetryFrame {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(f) = rx.borrow_and_update().clone()
                    && want(&f)
                {
                    return f;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("frame")
    }

    fn write_save(dir: &Path, n: u8, v: &Value, secs: u64) {
        let path = slot_path(dir, n);
        std::fs::write(&path, team_cherry_save::encode_text(&v.to_string())).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }

    #[tokio::test]
    async fn save_then_live_then_closed() {
        let dir = tempfile::tempdir().unwrap();
        let telemetry = dir.path().join("telemetry/hollow-knight.json");
        write_save(dir.path(), 4, &save(false, 2), 1000);
        write_save(dir.path(), 1, &save(true, 0), 500);
        std::fs::write(dir.path().join("user1_1.5.78.11833.dat"), b"old copy").unwrap();
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let mut c = TeamCherryCollector::new(&telemetry, dir.path(), None, rules(), rooms());
        c.poll = Duration::from_millis(50);
        let task = spawn_collector(c, hub.clone());

        // Closed: the newest slot (4), at its bench, stamped with the save's time.
        let f = next(&mut rx, |_| true).await;
        assert_eq!((f.game_id.as_str(), f.source, f.ts_ms, f.session.profile_slot.as_deref()), ("hollow-knight", Source::SaveWatcher, 1_000_000, Some("4")));
        assert_eq!(f.location.unwrap().coords, [1.5, 0.0, 7.25]);
        assert_eq!(f.progress.flags_set, ["pbi:Crossroads_01:Shiny Item", "pd:gotCharm_35"]);
        assert_eq!(f.progress.counters["seconds"], 1234);

        // The game runs slot 1: the live position on the map and slot 1's progress.
        let live = json!({"scene": "Crossroads_01", "x": 50.0, "y": 21.0, "facing_right": false, "slot": 1, "ts_ms": now_ms()});
        std::fs::write(&telemetry, live.to_string()).unwrap();
        let f = next(&mut rx, |f| f.source == Source::File && f.session.profile_slot.as_deref() == Some("1") && f.progress.flags_set.len() == 4).await;
        let at = f.location.unwrap();
        assert!((at.coords[0] + 1.113).abs() < 1e-9 && (at.coords[2] - 6.614).abs() < 1e-9);
        assert_eq!((at.scene_id.as_str(), at.heading_deg, at.region_id.as_deref()), ("hallownest", Some(270.0), Some("Crossroads")));
        assert_eq!(f.context["room"], "Crossroads_01");

        // The mod's own map position wins.
        let live = json!({"scene": "Crossroads_01", "x": 1.0, "y": 1.0, "slot": 1, "ts_ms": now_ms(), "map_x": 9.5, "map_y": -2.0});
        std::fs::write(&telemetry, live.to_string()).unwrap();
        let f = next(&mut rx, |f| f.location.as_ref().is_some_and(|l| l.coords[0] == 9.5)).await;
        assert_eq!(f.location.unwrap().coords, [9.5, 0.0, -2.0]);

        // Back in the title menu the mod sends slot 0: still slot 1's progress, no `user0.dat`.
        let live = json!({"scene": "Crossroads_01", "x": 50.0, "y": 21.0, "slot": 0, "ts_ms": now_ms()});
        std::fs::write(&telemetry, live.to_string()).unwrap();
        let f = next(&mut rx, |f| f.location.as_ref().is_some_and(|l| l.coords[0] != 9.5)).await;
        assert_eq!((f.session.profile_slot.as_deref(), f.progress.flags_set.len()), (Some("1"), 4));

        // An old live file (game closed): back to the save's bench.
        let live = json!({"scene": "Crossroads_01", "x": 1.0, "y": 1.0, "slot": 1, "ts_ms": 5});
        std::fs::write(&telemetry, live.to_string()).unwrap();
        let f = next(&mut rx, |f| f.source == Source::SaveWatcher).await;
        assert_eq!(f.session.profile_slot.as_deref(), Some("4"));
        task.abort();
    }
}

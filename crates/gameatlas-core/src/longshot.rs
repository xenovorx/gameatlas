//! Live collector for Longshot (the Ocarina of Time recompilation) over its control bridge
//! (`HOS_CONTROL`: newline-delimited JSON on a same-user Unix socket, or a named pipe on Windows).
//!
//! The bridge is opt-in: the `HOS_CONTROL` environment variable names its socket (Longshot 4: set when the game is
//! started, e.g. `HOS_CONTROL=/path/to/game/longshot.sock %command%` in Steam's launch options; Longshot 3: the line
//! `HOS_CONTROL=longshot.sock` in the game folder's `longshot_env.txt` opens `<game folder>/longshot.sock`; Windows:
//! `\\.\pipe\longshot.sock`). The collector reconnects while the game starts,
//! stops and restarts, and never sends anything but `saves`, `subscribe` and (for instant 64-bit flags) `mem_read`.
//!
//! Longshot 4 renamed the game-state stream `oot` → `game` (same `game` object in each event). A bridge refuses a
//! subscription naming a stream it doesn't know, listing the ones it has, so the collector asks for `game` and
//! switches to `oot` when an older bridge says so ([`GameStream`]).
//!
//! Collectibles come from three places ([`crate::longshot_save`] has the formats):
//! - `subscribe`: the scene's 32-bit flags, live.
//! - `progress.sav`: every flag of the pack, on each save or autosave, also while the game is closed.
//! - `mem_read`, only if the user set `HOS_CONTROL_MEM=ro`: the 64-bit flags before they are saved.
//!
//! Per-pack knowledge (which floor a dungeon room is on, which save flags mark a marker collected) comes from the
//! pack's `longshot.json` ([`LongshotRules`]), written by `gameatlas-pack-oot-longshot`.

use crate::longshot_save::{SaveUpdate, SaveWatch, b64_key, default_save_root, mem, murmur3};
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
/// The longest flag name it accepts; one longer name makes it refuse the whole subscription (it takes the hash instead).
const MAX_FLAG_NAME: usize = 47;
/// How often `progress.sav` is checked for a newer write.
const SAVE_POLL: Duration = Duration::from_secs(1);
/// How often the 64-bit flag table is read from memory, when that is allowed.
const MEM_POLL: Duration = Duration::from_secs(2);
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
    /// Every marker's progress flag (`gd:<name>` or `b64:<key>`), read from `progress.sav` for all scenes at once.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub save_flags: BTreeSet<String>,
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

/// Split a bridge map name into the GameAtlas scene id, the era it names, and any variant after the era.
/// `HyruleField_Child` -> (`HyruleField`, Some(`child`), None); `FireTemple` -> (`FireTemple`, None, None);
/// `KakarikoVillage_Adult_Alternative` -> (`KakarikoVillage`, Some(`adult`), Some(`Alternative`)): a story-state
/// version of the same area, drawn with the same map.
pub fn split_map(map: &str) -> (&str, Option<&'static str>, Option<&str>) {
    for (tag, era) in [("_Child", "child"), ("_Adult", "adult")] {
        let mut from = 0;
        while let Some(i) = map[from..].find(tag).map(|i| from + i) {
            let rest = &map[i + tag.len()..];
            if rest.is_empty() {
                return (&map[..i], Some(era), None);
            }
            if let Some(v) = rest.strip_prefix('_') {
                return (&map[..i], Some(era), (!v.is_empty()).then_some(v));
            }
            from = i + tag.len();
        }
    }
    (map, None, None)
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

/// The bridge's name for the game-state stream: `game` since Longshot 4, `oot` before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GameStream {
    #[default]
    Game,
    Oot,
}

impl GameStream {
    pub fn name(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Oot => "oot",
        }
    }

    /// The stream a bridge offers when it refuses a subscription for its events
    /// (`{"ok":false,"error":"bad_request","message":"events: present, state, log, map, oot"}`).
    /// None for any other reply, or a list with neither name.
    pub fn from_refusal(reply: &Value) -> Option<Self> {
        if reply["ok"].as_bool() != Some(false) || reply["error"].as_str() != Some("bad_request") {
            return None;
        }
        let list = reply["message"].as_str()?.strip_prefix("events:")?;
        let mut names = list.split(|c: char| c == ',' || c == '(' || c == ')' || c.is_whitespace());
        names.find_map(|n| match n {
            "game" => Some(Self::Game),
            "oot" => Some(Self::Oot),
            _ => None,
        })
    }
}

/// Turns bridge events into frames. Kept free of I/O so it can be tested with recorded events.
#[derive(Debug, Default)]
pub struct Translator {
    rules: LongshotRules,
    north: North,
    /// Progress flags seen set live during this connection (they may not be saved yet).
    collected: BTreeSet<String>,
    /// Progress flags set in the newest `progress.sav`.
    saved: BTreeSet<String>,
    /// Where that save is; kept across connections.
    pub save: SaveWatch,
    /// Newest save slot, from `saves` (what Continue loads). Shown as `context.save_slot` only: Longshot rotates
    /// its autosaves through all six slots of one playthrough, so pins and hand ticks are kept per game.
    pub slot: Option<String>,
    /// Map name from the last `map` event or sample.
    pub map: Option<String>,
    pub state: Option<String>,
    /// The stream to subscribe to; kept across connections, so an older Longshot is refused once per server start.
    pub stream: GameStream,
}

impl Translator {
    pub fn new(rules: LongshotRules, north: North) -> Self {
        Self { rules, north, ..Default::default() }
    }

    /// Flag names to subscribe to while on `map` (the room index first; at most 64).
    pub fn flags_for(&self, map: Option<&str>) -> Vec<String> {
        let mut out = vec![ROOM_FLAG.to_string()];
        if let Some(scene) = map.map(|m| split_map(m).0).and_then(|s| self.rules.scenes.get(s)) {
            out.extend(scene.flags.keys().take(MAX_FLAGS - 1).map(|n| wire_name(n)));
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

    /// Everything known to be collected: the save's flags and the ones seen live since.
    pub fn progress_flags(&self) -> Vec<String> {
        self.saved.union(&self.collected).cloned().collect()
    }

    /// Take the flags of a newly written save. Returns true if what is collected changed.
    ///
    /// The save holds everything collected up to its write, so the flags seen live are dropped: the current
    /// scene's flags and the memory table are read again within a second. A flag the game lost (an older save
    /// loaded without saving) then stops showing at the next save instead of staying until the game closes.
    pub fn on_save(&mut self, update: &SaveUpdate) -> bool {
        let before = self.progress_flags();
        self.saved = self.rules.save_flags.iter().filter(|f| update.file.is_set(f)).cloned().collect();
        self.collected.clear();
        if self.slot.is_none() {
            self.slot = Some(update.slot.clone());
        }
        before != self.progress_flags()
    }

    /// The 64-bit keys the pack's markers wait for.
    fn wanted_keys(&self) -> BTreeSet<u64> {
        self.rules.save_flags.iter().filter_map(|f| b64_key(f)).collect()
    }

    /// Note 64-bit keys read true from memory. Returns true if any is new.
    fn on_keys(&mut self, keys: &[u64]) -> bool {
        let mut new = false;
        for k in keys {
            let flag = format!("b64:{k}");
            new |= !self.saved.contains(&flag) && self.collected.insert(flag);
        }
        new
    }

    /// One game-state event's `game` object to a frame (None while the map is unknown).
    pub fn frame(&mut self, game: &Value) -> Option<TelemetryFrame> {
        if let Some(m) = game["map"].as_str() {
            self.map = Some(m.to_string());
        }
        let map = self.map.clone()?;
        let (scene_id, map_era, variant) = split_map(&map);
        let scene = self.rules.scenes.get(scene_id);

        // Progress flags read in this scene: their live values are the truth (a reload can clear one).
        if let (Some(scene), Some(values)) = (scene, game["flags"].as_object()) {
            for (name, progress) in &scene.flags {
                match values.get(&wire_name(name)) {
                    Some(v) if truthy(v) => self.collected.insert(progress.clone()),
                    Some(_) => self.collected.remove(progress),
                    None => false,
                };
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
        if let Some(v) = variant {
            context.insert("variant".into(), json!(v));
        }
        for key in ["loading", "event"] {
            if let Some(b) = game[key].as_bool() {
                context.insert(key.into(), json!(b));
            }
        }
        if let Some(s) = &self.state {
            context.insert("state".into(), json!(s));
        }
        if let Some(s) = &self.slot {
            context.insert("save_slot".into(), json!(s));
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
            session: Session::default(),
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
            progress: Progress { flags_set: self.progress_flags(), counters },
        })
    }
}

/// How a flag is asked for, and keyed in the replies: its name, or `0x` and its hash when the name is too long.
fn wire_name(name: &str) -> String {
    if name.len() <= MAX_FLAG_NAME { name.to_string() } else { format!("0x{:08x}", murmur3(name)) }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        _ => false,
    }
}

/// Connects to Longshot's control bridge and publishes a frame for every game-state sample.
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
        if !self.rules.save_flags.is_empty() {
            tr.save = SaveWatch::new(default_save_root());
        }
        let mut waiting_logged = false;
        loop {
            check_save(&mut tr, &hub);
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
        "id": id, "cmd": "subscribe", "events": ["map", tr.stream.name(), "state"], "every": every,
        "changes": true, "flags": tr.flags_for(tr.map.as_deref()),
    });
    format!("{req}\n")
}

/// If a newer save was written, publish the last frame again with its progress. The frame keeps its sample time,
/// so a closed game does not look live.
fn check_save(tr: &mut Translator, hub: &Hub) {
    let Some(update) = tr.save.poll() else { return };
    if !tr.on_save(&update) {
        return;
    }
    tracing::info!("longshot: slot {}: {} collectibles saved", update.slot, tr.saved.len());
    republish(tr, hub, update.mtime_ms);
}

/// Publish the current progress on the last frame, or on one with no position when there is none.
fn republish(tr: &Translator, hub: &Hub, ts_ms: u64) {
    let mut frame = hub.latest().filter(|f| f.game_id == GAME_ID).unwrap_or_else(|| TelemetryFrame {
        v: gameatlas_protocol::PROTOCOL_VERSION,
        game_id: GAME_ID.into(),
        source: Source::SaveWatcher,
        ts_ms,
        session: Session::default(),
        location: None,
        context: BTreeMap::new(),
        progress: Progress::default(),
    });
    frame.progress.flags_set = tr.progress_flags();
    hub.publish(frame);
}

/// Reading the 64-bit flag table: three pointer hops, then the entries. One request is in flight at a time.
#[derive(Debug, Clone, Copy, PartialEq)]
enum MemStep {
    Holder,
    Manager,
    Table,
    Entries,
}

struct MemPoll {
    wanted: BTreeSet<u64>,
    /// The request waiting for its reply.
    pending: Option<(u64, MemStep)>,
    /// The bridge refused memory reads: don't ask again on this connection.
    off: bool,
}

/// What to do after a `mem_read` reply.
enum MemNext {
    Read(MemStep, u64, u64),
    Keys(Vec<u64>),
    Stop,
}

impl MemPoll {
    fn on_reply(&mut self, step: MemStep, reply: &Value) -> MemNext {
        if reply["ok"].as_bool() != Some(true) {
            // `forbidden`: no HOS_CONTROL_MEM. `unavailable`: this build can't. Anything else may pass.
            self.off |= matches!(reply["error"].as_str(), Some("forbidden" | "unavailable"));
            return MemNext::Stop;
        }
        let Some(data) = reply["data"].as_str().and_then(from_hex) else { return MemNext::Stop };
        let u64_at = |o: usize| data.get(o..o + 8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes);
        // A null or tiny pointer: the game has not built the manager yet.
        let pointer = |o: usize| u64_at(o).filter(|&p| p >= 0x10_0000);
        let next = match step {
            MemStep::Holder => pointer(0).map(|p| MemNext::Read(MemStep::Manager, p, 8)),
            MemStep::Manager => pointer(0).map(|p| MemNext::Read(MemStep::Table, p + mem::TABLE_AT, 16)),
            MemStep::Table => {
                let count = u64_at(0).map(|v| v as u32).filter(|c| (1..=mem::MAX_ENTRIES).contains(c));
                count.zip(pointer(8)).map(|(c, p)| MemNext::Read(MemStep::Entries, p, u64::from(c) * mem::ENTRY as u64))
            }
            MemStep::Entries => mem::true_keys(&data, &self.wanted).map(MemNext::Keys),
        };
        next.unwrap_or(MemNext::Stop)
    }
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    let nibble = |c: u8| (c as char).to_digit(16).map(|v| v as u8);
    let b = s.as_bytes();
    if !b.len().is_multiple_of(2) {
        return None;
    }
    b.as_chunks::<2>().0.iter().map(|p| Some(nibble(p[0])? << 4 | nibble(p[1])?)).collect()
}

fn mem_read_line(id: u64, addr: u64, size: u64) -> String {
    format!("{}\n", json!({"id": id, "cmd": "mem_read", "addr": addr, "size": size, "format": "hex"}))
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

    let mut memory = MemPoll { wanted: tr.wanted_keys(), pending: None, off: false };
    let every_save = tokio::time::interval(SAVE_POLL);
    let every_mem = tokio::time::interval(MEM_POLL);
    tokio::pin!(every_save, every_mem);

    loop {
        let line = tokio::select! {
            line = lines.next_line() => match line? {
                Some(line) => line,
                None => break,
            },
            _ = every_save.tick() => {
                check_save(tr, hub);
                continue;
            }
            _ = every_mem.tick() => {
                // Every request gets a reply (the bridge answers `timeout` itself).
                if !memory.off && !memory.wanted.is_empty() && tr.map.is_some() && memory.pending.is_none() {
                    wr.write_all(mem_read_line(next_id, mem::MGR_SLOT, 8).as_bytes()).await?;
                    memory.pending = Some((next_id, MemStep::Holder));
                    next_id += 1;
                }
                continue;
            }
        };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            tracing::debug!("longshot: unreadable line");
            continue;
        };
        // `resubscribe`: the scene's flag list may have changed. `force`: the bridge dropped changes (`more > 0`),
        // so subscribe again even with the same flags; the reply's samples re-read them (a subscribe replaces the last).
        let mut resubscribe = false;
        let mut force = false;
        match msg["event"].as_str() {
            // Either name: a bridge only sends the one it was asked for.
            Some("game" | "oot") => {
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
            None if memory.pending.is_some_and(|(id, _)| msg["id"].as_u64() == Some(id)) => {
                let Some((_, step)) = memory.pending.take() else { continue };
                match memory.on_reply(step, &msg) {
                    MemNext::Read(step, addr, size) => {
                        wr.write_all(mem_read_line(next_id, addr, size).as_bytes()).await?;
                        memory.pending = Some((next_id, step));
                        next_id += 1;
                    }
                    MemNext::Keys(keys) => {
                        if tr.on_keys(&keys) {
                            republish(tr, hub, now_ms());
                        }
                    }
                    MemNext::Stop => {}
                }
            }
            None => {
                if msg["ok"].as_bool() == Some(true) && msg.get("slots").is_some() {
                    // The bridge knows where the saves really are.
                    if let Some(path) = msg["path"].as_str().filter(|_| !tr.rules.save_flags.is_empty()) {
                        tr.save.root = Some(PathBuf::from(path));
                    }
                    tr.on_saves(&msg);
                    check_save(tr, hub);
                } else if let Some(stream) = GameStream::from_refusal(&msg).filter(|s| *s != tr.stream) {
                    // Another Longshot version: subscribe again under the name it uses.
                    tracing::info!("longshot: the bridge calls the game stream `{}`", stream.name());
                    tr.stream = stream;
                    force = true;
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
    use crate::longshot_save::synthetic_save;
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
        LongshotRules { scenes, ..Default::default() }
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
        assert_eq!(split_map("HyruleField_Child"), ("HyruleField", Some("child"), None));
        assert_eq!(split_map("Market_Adult"), ("Market", Some("adult"), None));
        assert_eq!(split_map("FireTemple"), ("FireTemple", None, None));
        // Seen live 2026-12-03 in adult Kakariko: the era is not the last part.
        assert_eq!(
            split_map("KakarikoVillage_Adult_Alternative"),
            ("KakarikoVillage", Some("adult"), Some("Alternative"))
        );
        assert_eq!(split_map("Foo_Childish_Child"), ("Foo_Childish", Some("child"), None));
    }

    #[test]
    fn story_variant_maps_to_its_area() {
        let mut tr = Translator::new(rules(), North::NegZ);
        let f = tr.frame(&json!({"map":"KakarikoVillage_Adult_Alternative","pos":[1.0,97.0,2.0]})).unwrap();
        assert_eq!(f.location.unwrap().scene_id, "KakarikoVillage");
        assert_eq!((&f.context["era"], &f.context["variant"]), (&json!("adult"), &json!("Alternative")));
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
    fn reload_drops_unsaved_live_ticks() {
        let hp = "HyruleField_Enemy_Scrub_Business_HeartPiece_01";
        let mut tr = Translator::new(rules(), North::NegZ);
        let mut g = sample();
        g["flags"][hp] = json!(true);
        tr.frame(&g).unwrap();
        // Reloaded in the same scene: the live value reads 0 again.
        assert!(tr.frame(&sample()).unwrap().progress.flags_set.is_empty());
        // Reloaded and left the scene: the next save (which lacks the flag) drops it.
        tr.frame(&g).unwrap();
        tr.frame(&json!({"map":"FireTemple","flags":{"DungeonRoom":0}})).unwrap();
        let file = crate::longshot_save::SaveFile::parse(&crate::longshot_save::synthetic_save(&[], &[])).unwrap();
        assert!(tr.on_save(&SaveUpdate { file, slot: "01".into(), mtime_ms: 1 }));
        assert!(tr.progress_flags().is_empty());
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
        assert_eq!(sub["events"], json!(["map", "game", "state"]));
        assert_eq!(sub["flags"], json!(["DungeonRoom"]));
        swr.write_all(b"{\"id\":1,\"ok\":true,\"frame\":1,\"slots\":[{\"slot\":\"02\",\"newest\":true}]}\n").await.unwrap();
        swr.write_all(format!("{}\n", json!({"event":"game","sub":2,"frame":2,"game":sample()})).as_bytes()).await.unwrap();
        // Entering Hyrule Field asks for its heart-piece flag.
        let resub: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(resub["flags"], json!(["DungeonRoom", "HyruleField_Enemy_Scrub_Business_HeartPiece_01"]));
        rx.changed().await.unwrap();
        let f = rx.borrow_and_update().clone().unwrap();
        assert_eq!((f.session.profile_slot.as_deref(), f.context["save_slot"].as_str()), (None, Some("02")));
        assert_eq!(f.location.unwrap().scene_id, "HyruleField");
        // Same scene, but the bridge dropped changes: subscribe again with the same flags.
        let mut g = sample();
        g["more"] = json!(11);
        swr.write_all(format!("{}\n", json!({"event":"game","sub":3,"frame":3,"game":g})).as_bytes()).await.unwrap();
        let again: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(again["cmd"], "subscribe");
        assert_eq!(again["flags"], resub["flags"]);
        assert_ne!(again["id"], resub["id"]);
        drop(swr);
        drop(lines);
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }

    /// Longshot 3's bridge has no `game` stream: it refuses the first subscription and the collector asks for `oot`,
    /// on this connection and the next.
    #[tokio::test]
    async fn older_bridge_gets_oot() {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let hub2 = hub.clone();
        let task = tokio::spawn(async move {
            let mut tr = Translator::new(rules(), North::NegZ);
            let _ = session(client, &mut tr, &hub2, 12).await;
            tr.stream
        });
        let (srd, mut swr) = tokio::io::split(server);
        let mut lines = BufReader::new(srd).lines();
        let mut next = async || -> Value { serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap() };
        assert_eq!(next().await["cmd"], "saves");
        let sub = next().await;
        assert_eq!(sub["events"], json!(["map", "game", "state"]));
        let refusal = json!({"id": sub["id"], "ok": false, "frame": 1, "error": "bad_request",
                             "message": "events: present, state, log, map, oot"});
        swr.write_all(format!("{refusal}\n").as_bytes()).await.unwrap();
        let sub = next().await;
        assert_eq!((&sub["cmd"], &sub["events"]), (&json!("subscribe"), &json!(["map", "oot", "state"])));
        assert_eq!(sub["flags"], json!(["DungeonRoom"]));
        swr.write_all(format!("{}\n", json!({"event":"oot","sub":3,"frame":3,"game":sample()})).as_bytes()).await.unwrap();
        rx.changed().await.unwrap();
        assert_eq!(rx.borrow_and_update().clone().unwrap().location.unwrap().scene_id, "HyruleField");
        drop(swr);
        drop(lines);
        let stream = tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
        assert_eq!(stream, GameStream::Oot);
    }

    #[test]
    fn refusal_names_the_stream() {
        let refusal = |m: &str| json!({"id": 2, "ok": false, "error": "bad_request", "message": m});
        assert_eq!(GameStream::from_refusal(&refusal("events: present, state, log, map, oot")), Some(GameStream::Oot));
        assert_eq!(GameStream::from_refusal(&refusal("events: present, state, log, map, game")), Some(GameStream::Game));
        assert_eq!(GameStream::from_refusal(&refusal("events: a list (present, state, log, map, oot)")), Some(GameStream::Oot));
        // Other refusals, and other replies, name no stream.
        assert_eq!(GameStream::from_refusal(&refusal("flags and changes need events:[\"oot\"]")), None);
        assert_eq!(GameStream::from_refusal(&refusal("events: present, state, log, map")), None);
        let busy = json!({"ok": false, "error": "busy", "message": "events: oot"});
        assert_eq!(GameStream::from_refusal(&busy), None);
        assert_eq!(GameStream::from_refusal(&json!({"ok": true, "events": ["map", "oot"]})), None);
    }

    fn collectible_rules() -> LongshotRules {
        let mut r = rules();
        r.save_flags = ["gd:IsTreasureBoxOpen.1", "b64:7", "b64:8"].map(String::from).into();
        r
    }

    #[test]
    fn long_flag_names_go_by_hash() {
        let name = "DeathMountain_Enemy_Scrub_Business_HeartPiece_01";
        let mut scene = SceneRules::default();
        scene.flags.insert(name.into(), format!("gd:{name}"));
        let rules = LongshotRules { scenes: [("DeathMountainTrail".to_string(), scene)].into(), ..Default::default() };
        let mut tr = Translator::new(rules, North::NegZ);
        assert_eq!(tr.flags_for(Some("DeathMountainTrail_Child")), ["DungeonRoom", "0x6b8fc751"]);
        let f = tr.frame(&json!({"map":"DeathMountainTrail_Child","flags":{"0x6b8fc751":1}})).unwrap();
        assert_eq!(f.progress.flags_set, [format!("gd:{name}")]);
    }

    #[tokio::test]
    async fn save_ticks_without_the_game() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("slot_03")).unwrap();
        let save = synthetic_save(&[("IsTreasureBoxOpen.1", 1)], &[7, 99]);
        std::fs::write(dir.path().join("slot_03/progress.sav"), save).unwrap();
        let hub = Hub::new(WaypointState::default());
        let mut tr = Translator::new(collectible_rules(), North::NegZ);
        tr.save = SaveWatch::new(Some(dir.path().into()));
        check_save(&mut tr, &hub);
        let f = hub.latest().unwrap();
        assert_eq!(f.progress.flags_set, ["b64:7", "gd:IsTreasureBoxOpen.1"]);
        assert_eq!((f.source, f.session.profile_slot.as_deref()), (Source::SaveWatcher, None));
        assert_eq!(tr.slot.as_deref(), Some("03"));
        assert!(f.location.is_none() && f.ts_ms <= now_ms());
        // A later live sample keeps the saved ticks.
        let f = tr.frame(&sample()).unwrap();
        assert_eq!(f.progress.flags_set.len(), 2);
    }

    /// Answer the collector's `mem_read`s from a fake game memory until it has read the entries.
    async fn fake_memory(reply: impl Fn(u64, u64) -> Value) -> Vec<String> {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let task = tokio::spawn(async move {
            let mut tr = Translator::new(collectible_rules(), North::NegZ);
            session(client, &mut tr, &hub, 12).await
        });
        let (srd, mut swr) = tokio::io::split(server);
        let mut lines = BufReader::new(srd).lines();
        swr.write_all(b"{\"event\":\"map\",\"map\":\"HyruleField_Child\"}\n").await.unwrap();
        let mut reads = 0;
        while reads < 4 {
            let req: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            if req["cmd"] != "mem_read" {
                continue;
            }
            let mut r = reply(req["addr"].as_u64().unwrap(), req["size"].as_u64().unwrap());
            r["id"] = req["id"].clone();
            swr.write_all(format!("{r}\n").as_bytes()).await.unwrap();
            if r["ok"] == json!(false) {
                break;
            }
            reads += 1;
        }
        let ticked = match tokio::time::timeout(Duration::from_millis(200), rx.changed()).await {
            Ok(_) => rx.borrow().clone().unwrap().progress.flags_set,
            Err(_) => Vec::new(),
        };
        task.abort();
        ticked
    }

    #[tokio::test(start_paused = true)]
    async fn memory_read_ticks_64_bit_flags() {
        fn hex(b: &[u8]) -> String {
            b.iter().map(|x| format!("{x:02x}")).collect()
        }
        let ticked = fake_memory(|addr, size| {
            let data = match addr {
                mem::MGR_SLOT => 0x20_0000u64.to_le_bytes().to_vec(),
                0x20_0000 => 0x30_0000u64.to_le_bytes().to_vec(),
                0x30_0c58 => [2u64, 0x40_0000].iter().flat_map(|v| v.to_le_bytes()).collect(),
                0x40_0000 => {
                    let mut d = vec![0u8; 32];
                    d[0] = 7;
                    d[16] = 8;
                    d[16 + 12] = 1;
                    d
                }
                other => panic!("unexpected read at {other:#x}"),
            };
            assert_eq!(data.len() as u64, size);
            json!({"ok": true, "data": hex(&data)})
        })
        .await;
        assert_eq!(ticked, ["b64:8"]);
    }

    #[tokio::test(start_paused = true)]
    async fn forbidden_memory_is_silent() {
        let ticked = fake_memory(|_, _| json!({"ok": false, "error": "forbidden"})).await;
        assert!(ticked.is_empty());
    }
}

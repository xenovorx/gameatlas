//! The Legend of Zelda: The Wind Waker HD (the `wwhd` recomp port): Link's place and what is taken.
//!
//! Two files, both written by the game side:
//! - `live.bin`, from the *Phone Map QR* game mod (`collectors/wwhd-phone-map-qr/`), about once a second
//!   while the game runs: Link's stage, room, x/y/z and yaw, the active save slot, and the save data as it
//!   sits in memory (so ticks show without saving: Wind Waker has no autosave).
//! - `cking.sav`, the game's save (three Quest Logs), when the player saves.
//!
//! "Taken" flags (the strings the pack's markers name):
//! - `tbox:<table>:<bit>`: a chest (bit of `dSv_memory_c[table].tbox`);
//! - `salvaged:<bit>`: sunken treasure of Treasure/Triforce Chart `bit + 1` (`dSv_player_map_c`, salvaged bits);
//! - `ocean:<square>:<bit>`: other salvage (light rings, Big Octo...; `dSv_ocean_c[square]`).
//!
//! Offsets: the port's `tools/savegame/wwsave.py` (the file's packed `dSv_save_c`), hd-minimap and the
//! zeldaret/tww decomp (the same structure in memory). The mod's layout is in its `src/mod.c`.

use crate::collector::{Collector, modified};
use crate::{Hub, geo};
use anyhow::{Context, Result, bail};
use gameatlas_protocol::{Location, North, PROTOCOL_VERSION, Progress, Session, Source, TelemetryFrame};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const GAME_ID: &str = "wwhd";
/// The scene of the Great Sea in the pack (the stage is called `sea` in the game too).
pub const SEA: &str = "sea";

/// `cking.sav`: three slots of this size, then per-slot extra sections (names among them).
const SLOT_SIZE: usize = 0xA94;
/// The game's part of `cking.sav`; the port may append its own block after it.
pub const SAVE_SIZE: usize = 8966;
/// The Quest Log names: UTF-16BE, 9 characters, after the slots and their player/status/event sections.
const NAME_OFF: usize = 3 * SLOT_SIZE + 3 * (16 + 4 + 20);

/// Where the flags sit in a slot of the file (packed) and in memory (`dSv_save_c`).
#[derive(Clone, Copy)]
struct Layout {
    map: usize,
    memory: usize,
    ocean: usize,
}
const FILE: Layout = Layout { map: 191, memory: 884, ocean: 1460 };
const MEMORY: Layout = Layout { map: 0xC4, memory: 0x380, ocean: 0x5C0 };

/// `live.bin` (big-endian): header, Link, then `dSv_save_c` bytes 0..0x724, then the current stage's
/// live `dSv_memBit_c` (0x24 bytes).
pub const LIVE_SIZE: usize = 1904;
const LIVE_DATA: usize = 40;
const LIVE_MEMBIT: usize = LIVE_DATA + 0x724;
/// A snapshot older than this means the game is closed (loading screens pause it for a while).
const LIVE_FOR: Duration = Duration::from_secs(60);

/// The Great Sea is 7 x 7 squares of 100 000 units, from -350 000 to 350 000 on x and z.
const SQUARE: f64 = 100_000.0;
const SEA_HALF: f64 = 350_000.0;
const COLUMNS: &[u8; 7] = b"ABCDEFG";

fn be16(d: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([d[o], d[o + 1]])
}

fn be32(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

/// The sea square (1..=49, A1 = 1, G7 = 49) under a point of the Great Sea, or 0 off the chart.
pub fn sea_square(x: f64, z: f64) -> u8 {
    let col = ((x + SEA_HALF) / SQUARE).floor();
    let row = ((z + SEA_HALF) / SQUARE).floor();
    if (0.0..7.0).contains(&col) && (0.0..7.0).contains(&row) { (row as u8) * 7 + col as u8 + 1 } else { 0 }
}

/// `D2` for square 11: the column letter, then the row number.
pub fn square_label(square: u8) -> Option<String> {
    (1..=49).contains(&square).then(|| format!("{}{}", COLUMNS[(square as usize - 1) % 7] as char, (square - 1) / 7 + 1))
}

/// The middle of a sea square, `[x, 0, z]`.
pub fn square_center(square: u8) -> Option<[f64; 3]> {
    (1..=49).contains(&square).then(|| {
        let (row, col) = (f64::from((square - 1) / 7), f64::from((square - 1) % 7));
        [col * SQUARE - SEA_HALF + SQUARE / 2.0, 0.0, row * SQUARE - SEA_HALF + SQUARE / 2.0]
    })
}

/// The taken flags of one Quest Log's `dSv_save_c` bytes (file or memory layout). `live_membit`: the current
/// stage's live chest bits, newer than their copy in `memory[table]`.
fn flags_of(g: &[u8], at: Layout, live_membit: Option<(u8, u32)>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for table in 0..16u8 {
        let mut bits = be32(g, at.memory + 0x24 * table as usize);
        if let Some((t, live)) = live_membit
            && t == table
        {
            bits |= live;
        }
        out.extend((0..32).filter(|b| bits >> b & 1 == 1).map(|b| format!("tbox:{table}:{b}")));
    }
    for word in 0..4 {
        let bits = be32(g, at.map + 48 + 4 * word);
        out.extend((0..32).filter(|b| bits >> b & 1 == 1).map(|b| format!("salvaged:{}", word * 32 + b)));
    }
    for square in 0..50 {
        let bits = be16(g, at.ocean + 2 * square);
        out.extend((0..16).filter(|b| bits >> b & 1 == 1).map(|b| format!("ocean:{square}:{b}")));
    }
    out
}

/// One Quest Log of `cking.sav`.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveSlot {
    pub name: String,
    pub flags: BTreeSet<String>,
    pub rupees: u16,
    /// Max life and life, in quarter hearts.
    pub life: (u16, u16),
}

impl SaveSlot {
    /// An empty Quest Log has no flags and no rupees.
    pub fn used(&self) -> bool {
        !self.flags.is_empty() || self.rupees > 0
    }
}

/// The three Quest Logs of a `cking.sav`.
pub fn read_save(raw: &[u8]) -> Result<[SaveSlot; 3]> {
    if raw.len() < SAVE_SIZE {
        bail!("cking.sav is {} bytes, expected at least {SAVE_SIZE}", raw.len());
    }
    Ok(std::array::from_fn(|s| {
        let g = &raw[s * SLOT_SIZE..(s + 1) * SLOT_SIZE];
        let nb = &raw[NAME_OFF + 18 * s..NAME_OFF + 18 * s + 18];
        let units: Vec<u16> = nb.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
        let name = String::from_utf16_lossy(&units);
        SaveSlot {
            name: if name.is_empty() { "Link".into() } else { name },
            flags: flags_of(g, FILE, None),
            rupees: be16(g, 4),
            life: (be16(g, 0), be16(g, 2)),
        }
    }))
}

/// One `live.bin` snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub seq: u32,
    /// Quest Log 0..=2.
    pub slot: u8,
    /// Link was updated in the last second (false on the title screen, in some cutscenes).
    pub seen: bool,
    pub room: i8,
    pub stage: String,
    pub pos: [f32; 3],
    /// 0 = toward +z, 0x4000 = toward +x.
    pub yaw: i16,
    pub rupees: u16,
    pub life: (u16, u16),
    data: Vec<u8>,
    membit: u32,
}

impl Live {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        if raw.len() != LIVE_SIZE || &raw[..4] != b"WWPM" {
            bail!("not a live.bin snapshot ({} bytes)", raw.len());
        }
        if be32(raw, 4) != 1 {
            bail!("live.bin version {} (this GameAtlas reads 1)", be32(raw, 4));
        }
        let f = |o| f32::from_bits(be32(raw, o));
        let data = raw[LIVE_DATA..LIVE_MEMBIT].to_vec();
        Ok(Self {
            seq: be32(raw, 8),
            slot: if raw[12] < 3 { raw[12] } else { 0 },
            seen: raw[13] != 0,
            room: raw[14] as i8,
            stage: raw[16..24].split(|&b| b == 0).next().unwrap_or_default().iter().map(|&b| b as char).collect(),
            pos: [f(24), f(28), f(32)],
            yaw: be16(raw, 36) as i16,
            rupees: be16(&data, 4),
            life: (be16(&data, 0), be16(&data, 2)),
            membit: be32(raw, LIVE_MEMBIT),
            data,
        })
    }

    /// The playing Quest Log's taken flags; `table`: the save table of the current stage (its live chest bits
    /// are merged in).
    pub fn flags(&self, table: Option<u8>) -> BTreeSet<String> {
        flags_of(&self.data, MEMORY, table.filter(|&t| t < 16).map(|t| (t, self.membit)))
    }
}

/// `stages.json` of the pack: what the collector needs to know about each stage.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StageInfo {
    /// The save table that keeps this stage's chests (`dSv_memory_c` index).
    #[serde(default)]
    pub table: Option<u8>,
    /// The sea square it is on (0 = unknown).
    #[serde(default)]
    pub square: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The pack has a scene (map) with this stage's id.
    #[serde(default)]
    pub scene: bool,
}

pub type Stages = BTreeMap<String, StageInfo>;

/// The pack's `stages.json`, if it has one.
pub fn load_stages(pack_dir: &Path) -> Result<Option<Stages>> {
    let path = pack_dir.join("stages.json");
    if !path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(Some(serde_json::from_slice(&raw).with_context(|| format!("parsing {}", path.display()))?))
}

/// Default places of the files under a portable port folder (`.../ZeldaWWHDRecomp`).
pub fn port_paths(port_dir: &Path) -> (PathBuf, PathBuf) {
    (
        port_dir.join("data/user/ModManager/Data/wwhd-phone-map/live.bin"),
        port_dir.join("data/save/user/cking.sav"),
    )
}

pub struct WwhdCollector {
    live: PathBuf,
    save: PathBuf,
    stages: Stages,
    /// Show this Quest Log (0..=2) when the game is closed, instead of the last one played.
    slot: Option<u8>,
    pub poll: Duration,
}

impl WwhdCollector {
    pub fn new(live: impl Into<PathBuf>, save: impl Into<PathBuf>) -> Self {
        Self { live: live.into(), save: save.into(), stages: Stages::new(), slot: None, poll: Duration::from_millis(500) }
    }

    /// The pack's `stages.json`: without it Link is only placed on the Great Sea, and chests opened in the
    /// current stage tick only when he leaves it.
    pub fn with_stages(mut self, stages: Stages) -> Self {
        self.stages = stages;
        self
    }

    pub fn with_slot(mut self, slot: Option<u8>) -> Self {
        self.slot = slot.filter(|&s| s < 3);
        self
    }
}

/// What the collector remembers between polls.
#[derive(Default)]
struct State {
    save_stamp: Option<(SystemTime, u64)>,
    save: Option<[SaveSlot; 3]>,
    live_stamp: Option<(SystemTime, u64)>,
    /// Stamps of the last failed reads, so a bad file is logged once (it is still read again every poll).
    save_failed: Option<(SystemTime, u64)>,
    live_failed: Option<(SystemTime, u64)>,
    live: Option<Live>,
    live_at: Option<SystemTime>,
    /// The last Quest Log played, and Link's last place on the Great Sea.
    last_slot: Option<u8>,
    last_sea: Option<[f64; 3]>,
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    std::fs::metadata(path).ok().and_then(|m| Some((m.modified().ok()?, m.len())))
}

fn ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(1, |d| (d.as_millis() as u64).max(1))
}

impl State {
    /// Read whichever file changed. Returns whether anything did.
    fn refresh(&mut self, live_path: &Path, save_path: &Path) -> bool {
        let mut changed = false;
        let s = stamp(save_path);
        // A stamp is kept only after a good read: a file caught mid-write (live.bin is written in place) is read
        // again at the next poll, even when the write finished within the same mtime tick.
        if s.is_some() && s != self.save_stamp {
            match std::fs::read(save_path).map_err(anyhow::Error::from).and_then(|raw| read_save(&raw)) {
                Ok(slots) => {
                    self.save_stamp = s;
                    self.save_failed = None;
                    self.save = Some(slots);
                    changed = true;
                }
                Err(e) => {
                    if self.save_failed != s {
                        tracing::warn!("{}: {e:#}", save_path.display());
                        self.save_failed = s;
                    }
                }
            }
        }
        let s = stamp(live_path);
        if s.is_some() && s != self.live_stamp {
            match std::fs::read(live_path).map_err(anyhow::Error::from).and_then(|raw| Live::parse(&raw)) {
                Ok(live) => {
                    self.live_stamp = s;
                    self.live_failed = None;
                    self.live_at = modified(live_path);
                    self.live = Some(live);
                    changed = true;
                }
                Err(e) => {
                    if self.live_failed != s {
                        tracing::debug!("{}: {e:#}", live_path.display());
                        self.live_failed = s;
                    }
                }
            }
        }
        changed
    }

    fn is_live(&self, now: SystemTime) -> bool {
        self.live.is_some() && self.live_at.is_some_and(|t| now.duration_since(t).map_or(true, |age| age < LIVE_FOR))
    }

    /// The frame to publish, or `None` while nothing is known.
    fn frame(&mut self, stages: &Stages, slot_override: Option<u8>, now: SystemTime) -> Option<TelemetryFrame> {
        let mut context = BTreeMap::new();
        let mut counters = BTreeMap::new();
        let (source, ts_ms, slot, flags, location, life, rupees);
        if self.is_live(now) {
            let live = self.live.clone()?;
            source = Source::ModBridge;
            ts_ms = self.live_at.map_or(1, ms);
            slot = live.slot;
            self.last_slot = Some(slot);
            let info = stages.get(&live.stage);
            flags = live.flags(info.and_then(|i| i.table));
            (life, rupees) = (live.life, live.rupees);
            location = if live.seen { self.place(&live, stages, &mut context) } else { None };
        } else {
            let slots = self.save.as_ref()?;
            source = Source::SaveWatcher;
            ts_ms = self.save_stamp.map_or(1, |s| ms(s.0));
            // The Quest Log asked for, else the last one played, else the one furthest along.
            slot = slot_override.or(self.last_slot).unwrap_or_else(|| {
                (0..3u8).max_by_key(|&i| (slots[i as usize].flags.len(), std::cmp::Reverse(i))).unwrap_or(0)
            });
            let s = &slots[slot as usize];
            flags = s.flags.clone();
            (life, rupees) = (s.life, s.rupees);
            location = None;
        }
        if let Some(s) = self.save.as_ref().map(|slots| &slots[slot as usize]) {
            context.insert("quest_log".into(), json!(format!("{} (File {})", s.name, slot + 1)));
        }
        if life.0 > 0 {
            context.insert("hearts".into(), json!(format!("{}/{}", f64::from(life.1) / 4.0, life.0 / 4)));
        }
        counters.insert("rupees".into(), i64::from(rupees));
        Some(TelemetryFrame {
            v: PROTOCOL_VERSION,
            game_id: GAME_ID.into(),
            source,
            ts_ms,
            session: Session { profile_slot: Some((slot + 1).to_string()) },
            location,
            context,
            progress: Progress { flags_set: flags.into_iter().collect(), counters },
        })
    }

    /// Where Link is: the Great Sea, an indoor stage the pack has a map of, or (any other stage) his
    /// stage's square on the Great Sea.
    fn place(&mut self, live: &Live, stages: &Stages, context: &mut BTreeMap<String, serde_json::Value>) -> Option<Location> {
        let [x, y, z] = live.pos.map(f64::from);
        let heading = Some(geo::heading_from_yaw_z0_x90(f64::from(live.yaw) * 360.0 / 65536.0, North::NegZ));
        let info = stages.get(&live.stage);
        let square = if live.stage == SEA {
            if (1..=49).contains(&live.room) { live.room as u8 } else { sea_square(x, z) }
        } else {
            info.map_or(0, |i| i.square)
        };
        if let Some(label) = square_label(square) {
            context.insert("square".into(), json!(label));
        }
        context.insert("stage".into(), json!(live.stage));
        if live.stage == SEA {
            self.last_sea = Some([x, y, z]);
            return Some(Location { scene_id: SEA.into(), region_id: None, floor_id: None, coords: [x, y, z], heading_deg: heading });
        }
        if info.is_some_and(|i| i.scene) {
            return Some(Location { scene_id: live.stage.clone(), region_id: None, floor_id: None, coords: [x, y, z], heading_deg: heading });
        }
        // No map of this place: show Link on the sea, at his stage's square (or where he left the sea).
        if let Some(name) = info.and_then(|i| i.name.clone()) {
            context.insert("inside".into(), json!(name));
        }
        let at = square_center(square).or(self.last_sea)?;
        Some(Location { scene_id: SEA.into(), region_id: Some(live.stage.clone()), floor_id: None, coords: at, heading_deg: None })
    }
}

impl Collector for WwhdCollector {
    fn name(&self) -> &'static str {
        "wwhd"
    }

    async fn run(self, hub: Hub) -> Result<()> {
        tracing::info!("watching {} and {}", self.live.display(), self.save.display());
        let mut state = State::default();
        let mut was_live = false;
        let mut poll = tokio::time::interval(self.poll);
        loop {
            poll.tick().await;
            let mut changed = state.refresh(&self.live, &self.save);
            // The game closing changes nothing on disk: look at the snapshot's age too.
            let now = SystemTime::now();
            let live = state.is_live(now);
            changed |= live != was_live;
            was_live = live;
            if changed && let Some(frame) = state.frame(&self.stages, self.slot, now) {
                hub.publish(frame);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::spawn_collector;
    use gameatlas_protocol::WaypointState;

    /// A `cking.sav` with a chest, a sunken treasure and a light ring taken in Quest Log `slot`, named `name`.
    pub fn synthetic_save(slot: usize, name: &str) -> Vec<u8> {
        let mut raw = vec![0u8; SAVE_SIZE + 100]; // the port's own block after the game's part
        let g = slot * SLOT_SIZE;
        raw[g + FILE.memory + 0x24 * 3..][..4].copy_from_slice(&(1u32 << 5).to_be_bytes()); // tbox:3:5
        raw[g + FILE.map + 48 + 4..][..4].copy_from_slice(&(1u32 << 2).to_be_bytes()); // salvaged:34
        raw[g + FILE.ocean + 2 * 11..][..2].copy_from_slice(&(1u16 << 4).to_be_bytes()); // ocean:11:4
        raw[g + 4..][..2].copy_from_slice(&123u16.to_be_bytes());
        raw[g..][..4].copy_from_slice(&[0, 20, 0, 18]);
        for (i, u) in name.encode_utf16().enumerate() {
            raw[NAME_OFF + 18 * slot + 2 * i..][..2].copy_from_slice(&u.to_be_bytes());
        }
        raw
    }

    /// A `live.bin` for Quest Log `slot` at `stage` / `room`, with chest bit 7 of table 4 in memory and
    /// bit 9 only in the stage's live chest bits.
    pub fn synthetic_live(slot: u8, stage: &str, room: i8, pos: [f32; 3], yaw: i16) -> Vec<u8> {
        let mut raw = vec![0u8; LIVE_SIZE];
        raw[..4].copy_from_slice(b"WWPM");
        raw[4..8].copy_from_slice(&1u32.to_be_bytes());
        raw[8..12].copy_from_slice(&42u32.to_be_bytes());
        raw[12] = slot;
        raw[13] = 1;
        raw[14] = room as u8;
        raw[16..16 + stage.len()].copy_from_slice(stage.as_bytes());
        for (i, v) in pos.iter().enumerate() {
            raw[24 + 4 * i..][..4].copy_from_slice(&v.to_bits().to_be_bytes());
        }
        raw[36..38].copy_from_slice(&yaw.to_be_bytes());
        raw[LIVE_DATA + MEMORY.memory + 0x24 * 4..][..4].copy_from_slice(&(1u32 << 7).to_be_bytes());
        raw[LIVE_DATA + 4..][..2].copy_from_slice(&55u16.to_be_bytes());
        raw[LIVE_MEMBIT..][..4].copy_from_slice(&(1u32 << 9).to_be_bytes());
        raw
    }

    #[test]
    fn squares() {
        assert_eq!(sea_square(-349_000.0, -349_000.0), 1);
        assert_eq!(sea_square(349_000.0, 349_000.0), 49);
        assert_eq!(sea_square(0.0, -200_000.0), 11); // Windfall
        assert_eq!(sea_square(400_000.0, 0.0), 0);
        assert_eq!(square_label(11).as_deref(), Some("D2"));
        assert_eq!(square_label(44).as_deref(), Some("B7"));
        assert_eq!(square_label(0), None);
        assert_eq!(sea_square(square_center(11).unwrap()[0], square_center(11).unwrap()[2]), 11);
    }

    #[test]
    fn save_slots_and_flags() {
        let slots = read_save(&synthetic_save(1, "Tetra")).unwrap();
        assert!(!slots[0].used() && !slots[2].used());
        assert_eq!(slots[0].name, "Link");
        let s = &slots[1];
        assert_eq!((s.name.as_str(), s.rupees, s.life), ("Tetra", 123, (20, 18)));
        assert_eq!(s.flags.iter().collect::<Vec<_>>(), ["ocean:11:4", "salvaged:34", "tbox:3:5"]);
        assert!(read_save(&[0; 100]).is_err());
    }

    #[test]
    fn live_snapshot() {
        let raw = synthetic_live(2, "M_NewD2", 3, [1.5, 2.0, -3.0], 0x4000);
        let l = Live::parse(&raw).unwrap();
        assert_eq!((l.slot, l.seen, l.room, l.stage.as_str(), l.pos, l.yaw, l.rupees), (2, true, 3, "M_NewD2", [1.5, 2.0, -3.0], 0x4000, 55));
        assert_eq!(l.flags(None).into_iter().collect::<Vec<_>>(), ["tbox:4:7"]);
        assert_eq!(l.flags(Some(4)).into_iter().collect::<Vec<_>>(), ["tbox:4:7", "tbox:4:9"]);
        assert_eq!(l.flags(Some(5)).len(), 2);
        assert!(Live::parse(&raw[..100]).is_err());
        let mut bad = raw.clone();
        bad[0] = b'X';
        assert!(Live::parse(&bad).is_err());
    }

    fn stages() -> Stages {
        let mut s = Stages::new();
        s.insert("M_NewD2".into(), StageInfo { table: Some(4), square: 13, name: Some("Dragon Roost Cavern".into()), scene: true });
        s.insert("Omori".into(), StageInfo { table: Some(9), square: 41, name: None, scene: false });
        s
    }

    #[test]
    fn frames_place_link() {
        let now = SystemTime::now();
        let mut st = State { live_at: Some(now), ..State::default() };
        let frame = |st: &mut State, stage: &str, room: i8, pos: [f32; 3]| {
            st.live = Some(Live::parse(&synthetic_live(0, stage, room, pos, 0)).unwrap());
            st.frame(&stages(), None, now).unwrap()
        };
        // On the sea: the sea scene, heading down the map (yaw 0 = +z, north is -z).
        let f = frame(&mut st, "sea", 11, [100.0, 5.0, -200_000.0]);
        let at = f.location.unwrap();
        assert_eq!((at.scene_id.as_str(), at.coords, at.heading_deg), ("sea", [100.0, 5.0, -200_000.0], Some(180.0)));
        assert_eq!((f.source, f.context["square"].as_str()), (Source::ModBridge, Some("D2")));
        assert_eq!(f.session.profile_slot.as_deref(), Some("1"));
        assert_eq!(f.progress.counters["rupees"], 55);
        // In a dungeon the pack has a map of: its scene, and its live chest bits count.
        let f = frame(&mut st, "M_NewD2", 2, [10.0, 20.0, 30.0]);
        assert_eq!(f.location.unwrap().scene_id, "M_NewD2");
        assert!(f.progress.flags_set.contains(&"tbox:4:9".to_string()));
        // Somewhere without a map: on the sea, at that stage's square.
        let f = frame(&mut st, "Omori", 0, [1.0, 2.0, 3.0]);
        let at = f.location.unwrap();
        assert_eq!((at.scene_id.as_str(), at.coords, at.region_id.as_deref()), ("sea", square_center(41).unwrap(), Some("Omori")));
        // An unknown stage: where he left the sea.
        let f = frame(&mut st, "Xtest", 0, [1.0, 2.0, 3.0]);
        assert_eq!(f.location.unwrap().coords, [100.0, 5.0, -200_000.0]);
    }

    #[test]
    fn closed_game_shows_the_save() {
        let now = SystemTime::now();
        let mut st = State { save: Some(read_save(&synthetic_save(1, "Tetra")).unwrap()), ..State::default() };
        // Nothing played yet: the Quest Log furthest along.
        let f = st.frame(&stages(), None, now).unwrap();
        assert_eq!((f.source, f.session.profile_slot.as_deref(), f.location.is_none()), (Source::SaveWatcher, Some("2"), true));
        assert_eq!(f.progress.flags_set.len(), 3);
        assert_eq!(f.context["quest_log"], "Tetra (File 2)");
        // An old snapshot doesn't count as playing, but its Quest Log is kept once it was live.
        st.live = Some(Live::parse(&synthetic_live(0, "sea", 1, [0.0; 3], 0)).unwrap());
        st.live_at = Some(now - LIVE_FOR - Duration::from_secs(1));
        assert_eq!(st.frame(&stages(), None, now).unwrap().source, Source::SaveWatcher);
        st.live_at = Some(now);
        st.frame(&stages(), None, now).unwrap();
        st.live_at = Some(now - LIVE_FOR - Duration::from_secs(1));
        let f = st.frame(&stages(), None, now).unwrap();
        assert_eq!((f.source, f.session.profile_slot.as_deref()), (Source::SaveWatcher, Some("1")));
        assert_eq!(st.frame(&stages(), Some(2), now).unwrap().session.profile_slot.as_deref(), Some("3"));
    }

    #[tokio::test]
    async fn collector_follows_both_files() {
        let dir = tempfile::tempdir().unwrap();
        let (live, save) = (dir.path().join("Data/live.bin"), dir.path().join("cking.sav"));
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let mut c = WwhdCollector::new(&live, &save).with_stages(stages());
        c.poll = Duration::from_millis(30);
        let task = spawn_collector(c, hub.clone());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(hub.latest().is_none());
        std::fs::write(&save, synthetic_save(0, "Link")).unwrap();
        let next = |rx: &mut tokio::sync::watch::Receiver<Option<TelemetryFrame>>, src: Source| {
            let mut rx = rx.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        if let Some(f) = rx.borrow_and_update().clone().filter(|f| f.source == src) {
                            return f;
                        }
                        rx.changed().await.unwrap();
                    }
                })
                .await
                .expect("frame")
            }
        };
        let f = next(&mut rx, Source::SaveWatcher).await;
        assert_eq!(f.progress.flags_set.len(), 3);
        std::fs::create_dir_all(live.parent().unwrap()).unwrap();
        std::fs::write(&live, synthetic_live(0, "M_NewD2", 0, [1.0, 2.0, 3.0], 0)).unwrap();
        let f = next(&mut rx, Source::ModBridge).await;
        assert_eq!(f.location.unwrap().scene_id, "M_NewD2");
        task.abort();
    }
}

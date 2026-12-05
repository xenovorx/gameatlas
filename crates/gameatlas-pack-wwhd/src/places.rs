//! Every chest and salvage spot, with its place and the save bit that says it is taken, from the TWWHD
//! Randomizer's location list (`logic/data/location_data.yaml`, github.com/SuperDude88/TWWHD-Randomizer,
//! MIT: names, original items, which file and byte each location changes) and the player's own game files
//! (the actor entry at that byte gives the spot and its flag). Ported from wwhd-phone-map's `build_places.py`.
//!
//! How a spot's bit is found (zeldaret/tww decomp):
//! - Chest (`TRES` / `ACTR` `takara*`): `params >> 7 & 0x1F` = tbox bit, `params & 0x7F` = function type.
//!   Save table: type 7/8 -> 1, the sea -> 0, else the stage's `STAG` chunk.
//! - Salvage (`SCOB` `Salvage*`): kind = `params >> 28`, save no = `params >> 20 & 0xFF`. Kind 0 (sunken
//!   treasure): map "salvaged" bit `no - 1`; kind 2/3/4 (light ring, Big Octo...): `ocean[room]` bit `no`.

use crate::formats::{self, actor_at};
use anyhow::{Context, Result, bail};
use gameatlas_core::wwhd::{StageInfo, Stages, sea_square};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use yaml_rust2::{Yaml, YamlLoader};

/// The 7 x 7 Great Sea, square = row * 7 + column + 1 (A1 = 1, G7 = 49).
pub const ISLANDS: [&str; 49] = [
    "Forsaken Fortress", "Star Island", "Northern Fairy Island", "Gale Isle", "Crescent Moon Island",
    "Seven-Star Isles", "Overlook Island",
    "Four-Eye Reef", "Mother & Child Isles", "Spectacle Island", "Windfall Island", "Pawprint Isle",
    "Dragon Roost Island", "Flight Control Platform",
    "Western Fairy Island", "Rock Spire Isle", "Tingle Island", "Northern Triangle Island", "Eastern Fairy Island",
    "Fire Mountain", "Star Belt Archipelago",
    "Three-Eye Reef", "Greatfish Isle", "Cyclops Reef", "Six-Eye Reef", "Tower of the Gods",
    "Eastern Triangle Island", "Thorned Fairy Island",
    "Needle Rock Isle", "Islet of Steel", "Stone Watcher Island", "Southern Triangle Island", "Private Oasis",
    "Bomb Island", "Bird's Peak Rock",
    "Diamond Steppe Island", "Five-Eye Reef", "Shark Island", "Southern Fairy Island", "Ice Ring Isle",
    "Forest Haven", "Cliff Plateau Isles",
    "Horseshoe Island", "Outset Island", "Headstone Island", "Two-Eye Reef", "Angular Isles", "Boating Course",
    "Five-Star Isles",
];

/// The sea square of stages off the sea's own files (names and numbers only, as the port's
/// `tools/rando/places.py` and GreenNaugahyde's ProgressPlaces.java give them, MPL-2.0).
const STAGE_SQUARES: &[(&str, u8)] = &[
    ("Asoko", 11), ("Cave01", 34), ("Cave02", 2), ("Cave04", 16), ("Cave05", 43), ("Cave07", 12), ("Cave09", 44),
    ("Cave10", 44), ("Edaichi", 45), ("Ekaze", 4), ("GanonJ", 26), ("M2tower", 1), ("M_Dai", 45), ("M_DaiB", 45),
    ("M_DaiMB", 45), ("M_Dra09", 13), ("M_DragB", 13), ("M_NewD2", 13), ("MiniHyo", 40), ("MiniKaz", 20),
    ("Ocmera", 11), ("Pfigure", 11), ("Pjavdou", 44), ("Pnezumi", 11), ("ShipD", 30), ("Siren", 26), ("SirenB", 26),
    ("SirenMB", 26), ("TF_01", 31), ("TF_02", 7), ("TF_03", 35), ("TF_04", 33), ("TyuTyu", 12), ("kaze", 4),
    ("kazeB", 4), ("kazeMB", 4), ("kenroom", 26), ("kinBOSS", 41), ("kinMB", 41), ("kindan", 41), ("majroom", 1),
];

/// A chest, sunken treasure or other salvage.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub name: String,
    pub item: String,
    pub note: String,
    /// `chest`, `treasure` or `salvage`.
    pub kind: &'static str,
    /// The taken flag, as the collector reports it (`tbox:<table>:<bit>`, `salvaged:<bit>`, `ocean:<sq>:<bit>`).
    pub flag: String,
    pub square: u8,
    /// `sea`, or the indoor stage.
    pub stage: String,
    /// x, y, z: Great Sea units on the sea, the stage's own units indoors (y is 0 for salvage at sea).
    pub pos: [f64; 3],
}

/// The game folder (`code/`, `content/`, `meta/`) inside a portable port folder, or the folder itself.
pub fn game_dir(dir: &Path) -> Result<PathBuf> {
    if dir.join("content/Common/Stage").is_dir() {
        return Ok(dir.to_path_buf());
    }
    for e in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?.flatten() {
        if e.path().join("content/Common/Stage").is_dir() {
            return Ok(e.path());
        }
    }
    bail!("no game files (content/Common/Stage) in {}", dir.display())
}

/// The files a location path names (`content/...szs@YAZ0@SARC@x.bfres@BFRES@room.dzr`).
pub struct Game {
    root: PathBuf,
    cache: HashMap<String, Option<Rc<Vec<u8>>>>,
}

impl Game {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into(), cache: HashMap::new() }
    }

    pub fn open(&mut self, path: &str) -> Option<Rc<Vec<u8>>> {
        if let Some(d) = self.cache.get(path) {
            return d.clone();
        }
        let parts: Vec<&str> = path.split('@').collect();
        let n = parts.len();
        let data = if n == 1 {
            std::fs::read(self.root.join(path)).ok()
        } else if n >= 3 && parts[n - 2] == "SARC" {
            let outer = self.open(&parts[..n - 2].join("@"))?;
            formats::sarc(&outer).ok()?.into_iter().find(|(name, _)| name == parts[n - 1]).map(|(_, d)| d.to_vec())
        } else if n >= 3 && parts[n - 2] == "BFRES" {
            let outer = self.open(&parts[..n - 2].join("@"))?;
            formats::bfres_file(&outer, parts[n - 1]).map(<[u8]>::to_vec)
        } else if parts[n - 1] == "YAZ0" {
            formats::yaz0(&self.open(&parts[..n - 1].join("@"))?).ok()
        } else {
            None
        };
        let data = data.map(Rc::new);
        // Keep the actor files and the big packs (read for many locations); stage archives are read once each.
        if path.ends_with(".dzr") || path.ends_with(".dzs") || (n == 1 && path.ends_with(".pack")) {
            self.cache.insert(path.to_string(), data.clone());
        }
        data
    }

    fn stage_dzs(&mut self, stage: &str) -> Option<Rc<Vec<u8>>> {
        self.open(&format!("content/Common/Stage/{stage}_Stage.szs@YAZ0@SARC@Stage.bfres@BFRES@stage.dzs"))
    }

    fn room_dzr(&mut self, stage: &str, room: &str) -> Option<Rc<Vec<u8>>> {
        self.open(&format!("content/Common/Stage/{stage}_Room{room}.szs@YAZ0@SARC@Room{room}.bfres@BFRES@room.dzr"))
    }
}

/// `(stage, "Stage" | "Room<n>")` of a location path ending in a stage's `stage.dzs` or a room's `room.dzr`.
fn stage_of(path: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = path.split('@').collect();
    let n = parts.len();
    if n < 6 || !matches!(parts[n - 1], "room.dzr" | "stage.dzs") || parts[n - 2] != "BFRES" || parts[n - 4] != "SARC" || parts[n - 5] != "YAZ0" {
        return None;
    }
    let file = parts[n - 6].rsplit('/').next()?.strip_suffix(".szs")?;
    let (stage, part) = file.rsplit_once('_')?;
    let ok = part == "Stage" || part.strip_prefix("Room").is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()));
    (ok && !stage.is_empty()).then(|| (stage.to_string(), part.to_string()))
}

fn yaml_int(y: &Yaml) -> Option<usize> {
    match y {
        Yaml::Integer(i) => usize::try_from(*i).ok(),
        Yaml::String(s) | Yaml::Real(s) => {
            let s = s.trim();
            match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                Some(h) => usize::from_str_radix(h, 16).ok(),
                None => s.parse().ok(),
            }
        }
        _ => None,
    }
}

fn yaml_str(y: &Yaml) -> String {
    match y {
        Yaml::String(s) | Yaml::Real(s) => s.clone(),
        Yaml::Integer(i) => i.to_string(),
        _ => String::new(),
    }
}

fn is_ganons_tower(stage: &str) -> bool {
    stage.starts_with("Ganon") || stage.starts_with("Xboss")
}

/// What the location list and the game files give.
pub struct Places {
    pub places: Vec<Place>,
    pub stages: Stages,
    /// Locations that could not be placed (name and why).
    pub skipped: Vec<String>,
}

pub fn read_places(game: &mut Game, locations_yaml: &str) -> Result<Places> {
    let docs = YamlLoader::load_from_str(locations_yaml).context("parsing location_data.yaml")?;
    let list = docs.first().and_then(Yaml::as_vec).context("location_data.yaml is not a list")?;
    let mut tables: HashMap<String, Option<u8>> = HashMap::new();
    let mut table = |game: &mut Game, stage: &str| *tables.entry(stage.to_string()).or_insert_with(|| game.stage_dzs(stage).and_then(|d| formats::stage_table(&d)));

    let mut places = Vec::new();
    let mut skipped = Vec::new();
    for loc in list {
        let typ = loc["Type"].as_str().unwrap_or_default();
        if typ != "Chest" && typ != "SCOB" {
            continue;
        }
        let name = yaml_str(&loc["Names"]["English"]);
        let path = loc["Path"].as_str().unwrap_or_default();
        let off = loc["Offsets"].as_vec().and_then(|v| v.first()).and_then(yaml_int);
        let (Some((stage, part)), Some(off)) = (stage_of(path), off) else {
            skipped.push(format!("{name} (no stage file)"));
            continue;
        };
        let Some(actor) = game.open(path).and_then(|d| actor_at(&d, off, &["TRE", "ACT", "SCO"])) else {
            skipped.push(format!("{name} (no actor at {off:#x})"));
            continue;
        };
        let room: u8 = part.strip_prefix("Room").and_then(|r| r.parse().ok()).unwrap_or(0);
        let p = actor.params;
        let (kind, flag) = if typ == "Chest" {
            let (bit, func) = (p >> 7 & 0x1F, p & 0x7F);
            let t = if func == 7 || func == 8 { Some(1) } else if stage == "sea" { Some(0) } else { table(game, &stage) };
            let Some(t) = t else {
                skipped.push(format!("{name} (no save table for {stage})"));
                continue;
            };
            ("chest", format!("tbox:{t}:{bit}"))
        } else {
            let (k, no) = (p >> 28, p >> 20 & 0xFF);
            match k {
                0 if no >= 1 => ("treasure", format!("salvaged:{}", no - 1)),
                2..=4 => ("salvage", format!("ocean:{room}:{no}")),
                _ => {
                    skipped.push(format!("{name} (salvage kind {k})"));
                    continue;
                }
            }
        };
        let [x, y, z] = actor.pos.map(|v| f64::from(v).round());
        let square = if stage == "sea" {
            if room > 0 { room } else { sea_square(x, z) }
        } else {
            STAGE_SQUARES.iter().find(|s| s.0 == stage).map_or(0, |s| s.1)
        };
        let note = yaml_str(&loc["Tracker Data"]["Note"]).replace("<hr>", "").trim().to_string();
        places.push(Place {
            name,
            item: yaml_str(&loc["Original Item"]),
            note,
            kind,
            flag,
            square,
            pos: if stage == "sea" && kind != "chest" { [x, 0.0, z] } else { [x, y, z] },
            stage,
        });
    }

    // A place without a square takes the one its "Island - ..." prefix has elsewhere.
    let prefix = |n: &str| n.split_once(" - ").map(|p| p.0.to_string());
    let mut by_prefix: HashMap<String, BTreeMap<u8, usize>> = HashMap::new();
    for p in places.iter().filter(|p| p.square > 0) {
        if let Some(k) = prefix(&p.name) {
            *by_prefix.entry(k).or_default().entry(p.square).or_default() += 1;
        }
    }
    let most = |m: &BTreeMap<u8, usize>| m.iter().max_by_key(|(sq, n)| (**n, std::cmp::Reverse(**sq))).map(|(sq, _)| *sq);
    for p in places.iter_mut().filter(|p| p.square == 0) {
        p.square = prefix(&p.name).and_then(|k| by_prefix.get(&k)).and_then(most).unwrap_or(0);
    }

    // Every stage: its save table and its square (known, from its places, else from its exits).
    let mut stages = Stages::new();
    stages.insert("sea".into(), StageInfo { table: Some(0), ..StageInfo::default() });
    let mut all = BTreeSet::new();
    let stage_dir = game.root.join("content/Common/Stage");
    for e in std::fs::read_dir(&stage_dir).with_context(|| format!("reading {}", stage_dir.display()))?.flatten() {
        let f = e.file_name().to_string_lossy().into_owned();
        if let Some((stage, part)) = f.strip_suffix(".szs").and_then(|s| s.rsplit_once('_')) {
            let room = part.strip_prefix("Room").map(|r| (r.to_string(), !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit())));
            if part == "Stage" || room.as_ref().is_some_and(|r| r.1) {
                all.insert(stage.to_string());
            }
        }
    }
    let mut rooms: HashMap<String, Vec<String>> = HashMap::new();
    for e in std::fs::read_dir(&stage_dir)?.flatten() {
        let f = e.file_name().to_string_lossy().into_owned();
        if let Some((stage, part)) = f.strip_suffix(".szs").and_then(|s| s.rsplit_once('_'))
            && let Some(r) = part.strip_prefix("Room").filter(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
        {
            rooms.entry(stage.to_string()).or_default().push(r.to_string());
        }
    }
    let mut square_of: HashMap<String, u8> = STAGE_SQUARES.iter().map(|(s, q)| (s.to_string(), *q)).collect();
    // Ganon's Tower (its floors and boss rooms) lies under the Tower of the Gods; its exits also lead to the
    // Forsaken Fortress square, so following them is ambiguous.
    for st in all.iter().filter(|s| is_ganons_tower(s)) {
        square_of.entry(st.clone()).or_insert(26);
    }
    for p in places.iter().filter(|p| p.stage != "sea" && p.square > 0) {
        square_of.entry(p.stage.clone()).or_insert(p.square);
    }
    let mut exits: BTreeMap<String, BTreeSet<(String, i8)>> = BTreeMap::new();
    for st in all.iter().filter(|s| *s != "sea") {
        let mut out: BTreeSet<(String, i8)> = game.stage_dzs(st).map(|d| formats::exits(&d)).unwrap_or_default().into_iter().collect();
        for r in rooms.get(st).into_iter().flatten() {
            out.extend(game.room_dzr(st, r).map(|d| formats::exits(&d)).unwrap_or_default());
        }
        exits.insert(st.clone(), out);
    }
    for (st, ex) in &exits {
        if !square_of.contains_key(st)
            && let Some(sq) = ex.iter().filter(|(d, r)| d == "sea" && (1..=49).contains(r)).map(|(_, r)| *r as u8).min()
        {
            square_of.insert(st.clone(), sq);
        }
    }
    for _ in 0..8 {
        for (st, ex) in &exits {
            if !square_of.contains_key(st)
                && let Some(sq) = ex.iter().filter(|(d, _)| d != st).find_map(|(d, _)| square_of.get(d).copied())
            {
                square_of.insert(st.clone(), sq);
            }
        }
    }
    // A readable name: the most common "<Name> - ..." prefix of the stage's places.
    let mut names: HashMap<String, BTreeMap<String, usize>> = HashMap::new();
    for p in places.iter().filter(|p| p.stage != "sea") {
        if let Some(k) = prefix(&p.name) {
            *names.entry(p.stage.clone()).or_default().entry(k).or_default() += 1;
        }
    }
    let mut known: BTreeSet<String> = all.clone();
    known.extend(places.iter().map(|p| p.stage.clone()));
    known.extend(STAGE_SQUARES.iter().map(|s| s.0.to_string()));
    for st in known.into_iter().filter(|s| s != "sea") {
        let name = names
            .get(&st)
            .and_then(|m| m.iter().max_by_key(|(k, n)| (**n, std::cmp::Reverse((*k).clone()))).map(|(k, _)| k.clone()))
            .or_else(|| is_ganons_tower(&st).then(|| "Ganon's Tower".to_string()));
        stages.insert(st.clone(), StageInfo { table: table(game, &st), square: square_of.get(&st).copied().unwrap_or(0), name, scene: false });
    }
    for p in places.iter_mut().filter(|p| p.square == 0) {
        p.square = stages.get(&p.stage).map_or(0, |s| s.square);
    }
    Ok(Places { places, stages, skipped })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::tests::{actor, bfres_of, dz_of, sarc_of, yaz0_literal};

    #[test]
    fn stage_paths() {
        let p = "content/Common/Pack/szs_permanent1.pack@SARC@sea_Room1.szs@YAZ0@SARC@Room1.bfres@BFRES@room.dzr";
        assert_eq!(stage_of(p), Some(("sea".into(), "Room1".into())));
        let p = "content/Common/Stage/M_NewD2_Stage.szs@YAZ0@SARC@Stage.bfres@BFRES@stage.dzs";
        assert_eq!(stage_of(p), Some(("M_NewD2".into(), "Stage".into())));
        assert_eq!(stage_of("content/Common/Pack/first_szs_permanent.pack@SARC@sea_Stage.szs@YAZ0@SARC@Stage.bfres@BFRES@event_list.dat"), None);
        assert_eq!(stage_of("code/cking.rpx"), None);
    }

    /// A tiny game folder: a dungeon `Dun` (table 5, one chest, exit to sea room 13) and a sea room with a
    /// chest, a sunken treasure and a light ring.
    fn tiny_game(dir: &Path) {
        let stage_dir = dir.join("content/Common/Stage");
        std::fs::create_dir_all(&stage_dir).unwrap();
        let stag = ("STAG", 0x14, vec![{ let mut v = vec![0; 9]; v.push(5 << 1); v }]);
        let exit = ("SCLS", 0xC, vec![{ let mut v = b"sea\0\0\0\0\0".to_vec(); v.extend([0, 13, 0, 0]); v }]);
        let dun = dz_of(&[stag, exit]);
        let write = |name: &str, inner: &str, file: &str, dz: &[u8]| {
            let arc = sarc_of(&[(inner, &bfres_of(&[(file, dz)]))]);
            std::fs::write(stage_dir.join(name), yaz0_literal(&arc)).unwrap();
        };
        write("Dun_Stage.szs", "Stage.bfres", "stage.dzs", &dun);
        let room = dz_of(&[("TRES", 0x20, vec![actor("takara", 3 << 7 | 2, [10.0, 20.0, 30.0])])]);
        write("Dun_Room0.szs", "Room0.bfres", "room.dzr", &room);
        let sea = dz_of(&[
            ("TRES", 0x20, vec![actor("takara", 4 << 7, [1.4, 2.0, 3.0])]),
            ("SCOB", 0x24, vec![actor("Salvage", 25 << 20, [100.0, 9.0, 200.0]), actor("Salvage", 2 << 28 | 3 << 20, [5.0, 0.0, 6.0])]),
        ]);
        write("sea_Room11.szs", "Room11.bfres", "room.dzr", &sea);
    }

    const YAML: &str = r#"
- Names:
    English: Dungeon - Chest
  Original Item: Small Key
  Type: Chest
  Path: content/Common/Stage/Dun_Room0.szs@YAZ0@SARC@Room0.bfres@BFRES@room.dzr
  Offsets:
    - 0x10
- Names:
    English: Windfall Island - Chest
  Original Item: Red Rupee
  Type: Chest
  Path: content/Common/Stage/sea_Room11.szs@YAZ0@SARC@Room11.bfres@BFRES@room.dzr
  Offsets:
    - 0x28
  Tracker Data:
    Note: Behind the house.<hr>
- Names:
    English: Windfall Island - Sunken Treasure
  Original Item: Piece of Heart
  Type: SCOB
  Path: content/Common/Stage/sea_Room11.szs@YAZ0@SARC@Room11.bfres@BFRES@room.dzr
  Offsets:
    - 0x48
- Names:
    English: Windfall Island - Light Ring
  Original Item: Silver Rupee
  Type: SCOB
  Path: content/Common/Stage/sea_Room11.szs@YAZ0@SARC@Room11.bfres@BFRES@room.dzr
  Offsets:
    - 0x6C
- Names:
    English: Mailbox - Letter
  Type: RPX
  Offsets:
    - 0x10031584
- Names:
    English: Missing - Chest
  Type: Chest
  Path: content/Common/Stage/Nope_Room0.szs@YAZ0@SARC@Room0.bfres@BFRES@room.dzr
  Offsets: [0x10]
"#;

    #[test]
    fn places_from_a_tiny_game() {
        let dir = tempfile::tempdir().unwrap();
        tiny_game(dir.path());
        let mut game = Game::new(dir.path());
        let got = read_places(&mut game, YAML).unwrap();
        let p: Vec<_> = got.places.iter().map(|p| (p.name.as_str(), p.kind, p.flag.as_str(), p.square, p.stage.as_str(), p.pos)).collect();
        assert_eq!(p, [
            ("Dungeon - Chest", "chest", "tbox:5:3", 13, "Dun", [10.0, 20.0, 30.0]),
            ("Windfall Island - Chest", "chest", "tbox:0:4", 11, "sea", [1.0, 2.0, 3.0]),
            ("Windfall Island - Sunken Treasure", "treasure", "salvaged:24", 11, "sea", [100.0, 0.0, 200.0]),
            ("Windfall Island - Light Ring", "salvage", "ocean:11:3", 11, "sea", [5.0, 0.0, 6.0]),
        ]);
        assert_eq!(got.places[1].note, "Behind the house.");
        assert_eq!(got.skipped.len(), 1, "{:?}", got.skipped);
        let dun = &got.stages["Dun"];
        assert_eq!((dun.table, dun.square, dun.name.as_deref()), (Some(5), 13, Some("Dungeon")));
        assert_eq!(got.stages["sea"].table, Some(0));
    }
}

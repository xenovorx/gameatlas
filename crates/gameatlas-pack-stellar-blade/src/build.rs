//! The Map Pack from the player's own tables, levels and texts.
//!
//! Pack coordinates are metres `[UE_Y, UE_Z, UE_X] / 100` with `north = "+z"`, so map right is
//! Unreal +Y and map up is Unreal +X.

use crate::art;
use crate::datatable::{TABLES, read_datatable, read_string_table};
use crate::iostore::Store;
use crate::levels::{self, Levels, Placement, Volume};
use crate::locres;
use crate::pak::Pak;
use crate::usmap::Usmap;
use crate::zen::Package;
use anyhow::{Context, Result, bail};
use gameatlas_protocol::{CategoryDef, LayerDef, MarkerDef, North, PackManifest, SceneDef};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const GAME_ID: &str = "stellar-blade";
const DATA: &str = "SB/Content/Local/Data";
/// Stands in for "no limit" in a floor's height range (metres).
const FAR: f64 = 100_000.0;

/// Marker categories in display order: id, name, colour.
const CATEGORIES: &[(&str, &str, &str)] = &[
    ("camp", "Camps", "#4fc3f7"),
    ("can", "Cans", "#ffca28"),
    ("nier_can", "NieR cans", "#d7ccc8"),
    ("supply", "Supply boxes", "#66bb6a"),
    ("passcode", "Passcode boxes", "#ab47bc"),
    ("records", "Records", "#e0e0e0"),
    ("corpse", "Corpses", "#8d6e63"),
    ("body_core", "Body cores", "#ef5350"),
    ("beta_core", "Beta cores", "#ec407a"),
    ("pickup", "Items", "#ffa726"),
    ("material", "Materials", "#90a4ae"),
    ("vending", "Vending machines", "#26a69a"),
];

/// Category and marker name for a world object's type (`ZoneEnvSpawnTable` column `EnvAlias`).
/// Cans are made from `CanTable` and camps from `TargetCamp`, not from here.
pub fn env_category(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "Env_SupplyBox_Can01" => return None,
        k if k.starts_with("Env_SupplyBox") && k.contains("Passcode") => ("passcode", "Passcode box"),
        k if k.starts_with("Env_SupplyBox") => ("supply", "Supply box"),
        "Env_RecordsObject" => ("records", "Record"),
        "Env_Corpse_SP" | "Env_Corpse_CallPuzzle" | "Env_Corpse_Passcode_Hint" => ("corpse", "Corpse"),
        "Env_AngelRemains_BodyCore" => ("body_core", "Body core"),
        "Env_AngelRemains_BetaCore" => ("beta_core", "Beta core"),
        k if k.starts_with("Env_Camp_") && k.contains("VendingMachine") => ("vending", "Vending machine"),
        _ => return None,
    })
}

/// `[UE_Y, UE_Z, UE_X] / 100`, rounded to centimetres.
pub fn pack_coords(ue: [f64; 3]) -> [f64; 3] {
    [ue[1], ue[2], ue[0]].map(|v| v.round() / 100.0)
}

/// The persistent level (the telemetry's world name) a level file belongs to. `persistent` holds
/// the names of the levels that are worlds of their own.
pub fn world_of<'a>(level: &str, persistent: &'a HashSet<String>) -> Option<&'a str> {
    let rest = level.strip_prefix("Art/BG/WorldMap/")?;
    let stem = rest.rsplit('/').next()?.trim_end_matches(".umap");
    if let Some(name) = persistent.get(stem) {
        return Some(name);
    }
    let folder = rest.strip_prefix("SubLevel/").unwrap_or(rest).split('/').next()?;
    persistent.get(folder).or_else(|| persistent.get(&format!("{folder}_P"))).map(String::as_str)
}

/// Level files that are worlds: `Level_P/*`, `Dungeon_P/*` and `<X>/<X>.umap`.
pub fn persistent_levels(paths: &[String]) -> HashSet<String> {
    paths
        .iter()
        .filter_map(|p| {
            let rest = p.strip_prefix("Art/BG/WorldMap/")?.strip_suffix(".umap")?;
            let (folder, name) = rest.split_once('/')?;
            (!name.contains('/') && (matches!(folder, "Level_P" | "Dungeon_P") || folder == name)).then(|| name.to_string())
        })
        .collect()
}

fn text<'a>(row: &'a Value, field: &str) -> Option<&'a str> {
    row.get(field)?.as_str().filter(|s| !s.is_empty() && *s != "None")
}

struct Tables(HashMap<&'static str, Map<String, Value>>);

impl Tables {
    fn load(store: &mut Store, usmap: &Usmap) -> Result<Tables> {
        let mut out = HashMap::new();
        for &(name, row_struct) in TABLES {
            let pkg = Package::parse(store.read(&format!("{DATA}/{name}.uasset"))?)?;
            out.insert(name, read_datatable(&pkg, usmap, row_struct).with_context(|| name.to_string())?);
        }
        Ok(Tables(out))
    }

    fn get(&self, name: &str) -> &Map<String, Value> {
        &self.0[name]
    }

    /// The zone of a spawn alias (world object or pickup).
    fn zone(&self, alias: &str) -> Option<&str> {
        match self.get("ZoneEnvSpawnTable").get(alias) {
            Some(row) => row.get("ZoneList")?.get(0)?.as_str(),
            None => text(self.get("EventItemTable").get(alias)?, "Zone"),
        }
    }

    fn world_alias(&self, alias: &str) -> Option<&str> {
        text(self.get("ZoneTable").get(self.zone(alias)?)?, "WorldAlias")
    }
}

/// The game's texts in one language, from the `.locres` in the classic `.pak`.
fn load_texts(paks: &Path, lang: &str) -> Result<HashMap<String, String>> {
    let file = format!("SB/Content/Localization/Game/{lang}/Game.locres");
    let mut names: Vec<PathBuf> = std::fs::read_dir(paks)?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "pak")).collect();
    names.sort();
    let mut errors = Vec::new();
    for path in names {
        match Pak::open(&path) {
            Ok(pak) if pak.contains(&file) => return locres::parse(&pak.read(&file)?),
            Ok(_) => {}
            Err(e) => errors.push(format!("{}: {e:#}", path.display())),
        }
    }
    bail!("no {file} in the .pak files {}", errors.join("; "))
}

/// Where everything is: spawn points first, then Blueprint actors (unshared before shared).
struct Positions<'a> {
    by_alias: HashMap<&'a str, Vec<&'a Placement>>,
    persistent: HashSet<String>,
    /// Zone `WorldAlias` → the world its objects are mostly placed in.
    alias_worlds: HashMap<String, String>,
}

impl<'a> Positions<'a> {
    fn new(levels: &'a Levels, tables: &Tables) -> Self {
        let persistent = persistent_levels(&levels.level_paths);
        let mut actors: Vec<&Placement> = levels.actors.iter().collect();
        actors.sort_by(|a, b| (a.shared, &a.level).cmp(&(b.shared, &b.level)));
        let mut by_alias: HashMap<&str, Vec<&Placement>> = HashMap::new();
        for p in levels.spawn_points.iter().chain(actors) {
            if world_of(&p.level, &persistent).is_some() {
                by_alias.entry(&p.alias).or_default().push(p);
            }
        }
        let mut votes: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
        for (alias, places) in &by_alias {
            if let (Some(wa), Some(world)) = (tables.world_alias(alias), world_of(&places[0].level, &persistent)) {
                *votes.entry(wa).or_default().entry(world).or_default() += 1;
            }
        }
        let mut alias_worlds: HashMap<String, String> = votes
            .into_iter()
            .filter_map(|(wa, v)| Some((wa.to_string(), v.into_iter().max_by_key(|&(_, n)| n)?.0.to_string())))
            .collect();
        // A map volume says outright which world its map belongs to.
        for v in &levels.volumes {
            let wa = tables.get("WorldMapTable").get(&v.map_alias).and_then(|r| text(r, "WorldAlias"));
            if let (Some(wa), Some(world)) = (wa, world_of(&v.level, &persistent)) {
                alias_worlds.insert(wa.to_string(), world.to_string());
            }
        }
        Positions { by_alias, persistent, alias_worlds }
    }

    /// World and Unreal position of an alias. The zone decides the world; a zone without one
    /// leaves it to the level that places the object.
    fn find(&self, tables: &Tables, alias: &str) -> Option<(&str, [f64; 3])> {
        let places = self.by_alias.get(alias)?;
        let zone_world = tables.world_alias(alias).and_then(|wa| self.alias_worlds.get(wa));
        let place = places
            .iter()
            .find(|p| zone_world.is_some_and(|w| world_of(&p.level, &self.persistent) == Some(w)))
            .unwrap_or(&places[0]);
        let world = match zone_world {
            Some(w) => w,
            None => world_of(&place.level, &self.persistent)?,
        };
        Some((world, place.location))
    }
}

/// One map of a world: a floor when the world has several.
struct Floor {
    map_alias: String,
    floor_id: Option<String>,
    y_range: Option<[f64; 2]>,
    world_bounds: [[f64; 2]; 2],
}

/// The map's rectangle: picture up = Unreal +X, right = +Y, centred on the volume; the volume's
/// 200-unit cube spans `InitiaImageSize` pixels of which the 2048 px picture is the middle.
pub fn map_bounds(v: &Volume, image_size: f64) -> [[f64; 2]; 2] {
    let half = |scale: f64| scale * 100.0 * 2048.0 / image_size;
    let (x, y) = (v.location[0], v.location[1]);
    let (hx, hy) = (half(v.scale[0]), half(v.scale[1]));
    [[y - hy, x - hx], [y + hy, x + hx]].map(|c| c.map(|v| v.round() / 100.0))
}

/// World → its maps, highest first. Two maps of one world are floors, split at the top of the
/// lower volume.
fn floors(levels: &Levels, tables: &Tables, persistent: &HashSet<String>) -> Result<BTreeMap<String, Vec<Floor>>> {
    let mut worlds: BTreeMap<String, Vec<(&Volume, f64)>> = BTreeMap::new();
    for v in &levels.volumes {
        let row = tables.get("WorldMapTable").get(&v.map_alias).with_context(|| format!("map volume {} is not in WorldMapTable", v.map_alias))?;
        let size = row.get("InitiaImageSize").and_then(Value::as_f64).filter(|s| *s > 0.0).context("no InitiaImageSize")?;
        let Some(world) = world_of(&v.level, persistent) else { continue };
        worlds.entry(world.to_string()).or_default().push((v, size));
    }
    Ok(worlds
        .into_iter()
        .map(|(world, mut maps)| {
            maps.sort_by(|a, b| b.0.location[2].total_cmp(&a.0.location[2]));
            // The volume is a cube of half-size 100 units, scaled.
            let top = |v: &Volume| (v.location[2] + v.scale[2] * 100.0).round() / 100.0;
            let several = maps.len() > 1;
            let floors = maps
                .iter()
                .enumerate()
                .map(|(i, &(v, size))| Floor {
                    map_alias: v.map_alias.clone(),
                    floor_id: several.then(|| v.map_alias.rsplit('_').next().unwrap_or(&v.map_alias).to_lowercase()),
                    y_range: several.then(|| {
                        let low = maps.get(i + 1).map_or(-FAR, |next| top(next.0));
                        let high = if i == 0 { FAR } else { top(v) };
                        [low, high]
                    }),
                    world_bounds: map_bounds(v, size),
                })
                .collect();
            (world, floors)
        })
        .collect())
}

fn floor_at(floors: Option<&Vec<Floor>>, height: f64) -> Option<String> {
    floors?.iter().find(|f| f.y_range.is_some_and(|[lo, hi]| height >= lo && height < hi))?.floor_id.clone()
}

/// What the save watcher needs beyond the markers' flags.
#[derive(Debug, Default)]
pub struct SaveRules {
    /// Spawn alias of an `env:` marker → its type (the done rule depends on it).
    pub env: BTreeMap<String, String>,
    /// Camp member alias → (camp, type). The save doesn't store which camp an object is in.
    pub camp: BTreeMap<String, (String, String)>,
}

impl SaveRules {
    pub fn to_toml(&self) -> String {
        // A JSON string is also a valid TOML basic string.
        let q = |s: &str| Value::from(s).to_string();
        let mut out = String::from("# Generated by gameatlas-pack-stellar-blade.\n\n# env:<alias> markers: spawn alias = type\n[env]\n");
        for (alias, kind) in &self.env {
            out += &format!("{} = {}\n", q(alias), q(kind));
        }
        out += "\n# camp:<camp> markers: a camp is done when one of its members says so\n[camp]\n";
        for (alias, (camp, kind)) in &self.camp {
            out += &format!("{} = {{ camp = {}, type = {} }}\n", q(alias), q(camp), q(kind));
        }
        out
    }
}

struct Content {
    markers: Vec<MarkerDef>,
    /// Textures of the markers' own icons.
    icons: BTreeSet<String>,
    rules: SaveRules,
    /// Things the tables list for a real world that no level places, by category.
    unplaced: BTreeMap<&'static str, usize>,
}

struct Builder<'a> {
    tables: &'a Tables,
    positions: Positions<'a>,
    floors: BTreeMap<String, Vec<Floor>>,
    texts: HashMap<String, String>,
    out: Content,
}

impl Builder<'_> {
    fn name(&self, key: Option<&str>) -> Option<String> {
        let t = self.texts.get(key?)?.trim();
        (!t.is_empty()).then(|| t.to_string())
    }

    fn marker(&mut self, id: String, category: &str, name: String, note: &str, at: (&str, [f64; 3]), flag: bool) {
        let coords = pack_coords(at.1);
        self.out.markers.push(MarkerDef {
            scene_id: at.0.to_string(),
            floor_id: floor_at(self.floors.get(at.0), coords[1]),
            category: category.to_string(),
            name,
            coords,
            flag: flag.then(|| id.clone()),
            spoiler: false,
            note: Some(note.to_string()),
            when: BTreeMap::new(),
            icon: None,
            icon_rotate: None,
            id,
        });
    }

    /// Give the marker just added its own icon.
    fn set_icon(&mut self, texture: Option<&str>) {
        if let (Some(m), Some(t)) = (self.out.markers.last_mut(), texture) {
            m.icon = Some(icon_path(t));
            self.out.icons.insert(t.to_string());
        }
    }

    /// Whether an alias belongs to a world the game really has (test zones don't).
    fn real_zone(&self, alias: &str) -> bool {
        self.tables.world_alias(alias).is_some_and(|wa| self.positions.alias_worlds.contains_key(wa))
    }

    fn place(&mut self, category: &'static str, alias: &str) -> Option<(String, [f64; 3])> {
        let found = self.positions.find(self.tables, alias).map(|(w, p)| (w.to_string(), p));
        if found.is_none() && self.real_zone(alias) {
            *self.out.unplaced.entry(category).or_default() += 1;
        }
        found
    }

    fn world_objects(&mut self) {
        let tables = self.tables;
        for (alias, row) in tables.get("ZoneEnvSpawnTable") {
            let Some(kind) = text(row, "EnvAlias") else { continue };
            let Some((category, name)) = env_category(kind) else { continue };
            let Some((world, ue)) = self.place(category, alias) else { continue };
            // Vending machines are never "done".
            if category == "vending" {
                self.marker(format!("vending:{alias}"), category, name.into(), alias, (&world, ue), false);
            } else {
                self.out.rules.env.insert(alias.clone(), kind.to_string());
                self.marker(format!("env:{alias}"), category, name.into(), alias, (&world, ue), true);
            }
        }
    }

    fn pickups(&mut self) {
        let tables = self.tables;
        let (events, spawns, items) = (tables.get("EventItemTable"), tables.get("ItemSpawnTable"), tables.get("ItemTable"));
        let aliases: BTreeSet<&String> = events.keys().chain(spawns.keys()).collect();
        for alias in aliases {
            let (item, count) = match spawns.get(alias) {
                Some(r) => (text(r, "ItemAlias"), r.get("ItemCount")),
                None => (text(&events[alias], "SpawnItemAlias"), events[alias].get("SpawnItemCount")),
            };
            let row = item.and_then(|i| items.get(i));
            let kind = row.and_then(|r| text(r, "Category"));
            // A can lying in the world is already its `can:` marker.
            if kind == Some("ESBItemCategory_Can") {
                continue;
            }
            let category = if kind == Some("ESBItemCategory_Material") { "material" } else { "pickup" };
            let Some((world, ue)) = self.place(category, alias) else { continue };
            let mut name = self.name(row.and_then(|r| text(r, "Name"))).or_else(|| item.map(readable)).unwrap_or_else(|| "Item".into());
            if let Some(n) = count.and_then(Value::as_u64).filter(|&n| n > 1) {
                name += &format!(" ×{n}");
            }
            self.marker(format!("item:{alias}"), category, name, alias, (&world, ue), true);
            self.set_icon(row.and_then(|r| text(r, "Asset2D")).and_then(item_icon));
        }
    }

    /// One marker per `CanTable` row. A shelf can sits at the spawn that detects or gives it, else at the pickup
    /// that drops it: some cans have only a "tracking" spawn (`캔 003 추적용 Env`) that no level places, and their
    /// real place is an `EventItemTable` row (8 of 49, 2026-12-04). `Can_Nier_N` rows give `Money_Nier` (the NieR
    /// collaboration), not a shelf can, so they are their own category; the save rule for them is not known yet,
    /// so they are ticked by hand.
    fn cans(&mut self) {
        let tables = self.tables;
        let mut drops: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (table, column) in [("EventItemTable", "SpawnItemAlias"), ("ItemSpawnTable", "ItemAlias")] {
            for (alias, row) in tables.get(table) {
                if let Some(item) = text(row, column) {
                    drops.entry(item).or_default().push(alias);
                }
            }
        }
        for (can, row) in tables.get("CanTable") {
            let shelf = text(row, "ItemAlias") == Some(can.as_str());
            let category = if shelf { "can" } else { "nier_can" };
            let mut spawns: Vec<&str> =
                [text(row, "DetectEnvSpawnAlias"), text(row, "AcquireEnvSpawnAlias")].into_iter().flatten().collect();
            if shelf {
                spawns.extend(drops.get(can.as_str()).into_iter().flatten());
            }
            let found = spawns.iter().find_map(|a| Some((*a, self.positions.find(tables, a).map(|(w, p)| (w.to_string(), p))?)));
            let Some((alias, (world, ue))) = found else {
                if spawns.iter().any(|a| self.real_zone(a)) {
                    *self.out.unplaced.entry(category).or_default() += 1;
                }
                continue;
            };
            let name = match self.name(text(row, "StringKeyTitle")) {
                Some(n) => n,
                None if !shelf => format!("NieR can {}", can.rsplit('_').next().unwrap_or(can)),
                None => readable(can),
            };
            self.marker(format!("{category}:{can}"), category, name, alias, (&world, ue), shelf);
        }
    }

    fn camps(&mut self) {
        let tables = self.tables;
        let mut camps: BTreeMap<&str, Vec<(&String, &str)>> = BTreeMap::new();
        for (alias, row) in tables.get("ZoneEnvSpawnTable") {
            if let (Some(camp), Some(kind)) = (text(row, "TargetCamp"), text(row, "EnvAlias")) {
                camps.entry(camp).or_default().push((alias, kind));
            }
        }
        for (camp, mut members) in camps {
            let Some(row) = tables.get("ZoneCampTable").get(camp) else { continue };
            // Save volumes are autosave triggers, not places. Tetrapod camps have no done state.
            let done = match text(row, "CampType") {
                Some("ESBZoneCampType_FullCamp" | "ESBZoneCampType_SimplyCamp" | "ESBZoneCampType_PhoneBooth") => true,
                Some("ESBZoneCampType_Tetrapod") => false,
                _ => continue,
            };
            // The marker sits on the chair, else the teleport machine, else any camp object.
            members.sort_by_key(|(a, k)| (*k != "Env_Camp_Chair", !k.contains("TeleportMachine"), !k.starts_with("Env_Camp_"), a.as_str()));
            let found = members.iter().find_map(|(a, _)| Some((a.as_str(), self.positions.find(tables, a).map(|(w, p)| (w.to_string(), p))?)));
            let Some((alias, (world, ue))) = found else {
                if members.iter().any(|(a, _)| self.real_zone(a)) {
                    *self.out.unplaced.entry("camp").or_default() += 1;
                }
                continue;
            };
            let name = self.name(text(row, "CampName")).unwrap_or_else(|| readable(camp));
            self.marker(format!("camp:{camp}"), "camp", name, alias, (&world, ue), done);
            self.set_icon(text(row, "CampType").and_then(camp_icon));
            if done {
                for (a, kind) in members.iter().filter(|(_, k)| k.starts_with("Env_Camp_")) {
                    self.out.rules.camp.insert((*a).clone(), (camp.to_string(), kind.to_string()));
                }
            }
        }
    }

    /// A world's name: the region its camps are in, as the game shows it.
    fn scene_name(&self, world: &str) -> String {
        let camps = self.tables.get("ZoneCampTable");
        let mut votes: BTreeMap<String, usize> = BTreeMap::new();
        for (alias, row) in self.tables.get("ZoneEnvSpawnTable") {
            let Some(camp) = text(row, "TargetCamp").and_then(|c| camps.get(c)) else { continue };
            if self.positions.find(self.tables, alias).is_some_and(|(w, _)| w == world)
                && let Some(name) = self.name(text(camp, "RegionName"))
            {
                *votes.entry(name).or_default() += 1;
            }
        }
        votes.into_iter().max_by_key(|&(_, n)| n).map_or_else(|| readable(world.trim_end_matches("_P")), |(n, _)| n)
    }
}

/// `WLA10_Camp_06` → `WLA10 Camp 06`: the fallback when the game has no text.
fn readable(alias: &str) -> String {
    alias.replace('_', " ")
}

/// Each category's icon, as a texture under `Art/UI/Texture/`. Pickups and materials normally carry
/// their item's own picture; these are what they show without one.
const CATEGORY_ICONS: &[(&str, &str)] = &[
    ("camp", "Map/Icon_Map_SimplyCamp"),
    ("can", "Item/Icon_Item_Can"),
    ("nier_can", "Item/Icon_Item_Can"),
    ("supply", "Map/Pin/Icon_Pin_Box"),
    ("passcode", "Map/Pin/Icon_Pin_Puzzle"),
    ("records", "Album/Icons/Icon_Book"),
    ("corpse", "Map/Pin/Icon_Pin_Monster"),
    ("body_core", "Item/BodyCore"),
    ("beta_core", "Item/betacore"),
    ("pickup", "Map/Pin/Icon_Pin_Check"),
    ("material", "Item/Material/NanoMaterial_Low"),
    ("vending", "Map/Icon_Map_Shop"),
];

/// An item's picture (`ItemTable` column `Asset2D`, e.g. `Texture2D'/Game/Art/UI/Texture/Item/X.X'`)
/// as a texture under `Art/UI/Texture/`.
pub fn item_icon(asset: &str) -> Option<&str> {
    let (_, rest) = asset.split_once("/Game/Art/UI/Texture/")?;
    let name = rest.split(['.', '\'']).next()?;
    (!name.is_empty()).then_some(name)
}

/// A camp marker's own icon, by `ZoneCampTable` column `CampType`.
fn camp_icon(camp_type: &str) -> Option<&'static str> {
    Some(match camp_type {
        "ESBZoneCampType_FullCamp" => "Map/Icon_Map_FullCamp",
        "ESBZoneCampType_SimplyCamp" => "Map/Icon_Map_SimplyCamp",
        "ESBZoneCampType_PhoneBooth" => "Map/Icon_Map_PhoneBooth",
        "ESBZoneCampType_Tetrapod" => "Map/Icon_Map_Tetrapod",
        _ => return None,
    })
}

/// Pack path of a map icon texture.
fn icon_path(name: &str) -> String {
    format!("icons/{}.png", name.rsplit('/').next().unwrap_or(name))
}

/// Write the icons the pack uses. A missing one is a warning, and its markers get the category's.
fn write_icons(store: &mut Store, usmap: &Usmap, out: &Path, names: &BTreeSet<&str>, warnings: &mut Vec<String>) -> Result<HashSet<String>> {
    std::fs::create_dir_all(out.join("icons"))?;
    let mut written = HashSet::new();
    for name in names {
        let path = icon_path(name);
        match art::write_icon(store, usmap, name, &out.join(&path)) {
            Ok(()) => {
                written.insert(path);
            }
            Err(e) => warnings.push(format!("icon {name}: {e:#}")),
        }
    }
    Ok(written)
}

const README: &str = "GameAtlas map pack for Stellar Blade\n\n\
Built on this computer from your own copy of the game. It holds game data: do not redistribute it.\n\
Build it again after a game update.\n";

#[derive(Debug)]
pub struct Options {
    pub paks: PathBuf,
    pub usmap: PathBuf,
    pub out: PathBuf,
    pub lang: String,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub scenes: usize,
    pub layers: usize,
    pub markers: usize,
    pub by_category: BTreeMap<String, usize>,
    pub unplaced: BTreeMap<&'static str, usize>,
    pub warnings: Vec<String>,
}

/// A warning when the type map was dumped before the game's last update.
fn stale_usmap(paks: &Path, usmap: &Path) -> Option<String> {
    // .../steamapps/common/StellarBlade/SB/Content/Paks
    let paks = paks.canonicalize().ok()?;
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let exe = paks.ancestors().nth(2)?.join("Binaries/Win64/SB-Win64-Shipping.exe");
    let updated = modified(&exe).or_else(|| {
        let manifest = std::fs::read_to_string(paks.ancestors().nth(5)?.join("appmanifest_3489700.acf")).ok()?;
        let line = manifest.lines().find(|l| l.contains("\"LastUpdated\""))?;
        let secs: u64 = line.split('"').nth(3)?.parse().ok()?;
        Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
    })?;
    (modified(usmap)? < updated).then(|| format!("{} is older than the game. {REFRESH}", usmap.display()))
}

pub const REFRESH: &str = "To refresh the type map: create an empty gameatlas-dump-usmap.flag next to SB-Win64-Shipping.exe, \
start the game (GameAtlasTelemetry mod), then build again with the new ue4ss/Mappings.usmap.";

fn write(path: &Path, data: impl AsRef<[u8]>) -> Result<()> {
    std::fs::write(path, data).with_context(|| format!("writing {}", path.display()))
}

pub fn build(opt: &Options) -> Result<Summary> {
    let mut summary = Summary::default();
    summary.warnings.extend(stale_usmap(&opt.paks, &opt.usmap));
    let usmap = Usmap::parse(&std::fs::read(&opt.usmap).with_context(|| format!("reading {}", opt.usmap.display()))?)?;
    let mut store = Store::open(&opt.paks)?;
    let tables = Tables::load(&mut store, &usmap).with_context(|| format!("reading the data tables. {REFRESH}"))?;
    let keys: HashSet<String> = ["ZoneEnvSpawnTable", "ItemSpawnTable", "EventItemTable"]
        .iter()
        .flat_map(|t| tables.get(t).keys().cloned())
        .collect();
    let levels = levels::scan(&mut store, &usmap, &keys)?;
    if !levels.failed.is_empty() {
        summary.warnings.push(format!("{} level exports skipped, first: {}", levels.failed.len(), levels.failed[0]));
        if levels.failed.iter().any(|f| f.contains(".usmap")) {
            summary.warnings.push(REFRESH.into());
        }
    }
    if levels.volumes.is_empty() || levels.spawn_points.is_empty() {
        bail!("no map volumes or spawn points found in the levels. {REFRESH}");
    }

    // Readable names. Without them the markers show the game's internal aliases.
    let texts = match load_texts(&opt.paks, &opt.lang) {
        Ok(t) => t,
        Err(e) => {
            summary.warnings.push(format!("no \"{}\" texts, using internal names: {e:#}", opt.lang));
            // The StringTable assets hold the Korean source: only use them when asked for it.
            let mut t = HashMap::new();
            if opt.lang == "ko" {
                let paths: Vec<String> = store.paths().iter().filter(|p| p.contains("Local/Localize/") && p.contains("StringTable")).map(|p| p.to_string()).collect();
                for p in paths {
                    t.extend(read_string_table(&Package::parse(store.read(&p)?)?, &usmap)?);
                }
            }
            t
        }
    };

    let positions = Positions::new(&levels, &tables);
    let floors = floors(&levels, &tables, &positions.persistent)?;
    let content = Content { markers: Vec::new(), icons: BTreeSet::new(), rules: SaveRules::default(), unplaced: BTreeMap::new() };
    let mut b = Builder { tables: &tables, positions, floors, texts, out: content };
    b.camps();
    b.cans();
    b.world_objects();
    b.pickups();

    std::fs::create_dir_all(opt.out.join("maps"))?;
    let worlds: BTreeSet<&str> =
        b.out.markers.iter().map(|m| m.scene_id.as_str()).chain(b.floors.keys().map(String::as_str)).collect();
    let mut scenes = Vec::new();
    for world in worlds {
        let name = b.scene_name(world);
        let mut layers = Vec::new();
        for f in b.floors.get(world).into_iter().flatten() {
            let id = f.map_alias.to_lowercase();
            let floor_name = f.floor_id.as_deref().map(|f| f[..1].to_uppercase() + &f[1..]);
            let image = format!("maps/{id}.png");
            art::write_map(&mut store, &usmap, &f.map_alias, &opt.out.join(&image))?;
            // The blank placeholder an earlier build left behind.
            let _ = std::fs::remove_file(opt.out.join(format!("maps/{id}.svg")));
            layers.push(LayerDef {
                id,
                floor_id: f.floor_id.clone(),
                name: floor_name,
                image,
                world_bounds: f.world_bounds,
                y_range: f.y_range,
                when: BTreeMap::new(),
                overlays: Vec::new(),
            });
        }
        summary.layers += layers.len();
        scenes.push(SceneDef { id: world.to_string(), name, layers });
    }
    for m in &b.out.markers {
        *summary.by_category.entry(m.category.clone()).or_default() += 1;
    }
    let category_icon = |id: &str| CATEGORY_ICONS.iter().find(|(c, _)| *c == id).map(|&(_, i)| i);
    let names: BTreeSet<&str> = summary
        .by_category
        .keys()
        .filter_map(|c| category_icon(c))
        .chain(b.out.icons.iter().map(String::as_str))
        .collect();
    let written = write_icons(&mut store, &usmap, &opt.out, &names, &mut summary.warnings)?;
    for m in &mut b.out.markers {
        m.icon = m.icon.take().filter(|i| written.contains(i));
    }
    let categories = CATEGORIES
        .iter()
        .filter(|c| summary.by_category.contains_key(c.0))
        .map(|&(id, name, color)| CategoryDef {
            id: id.into(),
            name: name.into(),
            color: Some(color.into()),
            icon: category_icon(id).map(icon_path).filter(|i| written.contains(i)),
            icon_done: None,
            place: false,
        })
        .collect();
    summary.scenes = scenes.len();
    summary.markers = b.out.markers.len();
    summary.unplaced = std::mem::take(&mut b.out.unplaced);

    let manifest = PackManifest {
        id: GAME_ID.into(),
        name: "Stellar Blade".into(),
        game_id: GAME_ID.into(),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        north: North::PosZ,
        categories,
        scenes,
        markers: Some("markers.json".into()),
        player_name: Some("Eve".into()),
        fit_zoom_offset: 0.0,
    };
    write(&opt.out.join("markers.json"), serde_json::to_vec(&b.out.markers)?)?;
    write(&opt.out.join("save_rules.toml"), b.out.rules.to_toml())?;
    write(&opt.out.join("README.txt"), README)?;
    // Last, so a half-written pack isn't picked up on a first build.
    write(&opt.out.join("manifest.json"), serde_json::to_vec_pretty(&json!(manifest))?)?;
    Ok(summary)
}

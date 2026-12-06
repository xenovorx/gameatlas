//! Build the pack: `manifest.json`, `markers.json`, `map.png`, `rooms.json` (for the collector) and
//! `save_rules.toml`, from the game's Addressables folder. The game files are only read.

use crate::bundles::{self, Bundles};
use crate::icons;
use crate::items::{self, CATEGORIES};
use crate::level::{self, Level};
use crate::map::{self, GameMap};
use anyhow::{Context, Result};
use gameatlas_protocol::{CategoryDef, LayerDef, MarkerDef, North, PackManifest, SceneDef};
use gameatlas_unity::Assets;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const PACK_ID: &str = "silksong";
pub const MAP_SCENE: &str = "pharloom";
const MONOSCRIPTS: &str = "CAB-283454ff0b75a987406e2e403b4dec2b";

pub struct Options {
    /// The game folder, its `Hollow Knight Silksong_Data` folder, or the Addressables folder itself.
    pub game: PathBuf,
    pub out: PathBuf,
    /// Picture pixels per map unit (the map sprites are drawn at 100).
    pub px: f64,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub markers: usize,
    pub by_category: BTreeMap<String, usize>,
    /// Scenes with collectibles that are not on the map and could not be placed through a door.
    pub unplaced: BTreeMap<String, usize>,
    pub by_door: usize,
    pub rooms: usize,
    pub scenes: usize,
    pub picture: [u32; 2],
    /// Game pictures written to `icons/`.
    pub icons: usize,
    pub warnings: Vec<String>,
}

/// `rooms.json`, read by `gameatlas_core::team_cherry::Rooms`.
#[derive(Debug, Serialize)]
pub struct RoomsFile {
    pub scene_id: String,
    pub rooms: BTreeMap<String, RoomGeom>,
    pub fallback: BTreeMap<String, [f64; 2]>,
    pub spots: BTreeMap<String, BTreeMap<String, [f64; 2]>>,
}

#[derive(Debug, Serialize)]
pub struct RoomGeom {
    pub center: [f64; 2],
    pub size: [f64; 2],
    pub tilemap: [u32; 2],
    pub area: String,
}

fn round(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

/// The MonoScripts bundle (script class names), by the inner file every Silksong bundle refers to.
fn monoscripts(b: &Bundles) -> Result<PathBuf> {
    b.bundle_of(MONOSCRIPTS)
        .map(Path::to_path_buf)
        .or_else(|| std::fs::read_dir(&b.aa).ok()?.flatten().map(|e| e.path()).find(|p| p.to_string_lossy().ends_with("_monoscripts.bundle")))
        .context("no MonoScripts bundle (…_monoscripts.bundle)")
}

/// Read every scene bundle, a few at a time.
fn scan_levels(b: &Bundles, mono: &[u8]) -> Result<Vec<Level>> {
    let todo: Vec<&PathBuf> = b.scenes.values().collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(path) = todo.get(i) else { break };
                    let r = level::scan(path, mono).with_context(|| format!("{}", path.display()));
                    results.lock().unwrap().push((i, r));
                }
            });
        }
    });
    let mut out = results.into_inner().unwrap();
    out.sort_by_key(|r| r.0);
    out.into_iter().map(|(_, r)| r).collect()
}

/// A map point for scenes off the map (shops, houses, arenas): the door leading there from a scene that is on the
/// map, or the door their own exit arrives at (followed up to three doors deep), with that scene's area.
fn door_fallbacks(map: &GameMap, levels: &[Level]) -> BTreeMap<String, ([f64; 2], String)> {
    type Placed = BTreeMap<String, ([f64; 2], String)>;
    let by_scene: BTreeMap<&str, &Level> = levels.iter().map(|l| (l.scene.as_str(), l)).collect();
    let mut placed: Placed = BTreeMap::new();
    let on_map = |placed: &Placed, scene: &str, pos: [f64; 2]| -> Option<([f64; 2], String)> {
        match (map.scene(scene), by_scene.get(scene).and_then(|l| l.tilemap)) {
            (Some(r), Some(t)) if r.size[0] > 0.0 => Some((map::project(r.center, r.size, t, pos), r.area.clone())),
            (Some(r), _) => Some((r.center, r.area.clone())),
            _ => placed.get(scene).cloned(),
        }
    };
    let off_map = |placed: &Placed, scene: &str| map.scene(scene).is_none() && !placed.contains_key(scene);
    for _ in 0..3 {
        let mut found = BTreeMap::new();
        for l in levels {
            for g in &l.gates {
                if off_map(&placed, &g.target) && !found.contains_key(&g.target)
                    && let Some(p) = on_map(&placed, &l.scene, g.pos)
                {
                    found.insert(g.target.clone(), p);
                }
            }
            if off_map(&placed, &l.scene) && !found.contains_key(&l.scene) {
                let back = l.gates.iter().find_map(|g| {
                    let pos = *by_scene.get(g.target.as_str())?.doors.get(&g.entry)?;
                    on_map(&placed, &g.target, pos)
                });
                if let Some(p) = back {
                    found.insert(l.scene.clone(), p);
                }
            }
        }
        if found.is_empty() {
            break;
        }
        placed.extend(found);
    }
    placed
}

/// A map area's name for notes: `Bone` → "Bone", `Blasted_Steps` → "Blasted Steps".
fn area_name(area: &str) -> String {
    items::tidy(area)
}

struct MarkerOut {
    markers: Vec<MarkerDef>,
    ids: HashSet<String>,
    flags: HashSet<String>,
}

impl MarkerOut {
    #[allow(clippy::too_many_arguments)]
    fn push(&mut self, id: String, category: &str, name: String, pos: [f64; 2], flag: Option<String>, spoiler: bool, note: String) -> bool {
        if let Some(f) = &flag
            && !self.flags.insert(f.clone())
        {
            return false; // the same pickup in another state of the scene
        }
        let base = id;
        let mut id = base.clone();
        let mut n = 2;
        while !self.ids.insert(id.clone()) {
            id = format!("{base} #{n}");
            n += 1;
        }
        self.markers.push(MarkerDef {
            id,
            scene_id: MAP_SCENE.into(),
            floor_id: None,
            category: category.into(),
            name,
            coords: [round(pos[0]), 0.0, round(pos[1])],
            flag,
            spoiler,
            note: Some(note),
            when: BTreeMap::new(),
            icon: None,
            icon_rotate: None,
        });
        true
    }
}

pub fn build(o: &Options) -> Result<Summary> {
    let aa = bundles::find_aa(&o.game)?;
    let b = Bundles::index(&aa)?;
    let mono_path = monoscripts(&b)?;
    let mono = std::fs::read(&mono_path).with_context(|| format!("reading {}", mono_path.display()))?;
    let mut s = Summary::default();
    let scene_names: HashSet<String> = b.scenes.keys().cloned().collect();

    // The map.
    let mut a = Assets::new();
    b.load(&mut a, &mono_path)?;
    let gmap = map::read(&b, &mut a, &scene_names)?;
    s.rooms = gmap.rooms.len();
    let bb = gmap.bounds();
    let margin = 0.5;
    let bounds = [bb[0] - margin, bb[1] - margin, bb[2] + margin, bb[3] + margin];
    let picture = map::draw(&a, &gmap, bounds, o.px, &mut s.warnings)?;
    s.picture = [picture.width, picture.height];
    // The map's own pin pictures (benches, bellways, fleas…), one per category.
    let mut pics = icons::Pictures::default();
    let mut pin_icons: HashMap<&'static str, String> = HashMap::new();
    for p in &gmap.pins {
        let Some((category, _, _)) = items::pin(&p.kind, p.area == "Flea Tracker Markers") else { continue };
        if pin_icons.contains_key(category) {
            continue;
        }
        if let Some(f) = p.sprite.and_then(|sp| pics.sprite(&b, &mut a, sp, &mut s.warnings)) {
            pin_icons.insert(category, f);
        }
    }
    drop(a);

    // The scenes, then the items their pickups give (in other bundles).
    let levels = scan_levels(&b, &mono)?;
    s.scenes = levels.len();
    let mut a = Assets::new();
    b.load(&mut a, &mono_path)?;
    let linked = b.read_links(&mut a, levels.iter().flat_map(|l| l.pickups.iter().filter_map(|p| p.item.as_ref())))?;
    // Each item's own picture, and the named inventory pictures.
    let mut item_icons: HashMap<&crate::scene::Link, String> = HashMap::new();
    for (l, it) in &linked {
        if let Some(f) = pics.item(&b, &mut a, it.obj, &it.value, &mut s.warnings) {
            item_icons.insert(l, f);
        }
    }
    if let Err(e) = b.load(&mut a, &b.aa.join(icons::INVENTORY_ATLAS)) {
        s.warnings.push(format!("inventory pictures: {e:#}"));
    }
    let wanted: Vec<&str> = icons::CATEGORY.iter().chain(icons::PLACE).chain(icons::RELICS).map(|(_, n)| *n).collect();
    let named = pics.named(&b, &mut a, &wanted, &mut s.warnings);
    drop(a);
    let fallback = door_fallbacks(&gmap, &levels);

    let mut out = MarkerOut { markers: Vec::new(), ids: HashSet::new(), flags: HashSet::new() };
    let mut spots: BTreeMap<String, BTreeMap<String, [f64; 2]>> = BTreeMap::new();
    let mut rooms = BTreeMap::new();
    let tilemaps: HashMap<&str, [u32; 2]> = levels.iter().filter_map(|l| Some((l.scene.as_str(), l.tilemap?))).collect();
    // A scene's tilemap, else (variants such as `Aqueduct_05_festival` have none) its base scene's.
    let tilemap_of = |scene: &str| -> Option<[u32; 2]> {
        let mut n = scene;
        loop {
            if let Some(t) = tilemaps.get(n) {
                return Some(*t);
            }
            n = &n[..n.rfind('_')?];
        }
    };
    for l in &levels {
        let on_map = gmap.scene(&l.scene).filter(|r| r.size[0] > 0.0).zip(tilemap_of(&l.scene));
        if let Some((r, t)) = on_map {
            rooms.insert(l.scene.clone(), RoomGeom { center: r.center.map(round), size: r.size.map(round), tilemap: t, area: r.area.clone() });
        }
        let point = gmap.scene(&l.scene).filter(|r| r.size[0] <= 0.0).map(|r| (r.center, r.area.clone()));
        let place = |pos: [f64; 2]| -> Option<([f64; 2], bool)> {
            match on_map {
                Some((r, t)) => Some((map::project(r.center, r.size, t, pos), false)),
                None => point.as_ref().map(|p| (p.0, false)).or_else(|| fallback.get(&l.scene).map(|p| (p.0, true))),
            }
        };
        let area = on_map
            .map(|(r, _)| r.area.clone())
            .or_else(|| point.as_ref().map(|p| p.1.clone()))
            .or_else(|| fallback.get(&l.scene).map(|f| f.1.clone()))
            .unwrap_or_default();
        let note = |by_door: bool| {
            let a = area_name(&area);
            if by_door { format!("{a} · inside {}", l.scene) } else { format!("{a} · {}", l.scene) }
        };
        for (name, pos) in &l.spots {
            if let Some((p, _)) = place(*pos) {
                spots.entry(l.scene.clone()).or_default().insert(name.clone(), p.map(round));
            }
        }
        for w in &l.world_items {
            let Some((category, name)) = items::world_item(&w.kind) else { continue };
            let Some((p, by_door)) = place(w.pos) else {
                *s.unplaced.entry(l.scene.clone()).or_default() += 1;
                continue;
            };
            if out.push(format!("{}/{}", l.scene, w.path), category, name.into(), p, Some(format!("pbi:{}:{}", w.scene, w.id)), false, note(by_door)) {
                s.by_door += usize::from(by_door);
            }
        }
        for pk in &l.pickups {
            let Some(it) = pk.item.as_ref().and_then(|i| linked.get(i)) else { continue };
            let item = items::classify(it);
            let flag = match (&pk.persistent, pk.pd_bool.as_str(), &item.pd_bool) {
                (Some((sc, id)), _, _) => Some(format!("pbi:{sc}:{id}")),
                (None, pd, _) if !pd.is_empty() => Some(format!("pd:{pd}")),
                (None, _, Some(pd)) => Some(format!("pd:{pd}")),
                _ => None,
            };
            let Some((p, by_door)) = place(pk.pos) else {
                *s.unplaced.entry(l.scene.clone()).or_default() += 1;
                continue;
            };
            let spoiler = matches!(item.category, "tool" | "relic" | "memento" | "quest" | "key" | "item");
            let icon = match item.category {
                "relic" => icons::relic(&item.name).and_then(|r| named.get(r)).cloned(),
                _ => pk.item.as_ref().and_then(|i| item_icons.get(i)).cloned(),
            };
            if out.push(format!("{}/{}", l.scene, pk.path), item.category, item.name, p, flag, spoiler, note(by_door)) {
                s.by_door += usize::from(by_door);
                // For now the picture's file name; made a path (or dropped, if it is the category's) below.
                out.markers.last_mut().expect("just pushed").icon = icon;
            }
        }
    }
    for (i, p) in gmap.pins.iter().enumerate() {
        let Some((category, name, pd)) = items::pin(&p.kind, p.area == "Flea Tracker Markers") else { continue };
        let note = if p.area == "Flea Tracker Markers" { items::tidy(&p.parent) } else { format!("{} · {}", area_name(&p.area), p.parent) };
        out.push(format!("pin/{}/{}/{i}", p.parent, p.kind), category, name, p.pos, pd.map(|b| format!("pd:{b}")), false, note);
    }
    let mut markers = out.markers;
    // A category shows its named picture, else its map pin's, else the picture most of its markers have.
    let mut category_icons: BTreeMap<&str, String> = BTreeMap::new();
    for (id, _, _) in CATEGORIES {
        let named_icon = icons::CATEGORY.iter().chain(icons::PLACE).find(|(c, _)| c == id).and_then(|(_, n)| named.get(*n));
        let pin_icon = if items::PLACES.contains(id) { named_icon.or(pin_icons.get(id)) } else { pin_icons.get(id) };
        let icon = named_icon.or(pin_icon).cloned().or_else(|| {
            let mut count: BTreeMap<&str, usize> = BTreeMap::new();
            for m in markers.iter().filter(|m| m.category == *id) {
                if let Some(i) = &m.icon {
                    *count.entry(i.as_str()).or_default() += 1;
                }
            }
            count.into_iter().max_by_key(|(_, n)| *n).map(|(i, _)| i.to_string())
        });
        if let Some(i) = icon {
            category_icons.insert(id, i);
        }
    }
    let mut used: BTreeSet<String> = category_icons.values().cloned().collect();
    for m in &mut markers {
        m.icon = m.icon.take().filter(|i| category_icons.get(m.category.as_str()) != Some(i)).map(|i| {
            used.insert(i.clone());
            icons::path(&i)
        });
    }
    std::fs::create_dir_all(&o.out).with_context(|| format!("creating {}", o.out.display()))?;
    s.icons = pics.write(&used, &o.out)?;
    for m in &markers {
        *s.by_category.entry(m.category.clone()).or_default() += 1;
    }
    s.markers = markers.len();

    // Write.
    std::fs::create_dir_all(&o.out).with_context(|| format!("creating {}", o.out.display()))?;
    write_png(&picture, &o.out.join("map.png"))?;
    let used: BTreeSet<&str> = markers.iter().map(|m| m.category.as_str()).collect();
    let manifest = PackManifest {
        id: PACK_ID.into(),
        name: "Hollow Knight: Silksong".into(),
        game_id: PACK_ID.into(),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        north: North::PosZ,
        categories: CATEGORIES
            .iter()
            .filter(|c| used.contains(c.0))
            .map(|(id, name, color)| CategoryDef { id: (*id).into(), name: (*name).into(), color: Some((*color).into()), icon: category_icons.get(id).map(|f| icons::path(f)), icon_done: None, place: items::PLACES.contains(id) })
            .collect(),
        scenes: vec![SceneDef {
            id: MAP_SCENE.into(),
            name: "Pharloom".into(),
            layers: vec![LayerDef {
                id: "map".into(),
                floor_id: None,
                name: None,
                image: "map.png".into(),
                world_bounds: [[round(bounds[0]), round(bounds[1])], [round(bounds[2]), round(bounds[3])]],
                y_range: None,
                when: BTreeMap::new(),
                overlays: Vec::new(),
            }],
        }],
        markers: None,
        player_name: Some("Hornet".into()),
        fit_zoom_offset: 2.0,
    };
    write_json(&o.out.join("manifest.json"), &manifest)?;
    write_json(&o.out.join("markers.json"), &markers)?;
    let fallback_out: BTreeMap<String, [f64; 2]> = fallback
        .into_iter()
        .map(|(k, v)| (k, v.0.map(round)))
        .chain(gmap.scenes.iter().filter(|(_, r)| r.size[0] <= 0.0).map(|(k, r)| (k.clone(), r.center.map(round))))
        .collect();
    write_json(&o.out.join("rooms.json"), &RoomsFile { scene_id: MAP_SCENE.into(), rooms, fallback: fallback_out, spots })?;
    let player_bools: BTreeSet<&str> = markers.iter().filter_map(|m| m.flag.as_deref()?.strip_prefix("pd:")).collect();
    std::fs::write(o.out.join("save_rules.toml"), save_rules(&player_bools)).context("writing save_rules.toml")?;
    Ok(s)
}

/// The collector's rules for Silksong's save (see `gameatlas_core::team_cherry`).
pub fn save_rules(player_bools: &BTreeSet<&str>) -> String {
    let bools: Vec<String> = player_bools.iter().map(|b| format!("{b:?}")).collect();
    format!(
        r#"# GameAtlas save rules for Hollow Knight: Silksong (written by gameatlas-pack-silksong).
game_id = "{PACK_ID}"

# playerData bools that mark a pickup without a scene flag: "pd:<name>" (fleas, maps, mementos, …).
player_bools = [{}]

# Where Hornet rests while the game is closed: playerData keys.
respawn_scene = "respawnScene"
respawn_marker = "respawnMarkerName"

# (Tables last: TOML puts every key after a [table] header into that table.)
# sceneData lists: one flag "<prefix>:<scene>:<id>" per entry that is done.
[[scene_list]]
path = "sceneData.persistentBools.serializedList"
scene = "SceneName"
id = "ID"
value = "Value"
prefix = "pbi"
done = "true"

# Counters shown with the progress: name = playerData key.
[counters]
seconds = "playTime"
rosaries = "geo"
shell_shards = "ShellShards"
mask_shards = "heartPieces"
spool_fragments = "silkSpoolParts"
"#,
        bools.join(", ")
    )
}

fn write_json(path: &Path, v: &impl Serialize) -> Result<()> {
    std::fs::write(path, serde_json::to_vec_pretty(v)?).with_context(|| format!("writing {}", path.display()))
}

pub fn write_png(img: &gameatlas_unity::Image, path: &Path) -> Result<()> {
    let file = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Balanced);
    let mut w = enc.write_header()?;
    w.write_image_data(&img.rgba)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_marker_ids_get_one_number() {
        let mut out = MarkerOut { markers: Vec::new(), ids: HashSet::new(), flags: HashSet::new() };
        for _ in 0..3 {
            out.push("Bone_01/Rosary".into(), "rosary", "Rosary".into(), [0.0, 0.0], None, false, String::new());
        }
        let ids: Vec<&str> = out.markers.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["Bone_01/Rosary", "Bone_01/Rosary #2", "Bone_01/Rosary #3"]);
    }

    #[test]
    fn rules_load_in_the_collector() {
        let r = save_rules(&["HasSlabMap", "SavedFlea_Bone_06"].into_iter().collect());
        let rules: gameatlas_core::TeamCherryRules = toml::from_str(&r).unwrap();
        assert_eq!(rules.player_bools, ["HasSlabMap", "SavedFlea_Bone_06"]);
        assert_eq!(rules.scene_list.len(), 1);
        assert_eq!(rules.scene_list[0].path, "sceneData.persistentBools.serializedList");
        assert_eq!(rules.counters["mask_shards"], "heartPieces");
    }

    #[test]
    fn flags_from_a_save() {
        let r = save_rules(&["SavedFlea_Bone_06"].into_iter().collect());
        let rules: gameatlas_core::TeamCherryRules = toml::from_str(&r).unwrap();
        let save = serde_json::json!({
            "playerData": {"SavedFlea_Bone_06": true, "heartPieces": 2, "playTime": 61.5, "respawnScene": "Bone_10", "respawnMarkerName": "RestBench"},
            "sceneData": {"persistentBools": {"serializedList": [
                {"SceneName": "Bone_05", "ID": "Heart Piece", "Value": true, "Mutator": 0},
                {"SceneName": "Tut_01", "ID": "Bone Chest", "Value": false, "Mutator": 0}
            ]}}
        });
        assert_eq!(rules.flags(&save), ["pbi:Bone_05:Heart Piece", "pd:SavedFlea_Bone_06"]);
        assert_eq!(rules.counters(&save)["seconds"], 61);
        assert_eq!(rules.respawn(&save), Some(("Bone_10".into(), "RestBench".into())));
    }
}

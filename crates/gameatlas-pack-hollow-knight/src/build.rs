//! Build the pack: `manifest.json`, `markers.json`, `map.png`, `rooms.json` (for the collector) and
//! `save_rules.toml`, from the game's `hollow_knight_Data` folder. The game files are only read.

use crate::icons::{self, Icons};
use crate::items::{self, CATEGORIES};
use crate::level::{self, Level};
use crate::map::{self, GameMap};
use anyhow::{Context, Result, bail};
use gameatlas_protocol::{CategoryDef, LayerDef, MarkerDef, North, PackManifest, SceneDef};
use gameatlas_unity::{Assets, class};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

pub const PACK_ID: &str = "hollow-knight";
pub const MAP_SCENE: &str = "hallownest";

pub struct Options {
    /// The game's `hollow_knight_Data` folder.
    pub data: PathBuf,
    pub out: PathBuf,
    /// Picture pixels per map unit (the map sprites are drawn at 100).
    pub px: f64,
    /// Also mark geo rocks (about 200 small markers).
    pub geo_rocks: bool,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub markers: usize,
    pub by_category: BTreeMap<String, usize>,
    /// Scenes with collectibles that are not on the map and could not be placed through a door.
    pub unplaced: BTreeMap<String, usize>,
    /// Placed at the door of a scene that is on the map.
    pub by_door: usize,
    pub rooms: usize,
    pub levels: usize,
    pub picture: [u32; 2],
    /// Game pictures written to `icons/`.
    pub icons: usize,
    pub warnings: Vec<String>,
}

/// `rooms.json`: what the collector needs to turn a scene position into a map position.
#[derive(Debug, Serialize)]
pub struct RoomsFile {
    pub scene_id: String,
    /// Scene → its room: centre and size in map units, tilemap size in tiles.
    pub rooms: BTreeMap<String, RoomGeom>,
    /// Scenes that are not on the map → a map point (the door that leads there).
    pub fallback: BTreeMap<String, [f64; 2]>,
    /// Scene → bench object name → map point (the save's `respawnScene` + `respawnMarkerName`).
    pub spots: BTreeMap<String, BTreeMap<String, [f64; 2]>>,
}

#[derive(Debug, Serialize)]
pub struct RoomGeom {
    pub center: [f64; 2],
    pub size: [f64; 2],
    pub tilemap: [u32; 2],
    pub area: String,
}

/// The build's scene list (`levelN` = scene N), names without folder and `.unity`.
pub fn scene_list(data: &Path) -> Result<Vec<String>> {
    let mut a = Assets::new();
    a.load(&data.join("globalgamemanagers"))?;
    let bs = a.objects_of(class::BUILD_SETTINGS).next().context("globalgamemanagers: no BuildSettings")?;
    let v = a.read(bs)?;
    Ok(v.field("scenes")?
        .as_array()
        .context("BuildSettings.scenes")?
        .iter()
        .filter_map(|s| s.as_str())
        .map(|s| s.rsplit('/').next().unwrap_or(s).trim_end_matches(".unity").to_string())
        .collect())
}

/// Scenes that are never on the map: menus, cut scenes, Godhome, dreams, the White Palace.
fn skipped(scene: &str) -> bool {
    ["Menu_", "Quit_To_Menu", "Cinematic_", "Opening_", "Pre_Menu", "End_", "PermaDeath", "BetaEnd", "GG_", "Dream_", "White_Palace_", "Knight_Pickup", "_test"]
        .iter()
        .any(|p| scene.starts_with(p))
}

/// Read every level, a few at a time.
fn scan_levels(data: &Path, scenes: &[String], ggm_assets: &[u8]) -> Result<Vec<Level>> {
    let names: HashSet<String> = scenes.iter().cloned().collect();
    let todo: Vec<(usize, &String)> = scenes.iter().enumerate().filter(|(_, s)| !skipped(s)).collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(&(n, scene)) = todo.get(i) else { break };
                    let r = (|| {
                        let mut a = Assets::new();
                        a.add("globalgamemanagers.assets", ggm_assets.to_vec())?;
                        let f = a.load(&data.join(format!("level{n}")))?[0];
                        level::scan(&a, f, scene, &names)
                    })()
                    .with_context(|| format!("level{n} ({scene})"));
                    results.lock().unwrap().push((n, r));
                }
            });
        }
    });
    let mut out = results.into_inner().unwrap();
    out.sort_by_key(|r| r.0);
    out.into_iter().map(|(_, r)| r).collect()
}

/// A map point for scenes off the map (shops, houses, arenas): the door that leads there from a scene that is on
/// the map, or failing that the door their own exit arrives at (followed up to three doors deep).
/// Each comes with the map area of the scene it was placed from.
fn door_fallbacks(map: &GameMap, levels: &[Level]) -> BTreeMap<String, ([f64; 2], String)> {
    type Placed = BTreeMap<String, ([f64; 2], String)>;
    let by_scene: BTreeMap<&str, &Level> = levels.iter().map(|l| (l.scene.as_str(), l)).collect();
    let mut placed: Placed = BTreeMap::new();
    let on_map = |placed: &Placed, scene: &str, pos: [f64; 2]| -> Option<([f64; 2], String)> {
        match (map.room(scene), by_scene.get(scene).and_then(|l| l.tilemap)) {
            (Some(r), Some(t)) => Some((map::project(r.center, r.size, t, pos), r.area.clone())),
            (Some(r), None) => Some((r.center, r.area.clone())),
            _ => placed.get(scene).cloned(),
        }
    };
    let off_map = |placed: &Placed, scene: &str| {
        !(map.room(scene).is_some() && by_scene.get(scene).is_some_and(|l| l.tilemap.is_some())) && !placed.contains_key(scene)
    };
    for _ in 0..3 {
        let mut found = BTreeMap::new();
        for l in levels {
            // Doors from here to a scene off the map.
            for g in &l.gates {
                if off_map(&placed, &g.target) && !found.contains_key(&g.target)
                    && let Some(p) = on_map(&placed, &l.scene, g.pos)
                {
                    found.insert(g.target.clone(), p);
                }
            }
            // This scene is off the map: where does its exit arrive?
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

fn round(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

pub fn build(o: &Options) -> Result<Summary> {
    let data = &o.data;
    if !data.join("resources.assets").is_file() {
        bail!("{} is not Hollow Knight's data folder (no resources.assets)", data.display());
    }
    let mut s = Summary::default();
    let scenes = scene_list(data)?;
    let ggm_assets = std::fs::read(data.join("globalgamemanagers.assets")).context("reading globalgamemanagers.assets")?;

    // The map.
    let mut a = Assets::new();
    a.add("globalgamemanagers.assets", ggm_assets.clone())?;
    let res = a.load(&data.join("resources.assets"))?[0];
    let gmap = map::read(&a, res)?;
    s.rooms = gmap.rooms.len();
    let b = gmap.bounds();
    let margin = 0.5;
    let bounds = [b[0] - margin, b[1] - margin, b[2] + margin, b[3] + margin];
    let picture = map::draw(&a, &gmap, bounds, o.px, &mut s.warnings)?;
    s.picture = [picture.width, picture.height];
    drop(a);

    // The scenes.
    let levels = scan_levels(data, &scenes, &ggm_assets)?;
    s.levels = levels.len();
    let fallback = door_fallbacks(&gmap, &levels);

    let mut markers = Vec::new();
    let mut seen_flags = HashSet::new();
    let mut seen_ids = HashSet::new();
    let mut spots: BTreeMap<String, BTreeMap<String, [f64; 2]>> = BTreeMap::new();
    let mut rooms = BTreeMap::new();
    for l in &levels {
        let on_map = gmap.room(&l.scene).zip(l.tilemap);
        if let Some((r, t)) = on_map {
            rooms.insert(l.scene.clone(), RoomGeom { center: r.center.map(round), size: r.size.map(round), tilemap: t, area: r.area.clone() });
        }
        let place = |pos: [f64; 2]| -> Option<([f64; 2], bool)> {
            match on_map {
                Some((r, t)) => Some((map::project(r.center, r.size, t, pos), false)),
                None => fallback.get(&l.scene).map(|p| (p.0, true)),
            }
        };
        for (name, pos) in &l.spots {
            if let Some((p, _)) = place(*pos) {
                spots.entry(l.scene.clone()).or_default().insert(name.clone(), p.map(round));
            }
        }
        for t in &l.tracked {
            let Some(item) = items::classify(&l.scene, t) else { continue };
            if item.category == "geo_rock" && !o.geo_rocks {
                continue;
            }
            // Placed first: an unplaced copy must not use up the flag of a placed one.
            let Some((p, by_door)) = place(t.pos) else {
                *s.unplaced.entry(l.scene.clone()).or_default() += 1;
                continue;
            };
            if let Some(f) = &item.flag
                && !seen_flags.insert(f.clone())
            {
                continue; // the same pickup twice (e.g. a battle's "completed" and "uncompleted" copies)
            }
            s.by_door += usize::from(by_door);
            let mut id = format!("{}/{}", l.scene, t.path);
            let mut n = 2;
            while !seen_ids.insert(id.clone()) {
                id = format!("{}/{} #{n}", l.scene, t.path);
                n += 1;
            }
            let area = items::area_name(on_map.map_or_else(|| fallback.get(&l.scene).map_or("", |f| f.1.as_str()), |(r, _)| r.area.as_str()));
            let place_note = if by_door { format!("{area} · inside {}", l.scene) } else { format!("{area} · {}", l.scene) };
            let note = Some(match item.note {
                Some(n) => format!("{place_note} ({n})"),
                None => place_note,
            });
            markers.push(MarkerDef {
                id,
                scene_id: MAP_SCENE.into(),
                floor_id: None,
                category: item.category.into(),
                name: item.name,
                coords: [round(p[0]), 0.0, round(p[1])],
                flag: item.flag,
                spoiler: item.spoiler,
                note,
                when: BTreeMap::new(),
                icon: None,
                icon_rotate: None,
            });
        }
    }
    for (i, p) in gmap.pins.iter().enumerate() {
        let Some((category, name)) = items::pin(&p.kind) else { continue };
        markers.push(MarkerDef {
            id: format!("pin/{}/{}/{i}", p.room, p.kind),
            scene_id: MAP_SCENE.into(),
            floor_id: None,
            category: category.into(),
            name: name.into(),
            coords: [round(p.pos[0]), 0.0, round(p.pos[1])],
            flag: None,
            spoiler: false,
            note: Some(format!("{} · {}", items::area_name(&p.area), p.room)),
            when: BTreeMap::new(),
            icon: None,
            icon_rotate: None,
        });
    }
    for m in &markers {
        *s.by_category.entry(m.category.clone()).or_default() += 1;
    }
    s.markers = markers.len();

    // The game's pictures for the markers.
    let mut a = Assets::new();
    a.add("globalgamemanagers.assets", ggm_assets.clone())?;
    a.load(&data.join("resources.assets"))?;
    let mut shared: Vec<PathBuf> = std::fs::read_dir(data)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("sharedassets") && n.ends_with(".assets")))
        .collect();
    shared.sort();
    for p in &shared {
        if let Err(e) = a.load(p) {
            s.warnings.push(format!("{}: {e:#}", p.display()));
        }
    }
    let icons = Icons::find(&a, &mut s.warnings);
    let category_icons: BTreeMap<&str, String> = CATEGORIES.iter().filter_map(|(id, _, _)| Some((*id, icons.category(id)?))).collect();
    let mut used: BTreeSet<String> = category_icons.values().cloned().collect();
    for m in &mut markers {
        if let Some(f) = icons.marker(&a, &m.category, &m.name)
            && category_icons.get(m.category.as_str()) != Some(&f)
        {
            m.icon = Some(icons::path(&f));
            used.insert(f);
        }
    }
    std::fs::create_dir_all(&o.out).with_context(|| format!("creating {}", o.out.display()))?;
    s.icons = icons.write(&a, &used, &o.out, &mut s.warnings)?;
    drop(a);

    // Write.
    std::fs::create_dir_all(&o.out).with_context(|| format!("creating {}", o.out.display()))?;
    write_png(&picture, &o.out.join("map.png"))?;
    let manifest = PackManifest {
        id: PACK_ID.into(),
        name: "Hollow Knight".into(),
        game_id: PACK_ID.into(),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        north: North::PosZ,
        categories: CATEGORIES
            .iter()
            .filter(|c| o.geo_rocks || c.0 != "geo_rock")
            .map(|(id, name, color)| CategoryDef { id: (*id).into(), name: (*name).into(), color: Some((*color).into()), icon: category_icons.get(id).map(|f| icons::path(f)), icon_done: None, place: items::PLACES.contains(id) })
            .collect(),
        scenes: vec![SceneDef {
            id: MAP_SCENE.into(),
            name: "Hallownest".into(),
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
        player_name: Some("the Knight".into()),
        fit_zoom_offset: 2.0,
    };
    write_json(&o.out.join("manifest.json"), &manifest)?;
    write_json(&o.out.join("markers.json"), &markers)?;
    write_json(&o.out.join("rooms.json"), &RoomsFile { scene_id: MAP_SCENE.into(), rooms, fallback: fallback.into_iter().map(|(k, v)| (k, v.0.map(round))).collect(), spots })?;
    let player_bools: std::collections::BTreeSet<&str> =
        markers.iter().filter_map(|m| m.flag.as_deref()?.strip_prefix("pd:")).collect();
    std::fs::write(o.out.join("save_rules.toml"), save_rules(&player_bools)).context("writing save_rules.toml")?;
    Ok(s)
}

/// The collector's rules for Hollow Knight's save (see `gameatlas_core::team_cherry`).
fn save_rules(player_bools: &std::collections::BTreeSet<&str>) -> String {
    let bools: Vec<String> = player_bools.iter().map(|b| format!("{b:?}")).collect();
    format!(
        r#"# GameAtlas save rules for Hollow Knight (written by gameatlas-pack-hollow-knight).
game_id = "{PACK_ID}"

# playerData bools that mark a pickup without a scene flag: "pd:<name>".
player_bools = [{}]

# Where the Knight rests while the game is closed: playerData keys.
respawn_scene = "respawnScene"
respawn_marker = "respawnMarkerName"

# (Tables last: TOML puts every key after a [table] header into that table.)
# sceneData lists: one flag "<prefix>:<scene>:<id>" per entry that is done.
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

# Counters shown with the progress: name = playerData key.
[counters]
seconds = "playTime"
grubs = "grubsCollected"
geo = "geo"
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
    fn rules_load_in_the_collector() {
        let r = save_rules(&["gotCharm_35", "hasDash"].into_iter().collect());
        let rules: gameatlas_core::TeamCherryRules = toml::from_str(&r).unwrap();
        assert_eq!(rules.player_bools, ["gotCharm_35", "hasDash"]);
        assert_eq!((rules.scene_list.len(), rules.respawn_scene.as_deref()), (2, Some("respawnScene")));
        assert_eq!(rules.counters["grubs"], "grubsCollected");
    }

    #[test]
    fn menus_and_dreams_are_skipped() {
        assert!(skipped("Menu_Title") && skipped("GG_Waterways") && skipped("Dream_03_Infected_Knight"));
        assert!(!skipped("Crossroads_01") && !skipped("Room_Bretta"));
    }
}

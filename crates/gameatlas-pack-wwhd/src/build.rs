//! The Map Pack: `manifest.json`, `markers.json`, `stages.json` (for the collector), icons and map pictures.
//!
//! Coordinates are the game's own: the Great Sea in sea units (`sea` scene, x/z from -350 000 to 350 000,
//! `north = "-z"`: A1 top-left), each indoor stage in its own units (one scene per stage, one layer per
//! floor, picked by height).

use crate::art::{self, IslandPic};
use crate::places::{self, Game, ISLANDS, Place};
use anyhow::{Context, Result, bail};
use gameatlas_core::wwhd::{GAME_ID, SEA, Stages, square_center, square_label};
use gameatlas_protocol::{CategoryDef, LayerDef, MarkerDef, North, OverlayDef, PackManifest, SceneDef};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Stands in for "no limit" in a floor's height range.
const FAR: f64 = 1_000_000.0;
const SEA_HALF: f64 = 350_000.0;
/// Island pictures wider than this are halved (every island is loaded at once on the phone).
const ISLAND_MAX: u32 = 600;
/// The sea under the islands (a corner of an island picture is used when there is one).
const SEA_COLOR: [u8; 3] = [42, 104, 148];

/// Mini-boss and boss rooms: separate stages that belong to a dungeon.
const SUB: &[(&str, &str, &str)] = &[
    ("kinMB", "kindan", "mini-boss room"), ("kinBOSS", "kindan", "boss room"), ("kazeMB", "kaze", "mini-boss room"),
    ("kazeB", "kaze", "boss room"), ("M_DaiMB", "M_Dai", "mini-boss room"), ("M_DaiB", "M_Dai", "boss room"),
    ("SirenMB", "Siren", "mini-boss room"), ("SirenB", "Siren", "boss room"), ("M_DragB", "M_NewD2", "boss room"),
];

/// The six dungeons (two are named like their island, which would read "Inside <island>").
const DUNGEONS: &[(&str, &str)] = &[
    ("M_NewD2", "Dragon Roost Cavern"), ("kindan", "Forbidden Woods"), ("Siren", "Tower of the Gods"),
    ("M_Dai", "Earth Temple"), ("kaze", "Wind Temple"), ("ma2room", "Forsaken Fortress"),
];

/// Categories: id, name, colour, icon (drawn for GameAtlas, not taken from the game).
const CATEGORIES: &[(&str, &str, &str, &str)] = &[
    ("chest", "Chests", "#d9822b", r##"<rect x="5" y="13" width="22" height="14" rx="2" fill="#b5651d" stroke="#4a2a0c" stroke-width="2"/><path d="M5 14 Q5 6 16 6 Q27 6 27 14 Z" fill="#d9822b" stroke="#4a2a0c" stroke-width="2"/><rect x="5" y="13" width="22" height="3" fill="#f6c21b" stroke="#4a2a0c" stroke-width="1.5"/><rect x="14" y="15" width="4" height="6" rx="1" fill="#f6c21b" stroke="#4a2a0c" stroke-width="1.5"/>"##),
    ("treasure", "Sunken treasure", "#d8382a", r##"<circle cx="16" cy="16" r="13" fill="#fff8e1" stroke="#4a2a0c" stroke-width="2"/><path d="M9 9 L23 23 M23 9 L9 23" stroke="#d8382a" stroke-width="4.5" stroke-linecap="round"/>"##),
    ("salvage", "Other salvage", "#8a55c9", r##"<circle cx="16" cy="16" r="12" fill="none" stroke="#fff" stroke-width="6"/><circle cx="16" cy="16" r="12" fill="none" stroke="#8a55c9" stroke-width="3.5"/><circle cx="16" cy="16" r="4" fill="#f6c21b" stroke="#4a2a0c" stroke-width="1.5"/>"##),
];

pub struct Options {
    /// The port folder or the game folder (`content/Common/Stage`).
    pub game: PathBuf,
    /// The randomizer's `location_data.yaml`.
    pub locations: PathBuf,
    /// wwhd-phone-map's data folder (`islands.json`, `areas.json` and their pictures); `None`: markers only.
    pub art: Option<PathBuf>,
    pub out: PathBuf,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub by_kind: BTreeMap<&'static str, usize>,
    pub markers: usize,
    pub scenes: usize,
    pub layers: usize,
    pub overlays: usize,
    pub skipped: Vec<String>,
    /// Places in a stage without a map: shown on the Great Sea at their square.
    pub on_sea_instead: Vec<String>,
    pub warnings: Vec<String>,
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

fn island(square: u8) -> Option<&'static str> {
    ISLANDS.get(usize::from(square).checked_sub(1)?).copied()
}

/// The name players know a stage by: the dungeon, "Inside <island>", "<dungeon> – boss room".
fn stage_name(stage: &str, stages: &Stages, areas: &BTreeMap<String, art::AreaPic>) -> String {
    if let Some((_, parent, what)) = SUB.iter().find(|s| s.0 == stage) {
        return format!("{} – {what}", stage_name(parent, stages, areas));
    }
    if let Some((_, name)) = DUNGEONS.iter().find(|d| d.0 == stage) {
        return name.to_string();
    }
    let info = stages.get(stage);
    let n = areas.get(stage).map(|a| a.name.clone()).filter(|n| !n.is_empty()).or_else(|| info.and_then(|i| i.name.clone())).unwrap_or_default();
    let isl = info.and_then(|i| island(i.square));
    match (n.as_str(), isl) {
        ("Great Sea", _) => "A ship at sea".into(),
        ("", Some(i)) => format!("Inside {i}"),
        ("", None) => format!("Inside ({stage})"),
        (n, Some(i)) if n == i => format!("Inside {i}"),
        (n, _) => n.to_string(),
    }
}

fn write_svg(path: &Path, body: &str) -> Result<()> {
    std::fs::write(path, format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" width="32" height="32">{body}</svg>"#))
        .with_context(|| format!("writing {}", path.display()))
}

struct Floors {
    /// floor id (None for a one-floor stage) and its height range.
    floors: Vec<(Option<String>, f64, f64)>,
}

impl Floors {
    fn of(&self, y: f64) -> Option<String> {
        if self.floors.len() < 2 {
            return None;
        }
        let i = self.floors.iter().position(|f| y >= f.1 && y < f.2).unwrap_or(0);
        self.floors[i].0.clone()
    }
}

pub fn build(o: &Options) -> Result<Summary> {
    let game_dir = places::game_dir(&o.game)?;
    let yaml = std::fs::read_to_string(&o.locations).with_context(|| format!("reading {}", o.locations.display()))?;
    let mut game = Game::new(&game_dir);
    let places::Places { places, mut stages, skipped } = places::read_places(&mut game, &yaml)?;
    drop(game);
    let mut s = Summary { skipped, ..Summary::default() };
    if places.is_empty() {
        bail!("no chests or salvage spots found: is {} the randomizer's location_data.yaml?", o.locations.display());
    }

    // A pack folder of ours is rebuilt from scratch; anything else is left alone.
    if o.out.join("manifest.json").is_file() {
        let old: serde_json::Value = serde_json::from_slice(&std::fs::read(o.out.join("manifest.json"))?).unwrap_or_default();
        if old["id"] != GAME_ID {
            bail!("{} holds another pack ({}): give an empty or wwhd folder", o.out.display(), old["id"]);
        }
        for sub in ["maps", "icons"] {
            let d = o.out.join(sub);
            if d.is_dir() {
                std::fs::remove_dir_all(&d).with_context(|| format!("clearing {}", d.display()))?;
            }
        }
    }
    std::fs::create_dir_all(o.out.join("icons"))?;
    std::fs::create_dir_all(o.out.join("maps"))?;

    let (islands, areas) = match &o.art {
        Some(dir) => (art::read_islands(dir)?, art::read_areas(dir)?),
        None => Default::default(),
    };
    if o.art.is_some() && islands.is_empty() && areas.is_empty() {
        s.warnings.push("no islands.json / areas.json in the art folder: the maps will be plain sea".into());
    }

    // The Great Sea: a plain sea with each island picture on top.
    let mut sea_color = SEA_COLOR;
    let mut overlays = Vec::new();
    for (sq, pic) in &islands {
        let IslandPic { x0, z0, span } = *pic;
        let src = o.art.as_ref().unwrap().join(format!("islands/r{sq}.png"));
        let img = match art::read_png(&src) {
            Ok(p) => p,
            Err(e) => {
                s.warnings.push(format!("island {sq}: {e:#}"));
                continue;
            }
        };
        if *sq == 11 || overlays.is_empty() {
            sea_color = img.rgba[..3].try_into().unwrap();
        }
        let img = art::downscale(&img, img.width.div_ceil(ISLAND_MAX));
        let rel = format!("maps/islands/r{sq}.png");
        art::write_png(&o.out.join(&rel), &img)?;
        overlays.push(OverlayDef { image: rel, world_bounds: [[x0, z0], [x0 + span, z0 + span]] });
    }
    art::write_png(&o.out.join("maps/sea.png"), &art::sea_picture(1400, sea_color))?;
    s.overlays = overlays.len();
    let mut scenes = vec![SceneDef {
        id: SEA.into(),
        name: "Great Sea".into(),
        layers: vec![LayerDef {
            id: "sea".into(),
            floor_id: None,
            name: None,
            image: "maps/sea.png".into(),
            world_bounds: [[-SEA_HALF, -SEA_HALF], [SEA_HALF, SEA_HALF]],
            y_range: None,
            when: BTreeMap::new(),
            overlays,
        }],
    }];

    // Indoor stages: one scene each, one layer per floor.
    let mut floors_of: HashMap<String, Floors> = HashMap::new();
    let mut indoor = Vec::new();
    for (stage, area) in &areas {
        let mut layers = Vec::new();
        let mut floors = Vec::new();
        let many = area.floors.len() > 1;
        for (i, f) in area.floors.iter().enumerate() {
            let src = o.art.as_ref().unwrap().join("areas").join(&f.file);
            let floor_id = many.then(|| if f.label.is_empty() { format!("F{}", i + 1) } else { f.label.clone() });
            let rel = format!("maps/areas/{}", f.file);
            let bounds = if let Some(m) = f.affine {
                let img = art::read_png(&src)?;
                let (redrawn, b) = art::upright(&img, m).with_context(|| format!("{stage} {}", f.label))?;
                match redrawn {
                    Some(p) => art::write_png(&o.out.join(&rel), &p)?,
                    None => copy(&src, &o.out.join(&rel))?,
                }
                b
            } else if let (Some(x0), Some(z0), Some(span)) = (f.x0, f.z0, f.span) {
                copy(&src, &o.out.join(&rel))?;
                [[x0, z0], [x0 + span, z0 + span]]
            } else {
                s.warnings.push(format!("{stage} {}: no place for its picture", f.label));
                continue;
            };
            let (lo, hi) = (f.lo.unwrap_or(-FAR), f.hi.unwrap_or(FAR));
            floors.push((floor_id.clone(), lo, hi));
            layers.push(LayerDef {
                id: format!("{stage}-{}", floor_id.as_deref().unwrap_or("map")),
                name: floor_id.clone(),
                floor_id,
                image: rel,
                world_bounds: bounds,
                y_range: many.then_some([lo, hi]),
                when: BTreeMap::new(),
                overlays: Vec::new(),
            });
        }
        if layers.is_empty() {
            continue;
        }
        stages.entry(stage.clone()).or_default().scene = true;
        floors_of.insert(stage.clone(), Floors { floors });
        indoor.push(SceneDef { id: stage.clone(), name: stage_name(stage, &stages, &areas), layers });
    }
    // Same names (several houses on one island): add the stage id.
    let mut seen: HashMap<String, usize> = HashMap::new();
    indoor.iter().for_each(|sc| *seen.entry(sc.name.clone()).or_default() += 1);
    for sc in &mut indoor {
        if seen[&sc.name] > 1 {
            sc.name = format!("{} ({})", sc.name, sc.id);
        }
    }
    // Dungeons first, then by island square.
    indoor.sort_by_key(|sc| (sc.layers.len() < 2, stages.get(&sc.id).map_or(99, |i| i.square), sc.name.clone()));
    scenes.extend(indoor);
    for st in stages.values_mut().filter(|i| i.name.is_none()) {
        st.name = island(st.square).map(|i| format!("Inside {i}"));
    }
    for (id, st) in stages.iter_mut() {
        if st.scene {
            st.name = scenes.iter().find(|sc| &sc.id == id).map(|sc| sc.name.clone());
        }
    }

    // Markers.
    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut markers = Vec::new();
    for p in &places {
        let Place { name, item, note, kind, flag, square, stage, pos } = p;
        let mut id = slug(name);
        let n = ids.entry(id.clone()).or_default();
        *n += 1;
        if *n > 1 {
            id = format!("{id}-{n}");
        }
        let mut text = vec![format!("Holds: {item}")];
        if !note.is_empty() {
            text.push(note.clone());
        }
        let (scene_id, floor_id, coords) = if stage == SEA {
            (SEA.to_string(), None, *pos)
        } else if let Some(f) = floors_of.get(stage) {
            (stage.clone(), f.of(pos[1]), *pos)
        } else {
            s.on_sea_instead.push(format!("{name} ({stage})"));
            text.insert(0, format!("Inside: {}", stage_name(stage, &stages, &areas)));
            let Some(at) = square_center(*square) else {
                s.warnings.push(format!("{name}: no map and no sea square for {stage}"));
                continue;
            };
            (SEA.to_string(), None, at)
        };
        *s.by_kind.entry(kind).or_default() += 1;
        let where_ = square_label(*square).map(|l| format!("{l} {}", island(*square).unwrap_or_default()));
        markers.push(MarkerDef {
            id,
            scene_id,
            floor_id,
            category: kind.to_string(),
            name: name.clone(),
            coords,
            flag: Some(flag.clone()),
            spoiler: false,
            note: Some(where_.into_iter().chain(text).collect::<Vec<_>>().join(" · ")),
            when: BTreeMap::new(),
            icon: None,
            icon_rotate: None,
        });
    }

    let mut categories = Vec::new();
    for (id, name, color, svg) in CATEGORIES {
        let icon = format!("icons/{id}.svg");
        write_svg(&o.out.join(&icon), svg)?;
        categories.push(CategoryDef { id: id.to_string(), name: name.to_string(), color: Some(color.to_string()), icon: Some(icon), icon_done: None, place: false });
    }
    let manifest = PackManifest {
        id: GAME_ID.into(),
        name: "The Wind Waker HD".into(),
        game_id: GAME_ID.into(),
        version: Some(format!("gameatlas-pack-wwhd {}", env!("CARGO_PKG_VERSION"))),
        north: North::NegZ,
        categories,
        scenes,
        markers: None,
        player_name: Some("Link".into()),
        fit_zoom_offset: 0.0,
    };
    s.scenes = manifest.scenes.len();
    s.layers = manifest.scenes.iter().map(|sc| sc.layers.len()).sum();
    s.markers = markers.len();
    write_json(&o.out.join("manifest.json"), &manifest)?;
    write_json(&o.out.join("markers.json"), &markers)?;
    write_json(&o.out.join("stages.json"), &stages)?;
    Ok(s)
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::copy(from, to).with_context(|| format!("copying {}", from.display()))?;
    Ok(())
}

fn write_json<T: serde::Serialize>(path: &Path, v: &T) -> Result<()> {
    std::fs::write(path, serde_json::to_vec_pretty(v)?).with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_names() {
        assert_eq!(slug("Windfall Island - Chest in Jail"), "windfall-island-chest-in-jail");
        assert_eq!(slug("Mother & Child Isles - Inside Mother Isle"), "mother-child-isles-inside-mother-isle");
        let mut stages = Stages::new();
        stages.insert("kindan".into(), gameatlas_core::wwhd::StageInfo { square: 41, name: Some("Forbidden Woods".into()), ..Default::default() });
        stages.insert("Pnezumi".into(), gameatlas_core::wwhd::StageInfo { square: 11, name: Some("Windfall Island".into()), ..Default::default() });
        stages.insert("Xship".into(), gameatlas_core::wwhd::StageInfo { square: 0, name: None, ..Default::default() });
        let areas = BTreeMap::new();
        assert_eq!(stage_name("kinMB", &stages, &areas), "Forbidden Woods – mini-boss room");
        assert_eq!(stage_name("SirenB", &stages, &areas), "Tower of the Gods – boss room");
        assert_eq!(stage_name("Pnezumi", &stages, &areas), "Inside Windfall Island");
        assert_eq!(stage_name("Xship", &stages, &areas), "Inside (Xship)");
        let f = Floors { floors: vec![(Some("1F".into()), -FAR, 100.0), (Some("2F".into()), 100.0, FAR)] };
        assert_eq!((f.of(50.0).as_deref(), f.of(150.0).as_deref()), (Some("1F"), Some("2F")));
    }
}

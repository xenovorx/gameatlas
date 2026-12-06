//! Build the pack: map images from `UI/CustomTex/Map`, placed with `Game/MapCaptureInfo`, and markers from
//! `Banc/BancBasedResource/MapParam`.
//!
//! - `Game/MapMenuInfo` lists the map-menu areas (fields and dungeons) with their banc (map) names per age and their
//!   texture names. `Game/MapCaptureInfo` has one entry per menu area, in the same order: the top-down capture camera
//!   (`CameraPos` X/Z is the picture's centre, `Height` the world metres across its width). So a 2000x1440 picture
//!   covers `X ± Height/2` by `Z ± Height/2 * 1440/2000`, with world `-z` at the top.
//! - Dungeons draw one picture per floor (`<Dungeon>_<1F|B1|..>_*Main`); `MapParam`'s `Floor[i].TransY` gives each
//!   floor's height and `Room[n].Floor` the floors of room `n` (the `DungeonRoom` flag).
//! - Markers: chests (`TBox`), Gold Skulltulas (`CollectSign`), heart pieces (`CollectHeart`), exits and facilities.
//! - Progress flags: a chest sets `IsTreasureBoxOpen.<InstanceID>`. A heart piece's `Type` says which flag it has:
//!   2 its `GameDataHashName`, 1 (in a chest) `IsTreasureBoxOpen.<ActorHash>`, 0 the 64-bit key `ActorHash`. A Gold
//!   Skulltula sets the 64-bit key `InstanceID`.
//! - A field's `MapParam` may list a collectible for both ages when only one has it. Which age really has it comes
//!   from the actors placed in the `Banc/*/*_{Child,Adult}_*` files (`Hash` = the marker's `InstanceID`). One area's
//!   actors can sit in another's files (Lake Hylia's are not under its own name), so every file counts.

use crate::{bntx, byml, romfs::Romfs};
use anyhow::{Context, Result, bail};
use gameatlas_core::longshot::{GAME_ID, LongshotRules, RULES_FILE, SceneRules};
use gameatlas_protocol::{CategoryDef, LayerDef, MarkerDef, North, PackManifest, SceneDef};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const MENU: &str = "Game/MapMenuInfo/MapMenuInfo.game__ui__MapMenuInfo.bgyml";
const CAPTURE: &str = "Game/MapCaptureInfo/MapCaptureInfo.game__MapCaptureInfo.bgyml";
const MAP_PARAM: &str = "Banc/BancBasedResource/MapParam.byml.zs";
const TEX: &str = "UI/CustomTex/Map";
/// The UI's shared texture bank, which holds the map menu's icons (`MapIcon*`).
const UI_TEXTURES: &str = "UI/Layout2Archive/Common.Product.100.Nin_Ounce_NVN2.bntx.zs";

/// Map-menu icon and name of a facility, by `MapParam`'s `IconType` (matched through the facilities' flag names).
fn facility(icon_type: i64) -> (&'static str, &'static str) {
    match icon_type {
        1 => ("MapIconShopMask_00", "Happy Mask Shop"),
        3 => ("MapIconTraining_00", "Gerudo Training Ground"),
        4 => ("MapIconShopBombchu_00", "Bombchu Shop"),
        5 => ("MapIconMiniGameDampe_00", "Dampé's grave"),
        6 => ("MapIconMiniGameFrog_00", "Frogs"),
        7 => ("MapIconMiniGameArchery_00", "Horseback archery"),
        8 => ("MapIconMiniGameCocco_00", "Cucco lady"),
        9 => ("MapIconMiniGameEpona_00", "Horse race"),
        11 => ("MapIconGreatFairy_00", "Great Fairy Fountain"),
        13 => ("MapIconKokiriShop_00", "Kokiri Shop"),
        14 => ("MapIconGoronShop_00", "Goron Shop"),
        15 => ("MapIconZolaShop_00", "Zora Shop"),
        16 | 17 => ("MapIconShopMedicine_00", "Potion Shop"),
        18 | 19 => ("MapIconShopGeneral_00", "Bazaar"),
        20 | 21 => ("MapIconMiniGameTarget_00", "Shooting Gallery"),
        22 => ("MapIconMiniGameBowling_00", "Bombchu Bowling"),
        23 => ("MapIconShopTreasure_00", "Treasure Chest Shop"),
        24 => ("MapIconSign_00", "House of Skulltula"),
        26 => ("MapIconMiniGameDampe_01", "Dampé's gravedigging"),
        27 => ("MapIconMiniGameDiving_00", "Diving game"),
        28 => ("MapIconMiniGameFishing_00", "Fishing Pond"),
        29 => ("MapIconObaba_00", "Granny's Potion Shop"),
        30 => ("MapIconGhostShop_00", "Poe Collector"),
        31 => ("MapIconSkullKid_00", "Skull Kid"),
        32 => ("MapIconRunningRace_00", "Running Man"),
        33 => ("MapIconSurfaceFair_00", "Deku Scrub contest"),
        34 => ("MapIconMagicBean_00", "Magic bean seller"),
        35 => ("MapIconCarpenter_00", "Captured carpenter"),
        36 => ("MapIconCarpenter_01", "Captured carpenter"),
        37 => ("MapIconCarpenter_02", "Captured carpenter"),
        38 => ("MapIconCarpenter_03", "Captured carpenter"),
        _ => ("MapIconSign_00", ""),
    }
}

fn icon_path(name: &str) -> String {
    format!("icons/{name}.png")
}

/// Write the map-menu icons the markers use into `icons/`. Missing ones are reported, not fatal.
fn write_icons(fs: &Romfs, out: &Path, names: &BTreeSet<String>, summary: &mut Summary) -> Result<()> {
    std::fs::create_dir_all(out.join("icons"))?;
    let data = fs.read(UI_TEXTURES)?;
    let all = bntx::textures(&data)?;
    for name in names {
        match all.iter().find(|t| &t.name == name) {
            Some(ti) => bntx::write_png(&bntx::decode_texture(&data, ti)?, &out.join(icon_path(name)))?,
            None => summary.skipped.push(format!("icon {name}: not in the UI textures")),
        }
    }
    Ok(())
}
/// The y range of a floor reaches this far below its `TransY` (stairs, raised floors).
const FLOOR_SLACK: f64 = 2.0;

pub struct Options {
    /// Only build these scenes (all when empty).
    pub only: Vec<String>,
    /// Skip pictures that already exist.
    pub keep_images: bool,
}

#[derive(Default)]
pub struct Summary {
    pub scenes: usize,
    pub layers: usize,
    pub markers: usize,
    pub flags: usize,
    pub skipped: Vec<String>,
}

/// "HyruleField" -> "Hyrule Field", "InsideTheDekuTree" -> "Inside the Deku Tree".
pub fn words(name: &str) -> String {
    let fixed = name.replace("Hounted", "Haunted").replace("LostWood", "LostWoods");
    let chars: Vec<char> = fixed.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            continue;
        }
        if i > 0 {
            let p = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            let boundary = (c.is_uppercase() && (p.is_lowercase() || p.is_ascii_digit() || (p.is_uppercase() && next_lower)))
                || (c.is_ascii_digit() && p.is_alphabetic());
            if boundary && !out.ends_with(' ') {
                out.push(' ');
            }
        }
        out.push(c);
    }
    out.replace(" Of The ", " of the ").replace(" The ", " the ").replace(" Of ", " of ").trim().to_string()
}

fn floor_name(n: i64) -> String {
    if n >= 0 { format!("{}F", n + 1) } else { format!("B{}", -n) }
}

fn xz(v: &Value) -> Option<(f64, f64, f64)> {
    let a = v.as_array()?;
    Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?))
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// The hashes of the actors each age places, from every `Banc/<dir>/*_{Child,Adult}_*.bcett.byml.zs`.
fn age_actors(fs: &Romfs, romfs: &Path) -> Result<Ages> {
    let mut ages: Ages = [("child", BTreeSet::new()), ("adult", BTreeSet::new())];
    for dir in std::fs::read_dir(romfs.join("Banc")).context("listing Banc")? {
        let dir = dir?;
        if !dir.file_type()?.is_dir() {
            continue;
        }
        let dir_name = dir.file_name().to_string_lossy().into_owned();
        for file in std::fs::read_dir(dir.path())? {
            let name = file?.file_name().to_string_lossy().into_owned();
            let Some((_, ids)) = ages.iter_mut().find(|(era, _)| name.contains(&format!("_{}_", capitalize(era)))) else { continue };
            if !name.ends_with(".bcett.byml.zs") {
                continue;
            }
            let rel = format!("Banc/{dir_name}/{name}");
            let v = byml::parse(&fs.read(&rel)?).with_context(|| format!("parsing {rel}"))?;
            ids.extend(v["Actors"].as_array().into_iter().flatten().filter_map(|a| a["Hash"].as_u64()));
        }
    }
    Ok(ages)
}

type Ages = [(&'static str, BTreeSet<u64>); 2];

struct Ctx<'a> {
    fs: &'a Romfs,
    out: &'a Path,
    textures: BTreeSet<String>,
    ages: Ages,
    opts: &'a Options,
}

impl Ctx<'_> {
    /// Decode `<TEX>/<dir>/<name>.bntx.zs` into `layers/<name>.png` (once); returns the pack-relative path and size.
    fn picture(&self, dir: &str, name: &str) -> Result<(String, u32, u32)> {
        let rel = format!("layers/{name}.png");
        let dest = self.out.join(&rel);
        let data = self.fs.read(&format!("{TEX}/{dir}/{name}.bntx.zs"))?;
        let ti = bntx::info(&data)?;
        if !(self.opts.keep_images && dest.is_file()) {
            bntx::write_png(&bntx::decode(&data)?, &dest).with_context(|| format!("writing {rel}"))?;
        }
        Ok((rel, ti.width, ti.height))
    }
}

fn bounds(capture: &Value, w: u32, h: u32) -> Option<[[f64; 2]; 2]> {
    let (x, z, height) = (capture["CameraPos"]["X"].as_f64()?, capture["CameraPos"]["Z"].as_f64()?, capture["Height"].as_f64()?);
    let half_w = height / 2.0;
    let half_h = half_w * h as f64 / w as f64;
    Some([[x - half_w, z - half_h], [x + half_w, z + half_h]])
}

pub fn build(romfs: &Path, out: &Path, opts: &Options) -> Result<Summary> {
    let fs = Romfs::open(romfs)?;
    let menu = byml::parse(&fs.read(MENU)?)?;
    let capture = byml::parse(&fs.read(CAPTURE)?)?;
    let params = byml::parse(&fs.read(MAP_PARAM)?)?;
    let menu = menu["MapMenuParamArray"].as_array().context("MapMenuInfo: no MapMenuParamArray")?;
    let capture = capture["MapCaptureParamArray"].as_array().context("MapCaptureInfo: no MapCaptureParamArray")?;
    if capture.len() < menu.len() {
        bail!("MapCaptureInfo has {} entries for {} map-menu areas", capture.len(), menu.len());
    }
    std::fs::create_dir_all(out.join("layers")).with_context(|| format!("creating {}", out.display()))?;

    let mut textures = BTreeSet::new();
    for dir in ["Field", "Dungeon"] {
        for e in std::fs::read_dir(romfs.join(TEX).join(dir)).with_context(|| format!("listing {TEX}/{dir}"))? {
            let n = e?.file_name().to_string_lossy().into_owned();
            if let Some(stem) = n.strip_suffix(".bntx.zs") {
                textures.insert(format!("{dir}/{stem}"));
            }
        }
    }
    let ages = age_actors(&fs, romfs)?;
    let ctx = Ctx { fs: &fs, out, textures, ages, opts };

    let mut summary = Summary::default();
    let mut scenes: Vec<SceneDef> = Vec::new();
    let mut markers: Vec<MarkerDef> = Vec::new();
    let mut rules = LongshotRules::default();

    for (i, area) in menu.iter().enumerate() {
        let cap = &capture[i];
        let bancs: Vec<&str> = area["BancName"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let texs: Vec<&str> = area["TextureName"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let Some(&first) = bancs.first() else { continue };
        let is_dungeon = params[first]["MapMode"].as_i64() == Some(1) || cap["IsDungeon"].as_bool() == Some(true);
        let built = if is_dungeon {
            dungeon(&ctx, first, cap, &params[first], &mut markers, &mut rules)
        } else {
            field(&ctx, &bancs, &texs, cap, &params, &mut scenes, &mut markers, &mut rules).map(|_| None)
        };
        match built {
            Ok(Some(scene)) => scenes.push(scene),
            Ok(None) => {}
            Err(e) => summary.skipped.push(format!("{first}: {e:#}")),
        }
    }
    // Keep only what was asked for, and drop scenes without pictures.
    scenes.retain(|s| !s.layers.is_empty() && (opts.only.is_empty() || opts.only.contains(&s.id)));
    let ids: BTreeSet<&str> = scenes.iter().map(|s| s.id.as_str()).collect();
    markers.retain(|m| ids.contains(m.scene_id.as_str()));
    rules.scenes.retain(|k, _| ids.contains(k.as_str()));
    rules.save_flags = markers.iter().filter_map(|m| m.flag.clone()).collect();

    summary.scenes = scenes.len();
    summary.layers = scenes.iter().map(|s| s.layers.len()).sum();
    summary.markers = markers.len();
    summary.flags = rules.save_flags.len();

    let categories = vec![
        cat("chest", "Chests", "#b8732e", Some(("MapIconTreasure_00", "MapIconTreasure_01"))),
        cat("skulltula", "Gold Skulltulas", "#ffe14d", Some(("MapIconCollectSkullSign_00", "MapIconCollectSkullSignCheck_00"))),
        cat("heart", "Heart pieces", "#e46aa8", Some(("MapIconCollectHeartPiece_00", "MapIconCollectHeartPieceCheck_00"))),
        cat("exit", "Exits", "#4f9bd9", Some(("MapIconArrow_00", "MapIconArrow_00"))),
        cat("place", "Places", "#8fbf6a", Some(("MapIconSign_00", "MapIconSign_00"))),
    ];
    let mut icons: BTreeSet<String> = markers.iter().filter_map(|m| m.icon.clone()).collect();
    for c in &categories {
        icons.extend(c.icon.iter().chain(c.icon_done.iter()).cloned());
    }
    // Markers and categories name icons by texture; the pack refers to their pictures.
    let icons: BTreeSet<String> = icons.into_iter().map(|p| p.trim_start_matches("icons/").trim_end_matches(".png").to_string()).collect();
    if let Err(e) = write_icons(&fs, out, &icons, &mut summary) {
        summary.skipped.push(format!("icons: {e:#}"));
    }

    let manifest = PackManifest {
        id: GAME_ID.into(),
        name: "Ocarina of Time (Longshot)".into(),
        game_id: GAME_ID.into(),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        north: North::NegZ,
        categories,
        scenes,
        markers: None,
        player_name: Some("Link".into()),
        // The game's map pictures have wide empty margins: start one zoom step closer than "fit".
        fit_zoom_offset: 1.0,
    };
    write_json(&out.join("manifest.json"), &manifest)?;
    write_json(&out.join("markers.json"), &markers)?;
    write_json(&out.join(RULES_FILE), &rules)?;
    std::fs::write(
        out.join("README.txt"),
        "Built on this PC by gameatlas-pack-oot-longshot from your own copy of the game.\n\
         The pictures and positions come from the game's files: do not share or publish this folder.\n",
    )?;
    Ok(summary)
}

fn cat(id: &str, name: &str, color: &str, icons: Option<(&str, &str)>) -> CategoryDef {
    CategoryDef {
        id: id.into(),
        name: name.into(),
        color: Some(color.into()),
        icon: icons.map(|i| icon_path(i.0)),
        icon_done: icons.map(|i| icon_path(i.1)),
        place: matches!(id, "place" | "exit"),
    }
}

fn write_json<T: serde::Serialize>(path: &Path, v: &T) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// An overworld area: one scene, one picture per age (`when: {era}`) unless both ages share it.
#[allow(clippy::too_many_arguments)]
fn field(
    ctx: &Ctx,
    bancs: &[&str],
    texs: &[&str],
    cap: &Value,
    params: &Value,
    scenes: &mut Vec<SceneDef>,
    markers: &mut Vec<MarkerDef>,
    rules: &mut LongshotRules,
) -> Result<()> {
    let eras = ["child", "adult"];
    // (scene id, era, banc, texture)
    let mut parts = Vec::new();
    for (age, era) in eras.iter().enumerate() {
        let (Some(&banc), Some(&tex)) = (bancs.get(age), texs.get(age)) else { continue };
        if tex.is_empty() || !ctx.textures.contains(&format!("Field/{tex}")) {
            continue;
        }
        let scene = gameatlas_core::longshot::split_map(banc).0.to_string();
        parts.push((scene, *era, banc, tex));
    }
    // A scene an earlier area already drew (GanonCastle is both the castle grounds' adult map and an area of its
    // own) keeps the earlier pictures.
    let drawn: BTreeSet<String> = scenes.iter().map(|s| s.id.clone()).collect();
    parts.retain(|p| !drawn.contains(&p.0));
    for (scene_id, era, banc, tex) in &parts {
        let shared = parts.iter().filter(|p| &p.0 == scene_id).count() > 1;
        let when: BTreeMap<String, Value> = if shared { BTreeMap::from([("era".into(), json!(era))]) } else { BTreeMap::new() };
        let existing = scenes.iter().position(|s| &s.id == scene_id);
        let (image, w, h) = ctx.picture("Field", tex)?;
        let layer = LayerDef {
            id: tex.to_string(),
            floor_id: None,
            name: Some(if shared { capitalize(era) } else { words(scene_id) }),
            image,
            world_bounds: bounds(cap, w, h).context("capture entry has no camera")?,
            y_range: None,
            when: when.clone(),
            overlays: Vec::new(),
        };
        match existing {
            Some(i) => scenes[i].layers.push(layer),
            None => scenes.push(SceneDef { id: scene_id.clone(), name: words(scene_id), layers: vec![layer] }),
        }
        let p = &params[*banc];
        let rule = rules.scenes.entry(scene_id.clone()).or_default();
        // Also for a scene with one picture for both ages (Gerudo's Fortress): its actors can still differ.
        field_markers(scene_id, p, &when, &ctx.ages, markers, rule);
    }
    Ok(())
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn marker(scene: &str, floor: Option<&str>, category: &str, name: String, pos: (f64, f64, f64), id: String) -> MarkerDef {
    MarkerDef {
        id,
        scene_id: scene.into(),
        floor_id: floor.map(str::to_string),
        category: category.into(),
        name,
        coords: [round2(pos.0), round2(pos.1), round2(pos.2)],
        flag: None,
        spoiler: false,
        note: None,
        when: BTreeMap::new(),
        icon: None,
        icon_rotate: None,
    }
}

/// Give a marker the 32-bit flag `name`, which the collector also reads live while in the scene.
fn live_flag(m: &mut MarkerDef, name: String, rule: &mut SceneRules) {
    let flag = format!("gd:{name}");
    rule.flags.insert(name, flag.clone());
    m.flag = Some(flag);
}

fn heart(scene: &str, floor: Option<&str>, h: &Value, rule: &mut SceneRules) -> Option<MarkerDef> {
    let pos = xz(&h["Trans"])?;
    let id = format!("heart-{}", h["InstanceID"].as_u64().unwrap_or(0));
    let mut m = marker(scene, floor, "heart", "Heart piece".into(), pos, id);
    let actor = h["ActorHash"].as_u64().filter(|&a| a != 0);
    let name = h["GameDataHashName"].as_str().filter(|n| !n.is_empty());
    match (h["Type"].as_i64(), name, actor) {
        // In a chest.
        (Some(1), _, Some(a)) => live_flag(&mut m, format!("IsTreasureBoxOpen.{a}"), rule),
        (Some(0), _, Some(a)) => m.flag = Some(format!("b64:{a}")),
        (_, Some(n), _) => live_flag(&mut m, n.to_string(), rule),
        _ => {}
    }
    m.note = name.map(|n| words(n).replace(" Is Get Heart Piece", "").replace(" Get Heart Piece", ""));
    m.spoiler = h["IsInvisible"].as_bool() == Some(true);
    Some(m)
}

fn chest(scene: &str, floor: Option<&str>, name: String, t: &Value, fallback: String, rule: &mut SceneRules) -> Option<MarkerDef> {
    let pos = xz(&t["Trans"])?;
    let instance = t["InstanceID"].as_u64();
    let mut m = marker(scene, floor, "chest", name, pos, format!("tbox-{}", instance.map_or(fallback, |i| i.to_string())));
    if let Some(i) = instance {
        live_flag(&mut m, format!("IsTreasureBoxOpen.{i}"), rule);
    }
    Some(m)
}

fn skulltula(scene: &str, floor: Option<&str>, s: &Value, fallback: u64) -> Option<MarkerDef> {
    let pos = xz(&s["Trans"])?;
    let instance = s["InstanceID"].as_u64();
    let id = format!("gs-{}", instance.unwrap_or(fallback));
    let mut m = marker(scene, floor, "skulltula", "Gold Skulltula".into(), pos, id);
    m.flag = instance.map(|i| format!("b64:{i}"));
    if s["IsInBox"].as_bool() == Some(true) {
        m.note = Some("Hidden: break or uncover something to find it".into());
    }
    Some(m)
}

/// `when` for a collectible by the ages that place its actor: one age only, or any (both). `None` if neither does.
fn actor_when(ages: &[(&str, BTreeSet<u64>)], id: u64) -> Option<BTreeMap<String, Value>> {
    let found: Vec<&str> = ages.iter().filter(|(_, ids)| ids.contains(&id)).map(|(era, _)| *era).collect();
    match found[..] {
        [] => None,
        [era] => Some(BTreeMap::from([("era".into(), json!(era))])),
        _ => Some(BTreeMap::new()),
    }
}

fn field_markers(scene: &str, p: &Value, when: &BTreeMap<String, Value>, ages: &[(&str, BTreeSet<u64>)], out: &mut Vec<MarkerDef>, rule: &mut SceneRules) {
    let mut add = |mut m: MarkerDef| {
        // Collectible ids end in the actor's hash.
        let by_actor = if matches!(m.category.as_str(), "heart" | "skulltula" | "chest") {
            m.id.rsplit('-').next().and_then(|n| n.parse().ok()).and_then(|id| actor_when(ages, id))
        } else {
            None
        };
        // Both ages usually share a marker: keep one, valid for both. Collectibles are the same only with the same id
        // (the two frog-song heart pieces share a spot); places and exits when they share a spot.
        let collectible = matches!(m.category.as_str(), "heart" | "skulltula" | "chest");
        if let Some(prev) = out.iter_mut().find(|o| {
            let same_spot = (o.coords[0] - m.coords[0]).abs() < 1.0 && (o.coords[2] - m.coords[2]).abs() < 1.0;
            o.scene_id == m.scene_id && o.category == m.category && if collectible { o.id == m.id } else { same_spot }
        }) {
            // Listed by both ages: valid for every age either listing is.
            if prev.when != *by_actor.as_ref().unwrap_or(&m.when) {
                prev.when.clear();
            }
            return;
        }
        m.when = by_actor.unwrap_or_else(|| when.clone());
        out.push(m);
    };
    for h in p["CollectHeartAll"].as_array().into_iter().flatten() {
        if let Some(m) = heart(scene, None, h, rule) {
            add(m);
        }
    }
    for (i, s) in p["CollectSignAll"].as_array().into_iter().flatten().enumerate() {
        if let Some(m) = skulltula(scene, None, s, i as u64) {
            add(m);
        }
    }
    for t in p["TBox"].as_array().into_iter().flatten() {
        if let Some(m) = chest(scene, None, "Chest".into(), t, "0".into(), rule) {
            add(m);
        }
    }
    for e in p["EntranceAnchor"].as_array().into_iter().flatten() {
        let (Some(pos), Some(to)) = (xz(&e["Trans"]), e["Location"].as_str()) else { continue };
        if e["IsVisible"].as_bool() == Some(false) || to.is_empty() {
            continue;
        }
        let mut m = marker(scene, None, "exit", format!("To {}", words(to)), pos, format!("exit-{}", e["InstanceID"].as_u64().unwrap_or(0)));
        // The map's own arrow direction (counter-clockwise degrees; 0 points up).
        m.icon_rotate = e["IconRotate"].as_f64().map(|r| (360.0 - r) % 360.0);
        add(m);
    }
    for f in p["Facility"].as_array().into_iter().flatten() {
        let (Some(pos), Some(name)) = (xz(&f["Trans"]), f["GameDataHashName"].as_str()) else { continue };
        let (icon, known) = facility(f["IconType"].as_i64().unwrap_or(-1));
        let label = if known.is_empty() {
            let l = name.rsplit_once("_FirstTalk").map(|(a, _)| a).unwrap_or(name);
            words(l.split_once('_').map(|(_, b)| b).unwrap_or(l))
        } else {
            known.to_string()
        };
        let mut m = marker(scene, None, "place", label, pos, format!("place-{}", f["InstanceID"].as_u64().unwrap_or(0)));
        m.icon = Some(icon_path(icon));
        add(m);
    }
}

/// A dungeon: one scene, one layer per floor.
fn dungeon(ctx: &Ctx, name: &str, cap: &Value, p: &Value, markers: &mut Vec<MarkerDef>, rules: &mut LongshotRules) -> Result<Option<SceneDef>> {
    let floors = p["Floor"].as_array().context("MapParam: no floors")?;
    let min = p["MinFloor"].as_i64().unwrap_or(0);
    let names: Vec<String> = (0..floors.len() as i64).map(|i| floor_name(min + i)).collect();
    let heights: Vec<f64> = floors.iter().map(|f| f["TransY"].as_f64().unwrap_or(0.0)).collect();
    let rule = rules.scenes.entry(name.to_string()).or_default();
    let mut layers = Vec::new();
    for (i, floor) in names.iter().enumerate() {
        // The floor's base picture: `_Main`, else the first state / water level (`State00`, `Lv1`).
        let prefix = format!("Dungeon/{name}_{floor}_");
        // Exact `_Main` first: `.min()` alone would pick `…_Lv1_Main` over `…_Main` ('L' < 'M').
        let exact = format!("{prefix}Main");
        let Some(tex) = ctx
            .textures
            .get(&exact)
            .or_else(|| ctx.textures.iter().filter(|t| t.starts_with(&prefix) && t.ends_with("_Main")).min())
        else {
            continue;
        };
        let stem = tex.trim_start_matches("Dungeon/");
        let (image, w, h) = ctx.picture("Dungeon", stem)?;
        let lo = if i == 0 { -100_000.0 } else { heights[i] - FLOOR_SLACK };
        let hi = if i + 1 == names.len() { 100_000.0 } else { heights[i + 1] - FLOOR_SLACK };
        layers.push(LayerDef {
            id: format!("{name}-{floor}"),
            floor_id: Some(floor.clone()),
            name: Some(floor.clone()),
            image,
            world_bounds: bounds(cap, w, h).context("capture entry has no camera")?,
            y_range: Some([round2(lo), round2(hi)]),
            when: BTreeMap::new(),
            overlays: Vec::new(),
        });
        let f = &floors[i];
        let fid = Some(floor.as_str());
        for (n, t) in f["TBox"].as_array().into_iter().flatten().enumerate() {
            markers.extend(chest(name, fid, "Chest".into(), t, n.to_string(), rule));
        }
        for (n, s) in f["CollectSign"].as_array().into_iter().flatten().enumerate() {
            markers.extend(skulltula(name, fid, s, n as u64));
        }
        for h in f["CollectHeart"].as_array().into_iter().flatten() {
            if let Some(m) = heart(name, fid, h, rule) {
                markers.push(m);
            }
        }
    }
    rule.rooms = p["Room"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| r["Floor"].as_array().into_iter().flatten().filter_map(Value::as_i64).filter_map(|i| names.get(i as usize).cloned()).collect())
        .collect();
    if layers.is_empty() {
        return Ok(None);
    }
    Ok(Some(SceneDef { id: name.to_string(), name: words(name), layers }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_collectible_gets_the_age_that_places_it() {
        let ages = [("child", BTreeSet::from([1, 3])), ("adult", BTreeSet::from([2, 3]))];
        // Both ages' MapParam list all of them.
        let signs: Vec<Value> = (1..=4).map(|i| json!({"InstanceID": i, "Trans": [i * 10, 0, 0]})).collect();
        let p = json!({"CollectSignAll": signs});
        let (mut out, mut rule) = (Vec::new(), SceneRules::default());
        for era in ["child", "adult"] {
            let when = BTreeMap::from([("era".to_string(), json!(era))]);
            field_markers("S", &p, &when, &ages, &mut out, &mut rule);
        }
        let eras: Vec<Option<&str>> = out.iter().map(|m| m.when.get("era").and_then(Value::as_str)).collect();
        assert_eq!(eras, [Some("child"), Some("adult"), None, None]);
    }

    #[test]
    fn collectible_flags() {
        let (mut out, mut rule) = (Vec::new(), SceneRules::default());
        let at = |x: i64| json!([x, 0, 0]);
        // Two heart pieces on one spot (the two frog songs) stay two markers.
        let p = json!({
            "TBox": [{"InstanceID": 11, "Trans": at(0)}],
            "CollectSignAll": [{"InstanceID": 22, "Trans": at(10)}],
            "CollectHeartAll": [
                {"InstanceID": 1, "ActorHash": 101, "Type": 0, "Trans": at(20)},
                {"InstanceID": 2, "ActorHash": 102, "Type": 1, "Trans": at(30)},
                {"InstanceID": 3, "ActorHash": 0, "Type": 2, "GameDataHashName": "SunSong", "Trans": at(40)},
                {"InstanceID": 4, "ActorHash": 0, "Type": 2, "GameDataHashName": "StormSong", "Trans": at(40)},
            ],
        });
        field_markers("S", &p, &BTreeMap::new(), &[], &mut out, &mut rule);
        let flags: Vec<&str> = out.iter().filter_map(|m| m.flag.as_deref()).collect();
        assert_eq!(flags, ["b64:101", "gd:IsTreasureBoxOpen.102", "gd:SunSong", "gd:StormSong", "b64:22", "gd:IsTreasureBoxOpen.11"]);
        assert_eq!(out.len(), 6);
        assert_eq!(rule.flags.keys().collect::<Vec<_>>(), ["IsTreasureBoxOpen.102", "IsTreasureBoxOpen.11", "StormSong", "SunSong"]);
    }

    #[test]
    fn readable_names() {
        assert_eq!(words("HyruleField"), "Hyrule Field");
        assert_eq!(words("InsideTheDekuTree"), "Inside the Deku Tree");
        assert_eq!(words("HountedWasteland"), "Haunted Wasteland");
        assert_eq!(words("BottomOfTheWell"), "Bottom of the Well");
        assert_eq!(words("HappyMaskShop"), "Happy Mask Shop");
        assert_eq!(words("MiniGame_BombchuBowling"), "Mini Game Bombchu Bowling");
    }

    #[test]
    fn floors_and_bounds() {
        assert_eq!(floor_name(0), "1F");
        assert_eq!(floor_name(-2), "B2");
        // Hyrule Field's capture (checked against its exits on the picture, 2026-11-29).
        let cap = json!({"CameraPos": {"X": -23.0, "Y": 200.0, "Z": 197.0}, "Height": 736.0});
        let b = bounds(&cap, 2000, 1440).unwrap().map(|p| p.map(round2));
        assert_eq!(b, [[-391.0, -67.96], [345.0, 461.96]]);
    }
}

//! The in-game map: `Game_Map_Hornet` in `maps_assets_all.bundle` → areas (`Bone`, `Dock`, …) → rooms with a
//! `GameMapScene` (one per scene, or several parts: `Bone_01c`, `Bone_01c_top`, `Bone_01c_bot`), plus pins
//! (`MapPin`: benches, bellways, tubes, shops, and under `Flea Tracker Markers` one pin per flea, named after its
//! save bool `SavedFlea_<Scene>`). Room pictures are in `hornet_map(_patch).spriteatlas.bundle`.
//!
//! A room's bounds are its `BoundsSprite` (the `fullSprite` for rooms that start rough, else the renderer's)
//! × its scale, centred on the room (all map sprites have a centre pivot, 100 px per unit). A scene's rectangle
//! is its own room's (named exactly like the scene), else the union of its parts; a scene position becomes a
//! map position by the compass formula `map = rect_centre − size/2 + scene_pos / tilemap × size`. (Checked on
//! 1.0.29315: the own room fits the tilemap's shape better than the union, e.g. `Abyss_09`, whose `_ascent`
//! part reaches far outside it.)

use crate::bundles::Bundles;
use crate::scene::{self, Behaviour};
use anyhow::{Context, Result};
use gameatlas_unity::{Assets, Image, ObjRef, PPtr};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const ROOT: &str = "Game_Map_Hornet";

/// `GameMapScene.initialState`: 0 full, 1 rough (drawn with the `_rough` sprite until mapped), 2 hidden.
pub const ROUGH: i64 = 1;

#[derive(Debug, Clone)]
pub struct Room {
    /// The room object's name: the scene's name, or the scene's name plus a part suffix (`_top`, `_2`, …).
    pub name: String,
    pub area: String,
    /// Map units, relative to `Game_Map_Hornet`.
    pub center: [f64; 2],
    /// Bounds size in map units (sprite size × scale); zero for rooms with no sprite.
    pub size: [f64; 2],
    pub state: i64,
    /// The sprite drawn for this room (its bounds sprite).
    pub sprite: Option<ObjRef>,
}

impl Room {
    pub fn rect(&self) -> [f64; 4] {
        [self.center[0] - self.size[0] / 2.0, self.center[1] - self.size[1] / 2.0, self.center[0] + self.size[0] / 2.0, self.center[1] + self.size[1] / 2.0]
    }
}

#[derive(Debug, Clone)]
pub struct Pin {
    /// The pin object's name without a ` (n)` copy number: `Bench Pin`, `Bellway Pin`, `SavedFlea_Bone_06`, …
    pub kind: String,
    /// The object the pin sits under (a room, or a region under `Flea Tracker Markers`).
    pub parent: String,
    pub area: String,
    pub pos: [f64; 2],
    /// The picture the map shows for it.
    pub sprite: Option<gameatlas_unity::ObjRef>,
}

/// A scene's place on the map: the union of its room parts.
#[derive(Debug, Clone)]
pub struct SceneRect {
    pub center: [f64; 2],
    pub size: [f64; 2],
    pub area: String,
    pub parts: Vec<String>,
}

pub struct GameMap {
    pub rooms: Vec<Room>,
    pub pins: Vec<Pin>,
    /// Scene name (as the game spells it) → rectangle.
    pub scenes: BTreeMap<String, SceneRect>,
}

/// Which scene a room object belongs to: its own name if that is a scene, else its name with trailing `_part`
/// pieces taken off until it is one (`Ward_01_mid_right` → `Ward_01`). `scenes` holds lower-case names.
pub fn owner(room: &str, scenes: &HashSet<String>) -> Option<String> {
    let mut n = room.trim();
    loop {
        if scenes.contains(&n.to_ascii_lowercase()) {
            return Some(n.to_string());
        }
        n = &n[..n.rfind('_')?];
    }
}

fn strip_copy(name: &str) -> &str {
    // "Bench Pin (3)" → "Bench Pin"
    match name.rfind(" (") {
        Some(i) if name.ends_with(')') && name[i + 2..name.len() - 1].chars().all(|c| c.is_ascii_digit()) => &name[..i],
        _ => name,
    }
}

fn union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// Load the map bundle, its sprite atlases and the MonoScripts, and read `Game_Map_Hornet`.
/// `scene_names` = every scene (lower case), to tell scenes from parts.
pub fn read(b: &Bundles, a: &mut Assets, scene_names: &HashSet<String>) -> Result<GameMap> {
    let path = b.aa.join("maps_assets_all.bundle");
    let file = *b.load(a, &path)?.first().context("maps_assets_all.bundle: no asset file")?;
    b.load_deps(a, file, |n| n.contains("spriteatlas"))?;
    let want: HashSet<&str> = ["GameMapScene", "MapPin"].into();
    let scan = scene::scan_file(a, file, &want, &want)?;
    let root = a.scene_objects(file)?.into_iter().find(|o| o.name == ROOT && !o.path.contains('/')).with_context(|| format!("no {ROOT} in the map bundle"))?;
    let origin = root.position();
    let rel = |p: [f64; 2]| [p[0] - origin[0], p[1] - origin[1]];
    let prefix = format!("{ROOT}/");
    let area_of = |path: &str| path.strip_prefix(&prefix).and_then(|p| p.split('/').next()).unwrap_or_default().to_string();

    let mut rooms = Vec::new();
    let mut pins = Vec::new();
    for bh in scan.behaviours.iter().filter(|bh| bh.path.starts_with(&prefix)) {
        match bh.script.as_str() {
            "GameMapScene" => rooms.push(room(a, file, bh, area_of(&bh.path), rel(bh.pos))?),
            "MapPin" => {
                let parent = bh.path.rsplit('/').nth(1).unwrap_or_default().to_string();
                let sprite = a.renderer_sprite(bh.game_object).ok().flatten();
                pins.push(Pin { kind: strip_copy(&bh.name).to_string(), parent, area: area_of(&bh.path), pos: rel(bh.pos), sprite });
            }
            _ => {}
        }
    }

    // Scene → (rectangle, area, parts, how the rectangle was found: 2 = the scene's own room, 1 = union of
    // parts with a sprite, 0 = a sprite-less room's point).
    let mut rects: BTreeMap<String, ([f64; 4], String, Vec<String>, u8)> = BTreeMap::new();
    for r in &rooms {
        let Some(scene) = owner(&r.name, scene_names) else { continue };
        let rank = if r.size[0] <= 0.0 || r.size[1] <= 0.0 { 0 } else if r.name.trim() == scene { 2 } else { 1 };
        let e = rects.entry(scene).or_insert_with(|| (r.rect(), r.area.clone(), Vec::new(), rank));
        if rank > e.3 {
            (e.0, e.1, e.3) = (r.rect(), r.area.clone(), rank);
        } else if rank == 1 && e.3 == 1 {
            e.0 = union(e.0, r.rect());
        }
        e.2.push(r.name.clone());
    }
    let scenes = rects
        .into_iter()
        .map(|(name, (rc, area, parts, _))| {
            (name, SceneRect { center: [(rc[0] + rc[2]) / 2.0, (rc[1] + rc[3]) / 2.0], size: [rc[2] - rc[0], rc[3] - rc[1]], area, parts })
        })
        .collect();
    Ok(GameMap { rooms, pins, scenes })
}

fn room(a: &Assets, file: usize, bh: &Behaviour, area: String, center: [f64; 2]) -> Result<Room> {
    let v = bh.fields.as_ref().context("GameMapScene without fields")?;
    let state = v.i64_of("initialState").unwrap_or(0);
    let full: Option<PPtr> = v.pptr_of("fullSprite").ok().filter(|p| !p.is_null());
    let renderer = a.renderer_sprite(bh.game_object)?;
    let full = full.and_then(|p| a.resolve(file, p));
    let sprite = if state == ROUGH { full.or(renderer) } else { renderer.or(full) };
    let size = match sprite {
        Some(s) => {
            let sz = a.sprite(s)?.size();
            [sz[0] * bh.scale[0], sz[1] * bh.scale[1]]
        }
        None => [0.0, 0.0],
    };
    Ok(Room { name: bh.name.clone(), area, center, size, state, sprite })
}

impl GameMap {
    /// A scene's rectangle; a variant of a scene (`Aqueduct_05_festival`, `Bone_East_08_boss_beastfly`) that has
    /// no room of its own uses its base scene's.
    pub fn scene(&self, name: &str) -> Option<&SceneRect> {
        let mut n = name;
        loop {
            if let Some(r) = self.scenes.get(n) {
                return Some(r);
            }
            n = &n[..n.rfind('_')?];
        }
    }

    /// The rectangle every drawn room covers, map units: min x, min y, max x, max y.
    pub fn bounds(&self) -> [f64; 4] {
        self.rooms.iter().filter(|r| r.sprite.is_some()).fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, r| union(b, r.rect()))
    }
}

/// The game's compass formula (also in the collector).
pub fn project(center: [f64; 2], size: [f64; 2], tilemap: [u32; 2], pos: [f64; 2]) -> [f64; 2] {
    [
        center[0] - size[0] / 2.0 + pos[0] / f64::from(tilemap[0].max(1)) * size[0],
        center[1] - size[1] / 2.0 + pos[1] / f64::from(tilemap[1].max(1)) * size[1],
    ]
}

// --- Drawing (the same method as gameatlas-pack-hollow-knight's map.rs) ---

/// Over-composite `src` (straight alpha) onto `dst` at (`x`, `y`) from the top left.
fn over(dst: &mut Image, src: &Image, x: i64, y: i64) {
    for sy in 0..src.height as i64 {
        let dy = y + sy;
        if dy < 0 || dy >= dst.height as i64 {
            continue;
        }
        for sx in 0..src.width as i64 {
            let dx = x + sx;
            if dx < 0 || dx >= dst.width as i64 {
                continue;
            }
            let s = ((sy * src.width as i64 + sx) * 4) as usize;
            let d = ((dy * dst.width as i64 + dx) * 4) as usize;
            let sa = u32::from(src.rgba[s + 3]);
            if sa == 0 {
                continue;
            }
            for c in 0..3 {
                dst.rgba[d + c] = ((u32::from(src.rgba[s + c]) * sa + u32::from(dst.rgba[d + c]) * (255 - sa)) / 255) as u8;
            }
            dst.rgba[d + 3] = (sa + u32::from(dst.rgba[d + 3]) * (255 - sa) / 255) as u8;
        }
    }
}

/// Nearest-neighbour resize (room scales are within a few per cent of 1).
fn resize(img: &Image, w: u32, h: u32) -> Image {
    if (img.width, img.height) == (w, h) {
        return img.clone();
    }
    let mut out = Image::new(w.max(1), h.max(1));
    for y in 0..out.height {
        for x in 0..out.width {
            let sx = (u64::from(x) * u64::from(img.width) / u64::from(out.width)) as u32;
            let sy = (u64::from(y) * u64::from(img.height) / u64::from(out.height)) as u32;
            let i = ((y * out.width + x) * 4) as usize;
            out.rgba[i..i + 4].copy_from_slice(&img.pixel(sx, sy));
        }
    }
    out
}

/// A sprite's full-size picture, decoding each atlas page once.
struct SpriteCache<'a> {
    a: &'a Assets,
    pages: HashMap<ObjRef, Image>,
}

impl SpriteCache<'_> {
    fn image(&mut self, s: ObjRef) -> Result<Image> {
        let info = self.a.sprite(s)?;
        let tex = info.texture.with_context(|| format!("sprite {}: texture not loaded", info.name))?;
        if !self.pages.contains_key(&tex) {
            let img = self.a.texture(tex)?;
            self.pages.insert(tex, img);
        }
        let page = &self.pages[&tex];
        let [x, y, w, h] = info.texture_rect.map(|f| f.round().max(0.0) as u32);
        let mut out = page.crop(x, page.height.saturating_sub(y + h), w, h);
        if info.packed() {
            match info.packing_rotation() {
                1 => out.flip_horizontal(),
                2 => out.flip_vertical(),
                3 => {
                    out.flip_horizontal();
                    out.flip_vertical();
                }
                4 => out = out.rotate_cw(),
                _ => {}
            }
        }
        let (fw, fh) = (info.rect[2].round().max(1.0) as u32, info.rect[3].round().max(1.0) as u32);
        if (out.width, out.height) == (fw, fh) {
            return Ok(out);
        }
        let mut full = Image::new(fw, fh);
        let ox = info.texture_rect_offset[0].round().max(0.0) as u32;
        let oy = fh.saturating_sub(info.texture_rect_offset[1].round().max(0.0) as u32 + out.height);
        full.blit(&out, ox, oy);
        Ok(full)
    }
}

/// The whole map as one picture, `px` pixels per map unit, on a dark background, covering `bounds`.
/// Hidden rooms (alternative versions, rooms revealed later) are drawn first, the others over them.
pub fn draw(a: &Assets, map: &GameMap, bounds: [f64; 4], px: f64, warnings: &mut Vec<String>) -> Result<Image> {
    let w = ((bounds[2] - bounds[0]) * px).ceil() as u32;
    let h = ((bounds[3] - bounds[1]) * px).ceil() as u32;
    let mut img = Image::new(w, h);
    for p in img.rgba.chunks_mut(4) {
        p.copy_from_slice(&[14, 16, 22, 255]);
    }
    let mut cache = SpriteCache { a, pages: HashMap::new() };
    let mut order: Vec<&Room> = map.rooms.iter().filter(|r| r.sprite.is_some()).collect();
    order.sort_by_key(|r| r.state != 2);
    for r in order {
        let pic = match cache.image(r.sprite.unwrap()) {
            Ok(p) => p,
            Err(e) => {
                warnings.push(format!("room {}: {e:#}", r.name));
                continue;
            }
        };
        let [x0, _, x1, y1] = r.rect();
        let pic = resize(&pic, ((x1 - x0) * px).round().max(1.0) as u32, (r.size[1] * px).round().max(1.0) as u32);
        over(&mut img, &pic, ((x0 - bounds[0]) * px).round() as i64, ((bounds[3] - y1) * px).round() as i64);
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_belong_to_their_scene() {
        let scenes: HashSet<String> = ["bone_01c", "ward_01", "song_11", "abyss_03"].iter().map(|s| s.to_string()).collect();
        assert_eq!(owner("Bone_01c_top", &scenes).as_deref(), Some("Bone_01c"));
        assert_eq!(owner("Ward_01_mid_right", &scenes).as_deref(), Some("Ward_01"));
        assert_eq!(owner("Song_11_3", &scenes).as_deref(), Some("Song_11"));
        assert_eq!(owner("Abyss_03_bell_broken", &scenes).as_deref(), Some("Abyss_03"));
        assert_eq!(owner("Bone_01c", &scenes).as_deref(), Some("Bone_01c"));
        assert_eq!(owner("Dust_10b", &scenes), None);
    }

    #[test]
    fn copy_numbers_are_dropped() {
        assert_eq!(strip_copy("Bench Pin (3)"), "Bench Pin");
        assert_eq!(strip_copy("SavedFlea_Bone_06"), "SavedFlea_Bone_06");
        assert_eq!(strip_copy("Pin (old)"), "Pin (old)");
    }

    #[test]
    fn compass_formula() {
        let p = project([0.0, 0.0], [2.0, 1.0], [100, 50], [0.0, 50.0]);
        assert_eq!(p, [-1.0, 0.5]);
        let p = project([3.0, 4.0], [1.98, 0.91], [198, 91], [99.0, 45.5]);
        assert!((p[0] - 3.0).abs() < 1e-9 && (p[1] - 4.0).abs() < 1e-9);
    }
}

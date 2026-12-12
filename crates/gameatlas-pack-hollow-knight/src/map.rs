//! The in-game map: `Game_Map` in `resources.assets` → areas → rooms (one per scene, named after it, plus `_b`,
//! `_right`… pieces for other states) and pins (benches, stags, trams, hot springs). Positions are in map units
//! relative to `Game_Map` (area local position + room local position), as the game's `GameMap` works them out.
//!
//! A scene position becomes a map position the way `GameMap.Update` places the compass:
//! `map = room_center − size/2 + scene_pos / tilemap × size`, `size` = the room sprite's size (pixels / 100).

use anyhow::{Context, Result};
use gameatlas_unity::{Assets, Image, ObjRef, SpriteCache, class};

#[derive(Debug, Clone)]
pub struct Room {
    /// The room object's name: the scene's name for the main piece.
    pub name: String,
    pub area: String,
    /// Map units, relative to `Game_Map`.
    pub center: [f64; 2],
    /// The sprite's size in map units (what the game uses for the compass).
    pub size: [f64; 2],
    pub scale: [f64; 2],
    /// The full sprite (a `RoughMapRoom`'s `fullSprite`), else the renderer's.
    pub sprite: ObjRef,
    pub pivot: [f64; 2],
}

#[derive(Debug, Clone)]
pub struct Pin {
    /// The pin's sprite: `pin_bench`, `pin_stag_station`, `pin_tram_location`, `pin_spa`, …
    pub kind: String,
    pub room: String,
    pub area: String,
    pub pos: [f64; 2],
}

pub struct GameMap {
    pub rooms: Vec<Room>,
    pub pins: Vec<Pin>,
}

impl GameMap {
    /// The main room of a scene (named exactly like it).
    pub fn room(&self, scene: &str) -> Option<&Room> {
        self.rooms.iter().find(|r| r.name == scene)
    }

    /// Map position of a scene position, if the scene has a room and its tilemap size is known.
    pub fn project(&self, scene: &str, tilemap: [u32; 2], pos: [f64; 2]) -> Option<[f64; 2]> {
        let r = self.room(scene)?;
        Some(project(r.center, r.size, tilemap, pos))
    }

    /// The rectangle every room covers, map units: min x, min y, max x, max y.
    pub fn bounds(&self) -> [f64; 4] {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for r in &self.rooms {
            let [x0, y0, x1, y1] = r.drawn_rect();
            b = [b[0].min(x0), b[1].min(y0), b[2].max(x1), b[3].max(y1)];
        }
        b
    }
}

impl Room {
    /// Where the sprite is drawn, map units: min x, min y, max x, max y.
    pub fn drawn_rect(&self) -> [f64; 4] {
        let w = self.size[0] * self.scale[0];
        let h = self.size[1] * self.scale[1];
        let x0 = self.center[0] - self.pivot[0] * w;
        let y0 = self.center[1] - self.pivot[1] * h;
        [x0, y0, x0 + w, y0 + h]
    }
}

/// The game's compass formula (also in the collector).
pub fn project(center: [f64; 2], size: [f64; 2], tilemap: [u32; 2], pos: [f64; 2]) -> [f64; 2] {
    [
        center[0] - size[0] / 2.0 + pos[0] / f64::from(tilemap[0].max(1)) * size[0],
        center[1] - size[1] / 2.0 + pos[1] / f64::from(tilemap[1].max(1)) * size[1],
    ]
}

fn local(a: &Assets, go: ObjRef) -> Result<([f64; 2], [f64; 2], Vec<ObjRef>)> {
    let t = a.transform(a.transform_of(go)?)?;
    let children = t
        .children
        .iter()
        .filter_map(|c| a.resolve(go.file, *c))
        .filter_map(|ct| a.transform(ct).ok().and_then(|t| a.resolve(go.file, t.game_object)))
        .collect();
    Ok(([t.local_position[0], t.local_position[1]], [t.local_scale[0], t.local_scale[1]], children))
}

/// `RoughMapRoom` after `m_Name`: `fullSprite` (PPtr) first.
fn full_sprite(a: &Assets, go: ObjRef) -> Option<ObjRef> {
    let g = a.game_object(go).ok()?;
    for c in g.components.iter().filter_map(|p| a.resolve(go.file, *p)) {
        if a.info(c)?.class_id != class::MONO_BEHAVIOUR || a.script_name(c).as_deref() != Some("RoughMapRoom") {
            continue;
        }
        let f = &a.files[c.file];
        let (_, raw) = f.read_prefix(f.object(c.path_id)?).ok()?;
        let file_id = i32::from_le_bytes(raw.get(0..4)?.try_into().ok()?);
        let path_id = i64::from_le_bytes(raw.get(4..12)?.try_into().ok()?);
        return a.resolve(go.file, gameatlas_unity::PPtr { file_id, path_id });
    }
    None
}

/// Read `Game_Map` from `resources.assets` (`file`); `a` must also hold `globalgamemanagers.assets`.
pub fn read(a: &Assets, file: usize) -> Result<GameMap> {
    let root = a
        .scene_objects(file)?
        .into_iter()
        .find(|o| o.name == "Game_Map" && !o.path.contains('/'))
        .context("no Game_Map in resources.assets")?;
    let (_, _, areas) = local(a, root.game_object)?;
    let mut rooms = Vec::new();
    let mut pins = Vec::new();
    for area in areas {
        let ag = a.game_object(area)?;
        // Areas are plain groups; the compass, shade, pins and markers under Game_Map have scripts or say so.
        let scripted = ag.components.iter().filter_map(|p| a.resolve(area.file, *p)).any(|c| a.info(c).is_some_and(|i| i.class_id == class::MONO_BEHAVIOUR));
        if scripted || ag.name.contains("Pin") || ag.name.contains("Marker") {
            continue;
        }
        let area_name = ag.name;
        let (apos, _, children) = local(a, area)?;
        for room in children {
            let Some(sprite) = a.renderer_sprite(room)? else { continue };
            let name = a.game_object(room)?.name;
            let (rpos, scale, pin_objs) = local(a, room)?;
            let center = [apos[0] + rpos[0], apos[1] + rpos[1]];
            let sprite = full_sprite(a, room).unwrap_or(sprite);
            let info = a.sprite(sprite)?;
            for p in pin_objs {
                let Some(ps) = a.renderer_sprite(p)? else { continue };
                let kind = a.sprite(ps)?.name;
                if !kind.starts_with("pin_") {
                    continue;
                }
                let (ppos, _, _) = local(a, p)?;
                pins.push(Pin { kind, room: name.clone(), area: area_name.clone(), pos: [center[0] + ppos[0] * scale[0], center[1] + ppos[1] * scale[1]] });
            }
            rooms.push(Room { name, area: area_name.clone(), center, size: info.size(), scale, sprite, pivot: info.pivot });
        }
    }
    Ok(GameMap { rooms, pins })
}

/// The whole map as one picture, `px` pixels per map unit, on a dark background, covering `bounds`.
pub fn draw(a: &Assets, map: &GameMap, bounds: [f64; 4], px: f64, warnings: &mut Vec<String>) -> Result<Image> {
    let w = ((bounds[2] - bounds[0]) * px).ceil() as u32;
    let h = ((bounds[3] - bounds[1]) * px).ceil() as u32;
    let mut img = Image::new(w, h);
    for p in img.rgba.chunks_mut(4) {
        p.copy_from_slice(&[14, 16, 22, 255]);
    }
    let mut cache = SpriteCache::new(a);
    for r in &map.rooms {
        let pic = match cache.image(r.sprite) {
            Ok(p) => p,
            Err(e) => {
                warnings.push(format!("room {}: {e:#}", r.name));
                continue;
            }
        };
        let [x0, _, x1, y1] = r.drawn_rect();
        let pw = ((x1 - x0) * px).round() as u32;
        let ph = ((r.size[1] * r.scale[1]) * px).round() as u32;
        let pic = pic.resize_nearest(pw, ph);
        img.over(&pic, ((x0 - bounds[0]) * px).round() as i64, ((bounds[3] - y1) * px).round() as i64);
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compass_formula() {
        // A 100 × 42 scene drawn 1.58 × 0.69 around (−1.113, 6.614): its middle is the room's centre.
        let p = project([-1.113, 6.614], [1.58, 0.69], [100, 42], [50.0, 21.0]);
        assert!((p[0] + 1.113).abs() < 1e-9 && (p[1] - 6.614).abs() < 1e-9);
        let p = project([0.0, 0.0], [2.0, 1.0], [100, 50], [0.0, 50.0]);
        assert_eq!(p, [-1.0, 0.5]);
    }
}

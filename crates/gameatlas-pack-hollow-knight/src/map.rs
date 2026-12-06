//! The in-game map: `Game_Map` in `resources.assets` → areas → rooms (one per scene, named after it, plus `_b`,
//! `_right`… pieces for other states) and pins (benches, stags, trams, hot springs). Positions are in map units
//! relative to `Game_Map` (area local position + room local position), as the game's `GameMap` works them out.
//!
//! A scene position becomes a map position the way `GameMap.Update` places the compass:
//! `map = room_center − size/2 + scene_pos / tilemap × size`, `size` = the room sprite's size (pixels / 100).

use anyhow::{Context, Result};
use gameatlas_unity::{Assets, Image, ObjRef, class};
use std::collections::HashMap;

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
                let v = (u32::from(src.rgba[s + c]) * sa + u32::from(dst.rgba[d + c]) * (255 - sa)) / 255;
                dst.rgba[d + c] = v as u8;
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
pub struct SpriteCache<'a> {
    a: &'a Assets,
    pages: HashMap<ObjRef, Image>,
}

impl<'a> SpriteCache<'a> {
    pub fn new(a: &'a Assets) -> Self {
        Self { a, pages: HashMap::new() }
    }

    pub fn image(&mut self, s: ObjRef) -> Result<Image> {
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
        let pic = resize(&pic, pw, ph);
        over(&mut img, &pic, ((x0 - bounds[0]) * px).round() as i64, ((bounds[3] - y1) * px).round() as i64);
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

    #[test]
    fn over_blends_and_clips() {
        let mut dst = Image::new(2, 1);
        dst.rgba = vec![0, 0, 0, 255, 0, 0, 0, 255];
        let mut src = Image::new(2, 1);
        src.rgba = vec![255, 255, 255, 255, 255, 0, 0, 0];
        over(&mut dst, &src, 1, 0);
        assert_eq!(dst.rgba, vec![0, 0, 0, 255, 255, 255, 255, 255]);
        let r = resize(&src, 4, 1);
        assert_eq!(r.pixel(1, 0), [255, 255, 255, 255]);
        assert_eq!(r.pixel(2, 0), [255, 0, 0, 0]);
    }
}

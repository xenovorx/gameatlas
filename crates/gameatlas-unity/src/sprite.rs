//! Sprites: size in world units, where the pixels are (own texture or a SpriteAtlas page), and the picture.

use crate::assets::{Assets, ObjRef};
use crate::serialized::class;
use crate::texture::Image;
use crate::value::Value;
use anyhow::{Context, Result};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct SpriteInfo {
    pub name: String,
    /// The sprite's rectangle in its source picture, pixels: x, y, width, height.
    pub rect: [f64; 4],
    /// 0..1 from the bottom left.
    pub pivot: [f64; 2],
    pub pixels_per_unit: f64,
    /// The texture holding the pixels (the atlas page if the sprite is packed in a SpriteAtlas).
    pub texture: Option<ObjRef>,
    /// Where the pixels are in that texture, from its bottom left: x, y, width, height. Smaller than `rect`
    /// when the build trimmed transparent edges.
    pub texture_rect: [f64; 4],
    /// Where the trimmed pixels sit inside `rect`, from its bottom left.
    pub texture_rect_offset: [f64; 2],
    pub settings_raw: u32,
}

impl SpriteInfo {
    /// The size in world units (what `SpriteRenderer.bounds.size` gives at scale 1).
    pub fn size(&self) -> [f64; 2] {
        [self.rect[2] / self.pixels_per_unit, self.rect[3] / self.pixels_per_unit]
    }

    pub fn packed(&self) -> bool {
        self.settings_raw & 1 != 0
    }

    /// 0 none, 1 flipped horizontally, 2 flipped vertically, 3 turned 180°, 4 turned 90°.
    pub fn packing_rotation(&self) -> u32 {
        (self.settings_raw >> 2) & 0xf
    }

    /// Tight packing (pixels outside the sprite's mesh may belong to other sprites).
    pub fn tight(&self) -> bool {
        self.packed() && (self.settings_raw >> 1) & 1 == 0
    }
}

fn rect_of(v: &Value, name: &str) -> Result<[f64; 4]> {
    let r = v.field(name)?.floats(&["x", "y", "width", "height"]).with_context(|| format!("{name} is not a Rectf"))?;
    Ok([r[0], r[1], r[2], r[3]])
}

impl Assets {
    /// Every loaded Sprite whose name passes `wanted`, with its name (for pack builders looking for icons).
    pub fn sprites_named(&self, wanted: impl Fn(&str) -> bool) -> Vec<(ObjRef, String)> {
        self.objects_of(class::SPRITE)
            .filter_map(|s| {
                let name = self.read(s).ok()?.str_of("m_Name").ok()?.to_string();
                wanted(&name).then_some((s, name))
            })
            .collect()
    }

    pub fn sprite(&self, s: ObjRef) -> Result<SpriteInfo> {
        let v = self.read(s)?;
        let name = v.str_of("m_Name")?.to_string();
        let pivot = v.field("m_Pivot")?.floats(&["x", "y"]).context("m_Pivot")?;
        let mut rd_file = s.file;
        let mut rd = v.field("m_RD")?.clone();
        // Packed in a SpriteAtlas: the render data lives in the atlas, under the sprite's key.
        if let Ok(p) = v.pptr_of("m_SpriteAtlas")
            && let Some(atlas) = self.resolve(s.file, p)
        {
            let key = v.field("m_RenderDataKey")?;
            let a = self.read(atlas)?;
            if let Some(entry) = a
                .field("m_RenderDataMap")?
                .as_array()
                .unwrap_or_default()
                .iter()
                .find(|e| e.get("first") == Some(key))
                .and_then(|e| e.get("second"))
            {
                rd = entry.clone();
                rd_file = atlas.file;
            }
        }
        Ok(SpriteInfo {
            name,
            rect: rect_of(&v, "m_Rect")?,
            pivot: [pivot[0], pivot[1]],
            pixels_per_unit: v.f64_of("m_PixelsToUnits")?,
            texture: self.resolve(rd_file, rd.pptr_of("texture")?),
            texture_rect: rect_of(&rd, "textureRect")?,
            texture_rect_offset: {
                let o = rd.field("textureRectOffset")?.floats(&["x", "y"]).context("textureRectOffset")?;
                [o[0], o[1]]
            },
            settings_raw: rd.i64_of("settingsRaw")? as u32,
        })
    }

    /// The sprite's picture at its full size (`rect`): the pixels cut from the texture, unpacked (rotation
    /// undone) and put back where trimming took them from, transparent around. Tight-packed sprites are cut by
    /// rectangle, so neighbouring pixels may show at the edges.
    pub fn sprite_image(&self, s: ObjRef) -> Result<Image> {
        let info = self.sprite(s)?;
        let tex = info.texture.with_context(|| format!("sprite {}: texture not loaded", info.name))?;
        let img = self.texture(tex)?;
        Ok(extract_sprite(&info, &img))
    }

    /// The sprite a GameObject's SpriteRenderer shows.
    pub fn renderer_sprite(&self, go: ObjRef) -> Result<Option<ObjRef>> {
        let Some(r) = self.component(go, &[class::SPRITE_RENDERER])? else { return Ok(None) };
        let v = self.read(r)?;
        Ok(self.resolve(r.file, v.pptr_of("m_Sprite")?))
    }
}

fn extract_sprite(info: &SpriteInfo, page: &Image) -> Image {
    let [x, y, w, h] = info.texture_rect.map(|f| f.round().max(0.0) as u32);
    let top = page.height.saturating_sub(y + h);
    let mut out = page.crop(x, top, w, h);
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
        return out;
    }
    let mut full = Image::new(fw, fh);
    let ox = info.texture_rect_offset[0].round().max(0.0) as u32;
    let oy = fh.saturating_sub(info.texture_rect_offset[1].round().max(0.0) as u32 + out.height);
    full.blit(&out, ox, oy);
    full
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
        Ok(extract_sprite(&info, &self.pages[&tex]))
    }
}

//! The pack's pictures, from the game's own map textures and map icons.
//!
//! A `Map_*` texture is the finished map art: its colours are the terrain with a pale outline and
//! its alpha is the walkable area. Outside the area the colours are a flat pale fill.

use crate::iostore::Store;
use crate::texture::{self, Rgba};
use crate::usmap::Usmap;
use crate::zen::Package;
use anyhow::{Context, Result, bail};
use std::path::Path;

const TEXTURES: &str = "SB/Content/Art/UI/Texture";
/// How far past the walkable area the picture is kept, so the outline stays (pixels at 2048).
const OUTLINE: usize = 6;

/// The art of a map (`WorldMapTable` row name).
pub fn map_texture(map_alias: &str) -> Option<&'static str> {
    Some(match map_alias {
        "WasteLandA" => "Map_WasteLand",
        "WasteLandB" => "Map_GreatDesert",
        "Xion_Ground" => "Map_XION",
        "Xion_Underground" => "Map_XIONUUNDERGROUND",
        _ => return None,
    })
}

/// Keep the walkable area (alpha ≥ 128) grown by a disk of `radius`; the rest turns transparent.
pub fn cut_out(img: &mut Rgba, radius: usize) {
    let (w, h) = (img.width as usize, img.height as usize);
    let inside: Vec<bool> = img.data.as_chunks::<4>().0.iter().map(|p| p[3] >= 128).collect();
    // Half-width of the disk at each row offset.
    let spans: Vec<usize> = (0..=radius).map(|dy| (radius * radius - dy * dy).isqrt()).collect();
    let mut keep = vec![false; inside.len()];
    for y in 0..h {
        for x in 0..w {
            if !inside[y * w + x] {
                continue;
            }
            keep[y * w + x] = true;
            // Only the area's edge pixels can add anything.
            let edge = x == 0 || y == 0 || x + 1 == w || y + 1 == h
                || !(inside[y * w + x - 1] && inside[y * w + x + 1] && inside[(y - 1) * w + x] && inside[(y + 1) * w + x]);
            if !edge {
                continue;
            }
            for row in y.saturating_sub(radius)..(y + radius + 1).min(h) {
                let span = spans[row.abs_diff(y)];
                keep[row * w + x.saturating_sub(span)..row * w + (x + span + 1).min(w)].fill(true);
            }
        }
    }
    for (p, keep) in img.data.as_chunks_mut::<4>().0.iter_mut().zip(keep) {
        if keep {
            p[3] = 255;
        } else {
            // One flat value outside also keeps the PNG small.
            p.fill(0);
        }
    }
}

/// Read a texture named by its path under `Art/UI/Texture/`.
fn load(store: &mut Store, usmap: &Usmap, name: &str) -> Result<Rgba> {
    let path = format!("{TEXTURES}/{name}.uasset");
    let pkg = Package::parse(store.read(&path)?)?;
    texture::parse(&pkg, usmap)?.decode(store, &path).with_context(|| path.clone())
}

fn write_png(img: &Rgba, path: &Path) -> Result<()> {
    let file = std::fs::File::create(path).with_context(|| format!("writing {}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Balanced);
    let mut writer = enc.write_header()?;
    writer.write_image_data(&img.data)?;
    writer.finish().with_context(|| format!("writing {}", path.display()))
}

/// Write one map picture. The full square is kept: the layer's `world_bounds` covers all of it.
pub fn write_map(store: &mut Store, usmap: &Usmap, map_alias: &str, path: &Path) -> Result<()> {
    let Some(name) = map_texture(map_alias) else { bail!("no map picture is known for {map_alias}") };
    let mut img = load(store, usmap, &format!("Map/{name}"))?;
    let radius = (OUTLINE * img.width as usize).div_ceil(2048);
    cut_out(&mut img, radius);
    write_png(&img, path)
}

/// Write one icon (e.g. `Map/Pin/Icon_Pin_Box` or `Item/BodyCore`) as it is.
pub fn write_icon(store: &mut Store, usmap: &Usmap, name: &str, path: &Path) -> Result<()> {
    write_png(&load(store, usmap, name)?, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_out_keeps_the_area_and_a_disk_around_it() {
        // One walkable pixel in the middle of a pale 9×9 picture, plus one faint pixel.
        let mut img = Rgba { width: 9, height: 9, data: [188, 230, 251, 0].repeat(81) };
        img.data[(4 * 9 + 4) * 4 + 3] = 200;
        img.data[3] = 127;
        cut_out(&mut img, 2);
        let at = |x: usize, y: usize| &img.data[(y * 9 + x) * 4..][..4];
        assert_eq!(at(4, 4), [188, 230, 251, 255]);
        assert_eq!(at(6, 4), [188, 230, 251, 255]);
        assert_eq!(at(5, 5), [188, 230, 251, 255]);
        assert_eq!(at(6, 6), [0; 4], "the corner is outside the disk");
        assert_eq!(at(7, 4), [0; 4]);
        assert_eq!(at(0, 0), [0; 4], "alpha below 128 is outside");
        assert_eq!(img.data.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).count(), 13);
    }

    #[test]
    fn cut_out_handles_the_picture_edge() {
        let mut img = Rgba { width: 4, height: 4, data: [1, 2, 3, 255].repeat(16) };
        cut_out(&mut img, 6);
        assert!(img.data.as_chunks::<4>().0.iter().all(|p| *p == [1, 2, 3, 255]));
    }
}

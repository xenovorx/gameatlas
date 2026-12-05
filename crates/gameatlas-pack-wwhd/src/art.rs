//! Map pictures: the islands and indoor floors that wwhd-phone-map's Python builders drew from the
//! player's own game files (`islands.json` + `islands/r<n>.png`, `areas.json` + `areas/*.png`), turned
//! into GameAtlas layers, plus a plain sea picture under the islands.
//!
//! Drawing them in Rust (3D room models and the game's own dungeon-map art) is not done yet: until then
//! the Python builders run once on a PC that has the port's `tools/`, and this reads their output folder.

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// An RGBA picture.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Picture {
    pub fn filled(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        Self { width, height, rgba: rgba.repeat((width * height) as usize) }
    }

    fn px(&self, x: u32, y: u32) -> [u8; 4] {
        let i = 4 * (y * self.width + x) as usize;
        self.rgba[i..i + 4].try_into().unwrap()
    }

    fn put(&mut self, x: u32, y: u32, c: [u8; 4]) {
        let i = 4 * (y * self.width + x) as usize;
        self.rgba[i..i + 4].copy_from_slice(&c);
    }
}

pub fn read_png(path: &Path) -> Result<Picture> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().with_context(|| format!("reading {}", path.display()))?;
    let mut buf = vec![0; reader.output_buffer_size().context("PNG too large")?];
    let info = reader.next_frame(&mut buf).with_context(|| format!("decoding {}", path.display()))?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.chunks(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf.chunks(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => bail!("{}: palette PNG after expansion", path.display()),
    };
    Ok(Picture { width: info.width, height: info.height, rgba })
}

pub fn write_png(path: &Path, p: &Picture) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let opaque = p.rgba.chunks(4).all(|c| c[3] == 255);
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), p.width, p.height);
    enc.set_color(if opaque { png::ColorType::Rgb } else { png::ColorType::Rgba });
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Balanced);
    let mut w = enc.write_header()?;
    if opaque {
        w.write_image_data(&p.rgba.chunks(4).flat_map(|c| [c[0], c[1], c[2]]).collect::<Vec<_>>())?;
    } else {
        w.write_image_data(&p.rgba)?;
    }
    w.finish().with_context(|| format!("writing {}", path.display()))
}

/// Shrink by a whole factor (the average of each `f` x `f` block).
pub fn downscale(p: &Picture, f: u32) -> Picture {
    if f <= 1 {
        return p.clone();
    }
    let (w, h) = (p.width / f, p.height / f);
    let mut out = Picture::filled(w, h, [0; 4]);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; 4];
            for dy in 0..f {
                for dx in 0..f {
                    let c = p.px(x * f + dx, y * f + dy);
                    (0..4).for_each(|i| sum[i] += u32::from(c[i]));
                }
            }
            out.put(x, y, sum.map(|s| (s / (f * f)) as u8));
        }
    }
    out
}

/// A picture placed by an affine map from world `x`/`z` to `0..1` across and down it
/// (`u = a x + b z + c`, `v = d x + e z + f`), redrawn upright: the result and its world rectangle
/// `[[min_x, min_z], [max_x, max_z]]`. Upright maps are only cropped to their rectangle, not redrawn.
pub fn upright(p: &Picture, m: [f64; 6]) -> Result<(Option<Picture>, [[f64; 2]; 2])> {
    let [a, b, c, d, e, f] = m;
    let det = a * e - b * d;
    ensure!(det.abs() > 1e-18, "affine map without an inverse");
    let world = |u: f64, v: f64| [(e * (u - c) - b * (v - f)) / det, (-d * (u - c) + a * (v - f)) / det];
    if b == 0.0 && d == 0.0 && a > 0.0 && e > 0.0 {
        let [x0, z0] = world(0.0, 0.0);
        let [x1, z1] = world(1.0, 1.0);
        return Ok((None, [[x0, z0], [x1, z1]].map(|p| p.map(round2))));
    }
    let corners = [world(0.0, 0.0), world(1.0, 0.0), world(0.0, 1.0), world(1.0, 1.0)];
    let min = |i: usize| corners.iter().map(|w| w[i]).fold(f64::INFINITY, f64::min);
    let max = |i: usize| corners.iter().map(|w| w[i]).fold(f64::NEG_INFINITY, f64::max);
    let (x0, z0, x1, z1) = (min(0), min(1), max(0), max(1));
    // Keep the picture's own detail: pixels per world unit along its width.
    let scale = (a * a + d * d).sqrt() * f64::from(p.width);
    let (w, h) = (((x1 - x0) * scale - 1e-6).ceil() as u32, ((z1 - z0) * scale - 1e-6).ceil() as u32);
    ensure!(w > 0 && h > 0 && w <= 8192 && h <= 8192, "redrawn picture would be {w} x {h}");
    let mut out = Picture::filled(w, h, [0; 4]);
    for j in 0..h {
        for i in 0..w {
            let x = x0 + (f64::from(i) + 0.5) / scale;
            let z = z0 + (f64::from(j) + 0.5) / scale;
            let (u, v) = (a * x + b * z + c, d * x + e * z + f);
            if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                out.put(i, j, p.px((u * f64::from(p.width)) as u32, (v * f64::from(p.height)) as u32));
            }
        }
    }
    Ok((Some(out), [[x0, z0], [x0 + f64::from(w) / scale, z0 + f64::from(h) / scale]].map(|p| p.map(round2))))
}

fn null_is_empty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// `islands.json`: per sea square, the picture's top-left corner and side in Great Sea units.
#[derive(Debug, Clone, Deserialize)]
pub struct IslandPic {
    pub x0: f64,
    pub z0: f64,
    pub span: f64,
}

/// `areas.json`: an indoor stage's floors.
#[derive(Debug, Clone, Deserialize)]
pub struct AreaPic {
    #[serde(default, deserialize_with = "null_is_empty")]
    pub name: String,
    #[serde(default)]
    pub floors: Vec<FloorPic>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FloorPic {
    #[serde(default, deserialize_with = "null_is_empty")]
    pub label: String,
    pub lo: Option<f64>,
    pub hi: Option<f64>,
    pub file: String,
    /// Drawn from the game's map art: world x/z -> 0..1 on the picture.
    pub affine: Option<[f64; 6]>,
    pub x0: Option<f64>,
    pub z0: Option<f64>,
    pub span: Option<f64>,
}

pub fn read_islands(dir: &Path) -> Result<BTreeMap<u8, IslandPic>> {
    let path = dir.join("islands.json");
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let raw: BTreeMap<String, IslandPic> = serde_json::from_slice(&std::fs::read(&path)?).with_context(|| format!("parsing {}", path.display()))?;
    Ok(raw.into_iter().filter_map(|(k, v)| Some((k.parse().ok()?, v))).collect())
}

pub fn read_areas(dir: &Path) -> Result<BTreeMap<String, AreaPic>> {
    let path = dir.join("areas.json");
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_slice(&std::fs::read(&path)?).with_context(|| format!("parsing {}", path.display()))
}

/// The sea under the islands: `color`, with faint lines between the 7 x 7 squares.
pub fn sea_picture(size: u32, color: [u8; 3]) -> Picture {
    let [r, g, b] = color;
    let mut p = Picture::filled(size, size, [r, g, b, 255]);
    let line = [r.saturating_add(40), g.saturating_add(40), b.saturating_add(40), 255];
    for k in 1..7 {
        let at = k * size / 7;
        for t in at.saturating_sub(1)..=at.min(size - 1) {
            for s in 0..size {
                p.put(t, s, line);
                p.put(s, t, line);
            }
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_roundtrip_and_downscale() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Picture::filled(4, 2, [10, 20, 30, 255]);
        p.put(0, 0, [250, 20, 30, 255]);
        write_png(&dir.path().join("a.png"), &p).unwrap();
        assert_eq!(read_png(&dir.path().join("a.png")).unwrap(), p);
        let d = downscale(&p, 2);
        assert_eq!((d.width, d.height, d.px(0, 0), d.px(1, 0)), (2, 1, [70, 20, 30, 255], [10, 20, 30, 255]));
        p.put(1, 1, [0, 0, 0, 0]);
        write_png(&dir.path().join("b.png"), &p).unwrap();
        assert_eq!(read_png(&dir.path().join("b.png")).unwrap(), p);
    }

    #[test]
    fn upright_maps() {
        let p = Picture::filled(100, 100, [1, 2, 3, 255]);
        // scale only: world 1000..2000 x 500..1500
        let (none, b) = upright(&p, [0.001, 0.0, -1.0, 0.0, 0.001, -0.5]).unwrap();
        assert!(none.is_none());
        assert_eq!(b, [[1000.0, 500.0], [2000.0, 1500.0]]);
        // turned 90°: u = z / 1000, v = -x / 1000 + 1 (x 0..1000, z 0..1000)
        let (pic, b) = upright(&p, [0.0, 0.001, 0.0, -0.001, 0.0, 1.0]).unwrap();
        let pic = pic.unwrap();
        assert!((b[0][0]).abs() < 1e-6 && (b[1][0] - 1000.0).abs() < 1e-6 && (b[1][1] - 1000.0).abs() < 1e-6);
        assert_eq!((pic.width, pic.height), (100, 100));
        assert_eq!(pic.px(50, 50), [1, 2, 3, 255]);
    }

    #[test]
    fn sea_grid() {
        let p = sea_picture(70, [40, 100, 150]);
        assert_eq!(p.px(5, 5), [40, 100, 150, 255]);
        assert_eq!(p.px(10, 5), [80, 140, 190, 255]);
    }
}

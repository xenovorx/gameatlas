//! Texture2D: read the pixels (inline or streamed from a `.resS`) and decode the top mip level to RGBA.

use crate::assets::{Assets, ObjRef};
use crate::value::Value;
use anyhow::{Context, Result, bail, ensure};

/// An RGBA image, 8 bits per channel, top row first.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, rgba: vec![0; width as usize * height as usize * 4] }
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba[i..i + 4].try_into().unwrap()
    }

    /// A part of the image (`x`, `y` from the top left), clipped to the image.
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Image {
        let x = x.min(self.width);
        let y = y.min(self.height);
        let w = w.min(self.width - x);
        let h = h.min(self.height - y);
        let mut out = Image::new(w, h);
        let row = w as usize * 4;
        for r in 0..h as usize {
            let src = ((y as usize + r) * self.width as usize + x as usize) * 4;
            out.rgba[r * row..(r + 1) * row].copy_from_slice(&self.rgba[src..src + row]);
        }
        out
    }

    /// Copy `src` in with its top left at (`x`, `y`), clipped to this image.
    pub fn blit(&mut self, src: &Image, x: u32, y: u32) {
        if x >= self.width || y >= self.height {
            return;
        }
        let w = src.width.min(self.width - x) as usize * 4;
        for r in 0..src.height.min(self.height - y) as usize {
            let d = ((y as usize + r) * self.width as usize + x as usize) * 4;
            let s = r * src.width as usize * 4;
            self.rgba[d..d + w].copy_from_slice(&src.rgba[s..s + w]);
        }
    }

    pub fn flip_vertical(&mut self) {
        let row = self.width as usize * 4;
        let h = self.height as usize;
        for r in 0..h / 2 {
            let (a, b) = self.rgba.split_at_mut((h - 1 - r) * row);
            a[r * row..(r + 1) * row].swap_with_slice(&mut b[..row]);
        }
    }

    pub fn flip_horizontal(&mut self) {
        let w = self.width as usize;
        for row in self.rgba.chunks_exact_mut(w * 4) {
            for x in 0..w / 2 {
                for c in 0..4 {
                    row.swap(x * 4 + c, (w - 1 - x) * 4 + c);
                }
            }
        }
    }

    /// Turned a quarter turn clockwise.
    pub fn rotate_cw(&self) -> Image {
        let (w, h) = (self.width, self.height);
        let mut out = Image::new(h, w);
        for y in 0..h {
            for x in 0..w {
                let p = self.pixel(x, y);
                let (nx, ny) = (h - 1 - y, x);
                let i = (ny as usize * h as usize + nx as usize) * 4;
                out.rgba[i..i + 4].copy_from_slice(&p);
            }
        }
        out
    }
}

/// Unity `TextureFormat` values decoded here.
pub mod format {
    pub const ALPHA8: i32 = 1;
    pub const RGB24: i32 = 3;
    pub const RGBA32: i32 = 4;
    pub const ARGB32: i32 = 5;
    pub const DXT1: i32 = 10;
    pub const DXT5: i32 = 12;
    pub const BGRA32: i32 = 14;
    pub const BC4: i32 = 26;
    pub const BC5: i32 = 27;
    pub const BC7: i32 = 25;
    pub const R8: i32 = 63;
}

#[derive(Debug, Clone)]
pub struct TextureInfo {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub format: i32,
}

/// Decode the top mip of `data` (bottom row first, as Unity stores it) into a top-row-first RGBA image.
pub fn decode(data: &[u8], width: u32, height: u32, fmt: i32) -> Result<Image> {
    let (w, h) = (width as usize, height as usize);
    let n = w * h;
    let mut img = Image::new(width, height);
    let need = |bpp: usize| -> Result<()> {
        ensure!(data.len() >= n * bpp, "texture data too short: {} bytes for {w}x{h} format {fmt}", data.len());
        Ok(())
    };
    match fmt {
        format::RGBA32 => {
            need(4)?;
            img.rgba.copy_from_slice(&data[..n * 4]);
        }
        format::ARGB32 | format::BGRA32 | format::RGB24 | format::ALPHA8 | format::R8 => {
            let bpp = match fmt {
                format::RGB24 => 3,
                format::ALPHA8 | format::R8 => 1,
                _ => 4,
            };
            need(bpp)?;
            for (px, out) in data.chunks_exact(bpp).zip(img.rgba.chunks_exact_mut(4)) {
                out.copy_from_slice(&match fmt {
                    format::ARGB32 => [px[1], px[2], px[3], px[0]],
                    format::BGRA32 => [px[2], px[1], px[0], px[3]],
                    format::RGB24 => [px[0], px[1], px[2], 255],
                    format::ALPHA8 => [255, 255, 255, px[0]],
                    _ => [px[0], px[0], px[0], 255], // R8
                });
            }
        }
        format::DXT1 | format::DXT5 | format::BC4 | format::BC5 | format::BC7 => {
            let mut px = vec![0u32; n];
            let r = match fmt {
                format::DXT1 => texture2ddecoder::decode_bc1(data, w, h, &mut px),
                format::DXT5 => texture2ddecoder::decode_bc3(data, w, h, &mut px),
                format::BC4 => texture2ddecoder::decode_bc4(data, w, h, &mut px),
                format::BC5 => texture2ddecoder::decode_bc5(data, w, h, &mut px),
                _ => texture2ddecoder::decode_bc7(data, w, h, &mut px),
            };
            r.map_err(|e| anyhow::anyhow!("texture format {fmt}: {e}"))?;
            for (p, out) in px.iter().zip(img.rgba.chunks_exact_mut(4)) {
                let [b, g, r, a] = p.to_le_bytes();
                out.copy_from_slice(&[r, g, b, a]);
            }
        }
        _ => bail!("texture format {fmt} is not supported"),
    }
    img.flip_vertical();
    Ok(img)
}

impl Assets {
    pub fn texture_info(&self, t: ObjRef) -> Result<TextureInfo> {
        info_of(&self.read(t)?)
    }

    /// Decode a Texture2D (top mip level).
    pub fn texture(&self, t: ObjRef) -> Result<Image> {
        let v = self.read(t)?;
        let info = info_of(&v)?;
        let inline = v.field("image data")?.as_bytes().unwrap_or_default();
        let data = if !inline.is_empty() {
            inline.to_vec()
        } else {
            let s = v.field("m_StreamData")?;
            let path = s.str_of("path")?;
            ensure!(!path.is_empty(), "{}: no pixel data", info.name);
            self.resource(path, s.i64_of("offset")? as u64, s.i64_of("size")? as usize)
                .with_context(|| format!("texture {}", info.name))?
        };
        decode(&data, info.width, info.height, info.format).with_context(|| format!("texture {}", info.name))
    }
}

fn info_of(v: &Value) -> Result<TextureInfo> {
    Ok(TextureInfo {
        name: v.str_of("m_Name")?.to_string(),
        width: v.i64_of("m_Width")? as u32,
        height: v.i64_of("m_Height")? as u32,
        format: v.i64_of("m_TextureFormat")? as i32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_and_flips() {
        // 2×2 RGBA32, bottom row first: bottom = red, green; top = blue, white.
        let d = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
        let img = decode(&d, 2, 2, format::RGBA32).unwrap();
        assert_eq!(img.pixel(0, 0), [0, 0, 255, 255]);
        assert_eq!(img.pixel(1, 1), [0, 255, 0, 255]);
        let argb = decode(&[9, 1, 2, 3], 1, 1, format::ARGB32).unwrap();
        assert_eq!(argb.pixel(0, 0), [1, 2, 3, 9]);
        assert_eq!(decode(&[7], 1, 1, format::ALPHA8).unwrap().pixel(0, 0), [255, 255, 255, 7]);
        assert!(decode(&[0; 3], 2, 2, format::RGBA32).is_err());
    }

    #[test]
    fn dxt1_block() {
        // One 4×4 DXT1 block: color0 = pure red (565: 0xF800), color1 = black, all indices 0.
        let block = [0x00, 0xF8, 0x00, 0x00, 0, 0, 0, 0];
        let img = decode(&block, 4, 4, format::DXT1).unwrap();
        assert_eq!(img.pixel(3, 3), [255, 0, 0, 255]);
    }

    #[test]
    fn crop_and_rotate() {
        let mut img = Image::new(3, 2);
        for (i, p) in img.rgba.chunks_exact_mut(4).enumerate() {
            p[0] = i as u8;
        }
        assert_eq!(img.crop(1, 1, 5, 5).rgba.chunks(4).map(|p| p[0]).collect::<Vec<_>>(), [4, 5]);
        let r = img.rotate_cw();
        assert_eq!((r.width, r.height), (2, 3));
        assert_eq!(r.pixel(1, 0)[0], 0); // old top-left goes to the top right
        let mut big = Image::new(4, 4);
        big.blit(&img, 2, 3);
        assert_eq!((big.pixel(2, 3)[0], big.pixel(3, 3)[0], big.pixel(0, 0)[3]), (0, 1, 0));
        let mut f = img.clone();
        f.flip_horizontal();
        assert_eq!(f.pixel(0, 0)[0], 2);
    }
}

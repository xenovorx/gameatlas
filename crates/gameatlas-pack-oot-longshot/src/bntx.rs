//! BNTX textures (Switch / Switch 2): header, block-linear deswizzle, decode to RGBA8.
//!
//! Only what the map textures use: one 2D texture, mip 0, formats ASTC (4x4, 5x5, 6x6), BC4, R8 and R8G8, in the
//! Switch 2's block-linear layout.

use anyhow::{Context, Result, bail};

/// A decoded picture, RGBA8, rows top to bottom.
#[derive(Debug, Clone)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Rgba {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        self.data[i..i + 4].try_into().unwrap()
    }
}

#[derive(Debug, Clone)]
pub struct TextureInfo {
    pub name: String,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub block_height_log2: u32,
    pub data_offset: usize,
    pub data_size: usize,
}

fn u16_at(d: &[u8], o: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(d.get(o..o + 2).context("BNTX truncated")?.try_into()?))
}
fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(d.get(o..o + 4).context("BNTX truncated")?.try_into()?))
}
fn u64_at(d: &[u8], o: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(d.get(o..o + 8).context("BNTX truncated")?.try_into()?))
}

/// The first texture's header.
pub fn info(d: &[u8]) -> Result<TextureInfo> {
    textures(d)?.into_iter().next().context("BNTX has no textures")
}

/// Every texture's header, in file order.
pub fn textures(d: &[u8]) -> Result<Vec<TextureInfo>> {
    if d.get(0..4) != Some(b"BNTX") {
        bail!("not a BNTX");
    }
    if u16_at(d, 0x0c)? != 0xfeff {
        bail!("big-endian BNTX not supported");
    }
    let count = u32_at(d, 0x24)? as usize;
    let table = u64_at(d, 0x28)? as usize;
    (0..count).map(|i| brti(d, u64_at(d, table + 8 * i)? as usize)).collect()
}

fn brti(d: &[u8], brti: usize) -> Result<TextureInfo> {
    if d.get(brti..brti + 4) != Some(b"BRTI") {
        bail!("BNTX: no BRTI at {brti:#x}");
    }
    let dim = *d.get(brti + 0x11).context("BNTX truncated")?;
    let tile_mode = u16_at(d, brti + 0x12)?;
    if dim != 2 || tile_mode != 0 {
        bail!("BNTX: only block-linear 2D textures are supported (dim {dim}, tile mode {tile_mode})");
    }
    let format = u32_at(d, brti + 0x1c)?;
    let width = u32_at(d, brti + 0x24)?;
    let height = u32_at(d, brti + 0x28)?;
    let block_height_log2 = u32_at(d, brti + 0x34)?;
    let data_size = u32_at(d, brti + 0x50)? as usize;
    let name_off = u64_at(d, brti + 0x60)? as usize;
    let mips = u64_at(d, brti + 0x70)? as usize;
    let data_offset = u64_at(d, mips)? as usize;
    let name = d
        .get(name_off + 2..)
        .and_then(|s| {
            let len = u16_at(d, name_off).ok()? as usize;
            s.get(..len)
        })
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .unwrap_or_default();
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        bail!("BNTX: bad size {width}x{height}");
    }
    Ok(TextureInfo { name, format, width, height, block_height_log2, data_offset, data_size })
}

/// Block size in pixels and bytes per block for a format (by its type byte).
fn layout(format: u32) -> Result<(u32, u32, u32)> {
    Ok(match format >> 8 {
        0x02 => (1, 1, 1),   // R8
        0x09 => (1, 1, 2),   // R8G8
        0x1d => (4, 4, 8),   // BC4
        0x2d => (4, 4, 16),  // ASTC 4x4
        0x2e => (5, 4, 16),  // ASTC 5x4
        0x2f => (5, 5, 16),  // ASTC 5x5
        0x30 => (6, 5, 16),  // ASTC 6x5
        0x31 => (6, 6, 16),  // ASTC 6x6
        0x32 => (8, 5, 16),  // ASTC 8x5
        0x33 => (8, 6, 16),  // ASTC 8x6
        0x34 => (8, 8, 16),  // ASTC 8x8
        0x0b => (1, 1, 4),   // R8G8B8A8
        t => bail!("BNTX format {format:#06x} (type {t:#04x}) not supported"),
    })
}

/// Offset of byte column `x` of row `y` inside a 512-byte GOB, Switch 2 ("Ounce") layout: the Switch 1 (Tegra X1) GOB
/// with offset bits 5 and 6 swapped (x[3:0] -> bits 0-3, y[0] -> 4, y[1] -> 5, x[4] -> 6, y[2] -> 7, x[5] -> 8).
/// Layout from public descriptions (deko3d, Ryujinx) and Longshot's `gpu/vk/texdecode/block_linear.cpp`.
fn gob_offset(x: usize, y: usize) -> usize {
    (x % 64 / 32) * 256 + (y % 8 / 4) * 128 + (x % 32 / 16) * 64 + (y % 4 / 2) * 32 + (y % 2) * 16 + x % 16
}

/// Block-linear (one GOB wide, `2^block_height_log2` GOBs high) to linear rows, for `wb` x `hb` texel blocks of `bpb` bytes.
pub fn deswizzle_ounce(src: &[u8], wb: u32, hb: u32, bpb: u32, block_height_log2: u32) -> Result<Vec<u8>> {
    if block_height_log2 > 5 || bpb == 0 || bpb > 16 {
        bail!("BNTX: bad tiling (block height 2^{block_height_log2}, {bpb} bytes a block)");
    }
    let row_bytes = (wb * bpb) as usize;
    let gobs_x = row_bytes.div_ceil(64);
    let rows_per_block = 8usize << block_height_log2;
    let block = 512usize << block_height_log2;
    let blocks_y = (hb as usize).div_ceil(rows_per_block);
    if src.len() < gobs_x * block * blocks_y {
        bail!("BNTX: {} bytes of data, {} needed", src.len(), gobs_x * block * blocks_y);
    }
    let bpb = bpb as usize;
    let mut out = vec![0u8; row_bytes * hb as usize];
    for y in 0..hb as usize {
        let row_start = (y / rows_per_block) * gobs_x * block + (y % rows_per_block) / 8 * 512;
        for x in (0..row_bytes).step_by(bpb) {
            let s = row_start + (x / 64) * block + gob_offset(x, y);
            out[y * row_bytes + x..y * row_bytes + x + bpb].copy_from_slice(&src[s..s + bpb]);
        }
    }
    Ok(out)
}

/// Decode the first texture's mip 0 to RGBA8.
pub fn decode(d: &[u8]) -> Result<Rgba> {
    decode_texture(d, &info(d)?)
}

/// Decode one texture's mip 0 to RGBA8 (`ti` from [`textures`]).
pub fn decode_texture(d: &[u8], ti: &TextureInfo) -> Result<Rgba> {
    let (bw, bh, bpb) = layout(ti.format)?;
    let (wb, hb) = (ti.width.div_ceil(bw), ti.height.div_ceil(bh));
    let src = d.get(ti.data_offset..ti.data_offset + ti.data_size).context("BNTX data out of range")?;
    let linear = deswizzle_ounce(src, wb, hb, bpb, ti.block_height_log2)?;

    let (w, h) = (ti.width as usize, ti.height as usize);
    let mut rgba = vec![0u8; w * h * 4];
    match ti.format >> 8 {
        0x02 => {
            for (i, &v) in linear.iter().take(w * h).enumerate() {
                rgba[i * 4..i * 4 + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        0x09 => {
            // R8G8: shown as grey from R, with G as alpha.
            for i in 0..w * h {
                let (r, g) = (linear[i * 2], linear[i * 2 + 1]);
                rgba[i * 4..i * 4 + 4].copy_from_slice(&[r, r, r, g]);
            }
        }
        0x0b => rgba.copy_from_slice(&linear[..w * h * 4]),
        t => {
            let mut px = vec![0u32; w * h];
            if t == 0x1d {
                texture2ddecoder::decode_bc4(&linear, w, h, &mut px).map_err(|e| anyhow::anyhow!("BC4: {e}"))?;
            } else {
                texture2ddecoder::decode_astc(&linear, w, h, bw as usize, bh as usize, &mut px)
                    .map_err(|e| anyhow::anyhow!("ASTC: {e}"))?;
            }
            // texture2ddecoder packs pixels as 0xAARRGGBB.
            for (i, p) in px.iter().enumerate() {
                rgba[i * 4..i * 4 + 4].copy_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]);
            }
        }
    }
    Ok(Rgba { width: ti.width, height: ti.height, data: rgba })
}

/// Write a PNG.
pub fn write_png(img: &Rgba, path: &std::path::Path) -> Result<()> {
    let f = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Balanced);
    let mut w = enc.write_header()?;
    w.write_image_data(&img.data)?;
    w.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gob_offsets_cover_the_gob_once() {
        let mut seen = vec![false; 512];
        for y in 0..8 {
            for x in 0..64 {
                let o = gob_offset(x, y);
                assert!(!seen[o], "({x},{y}) -> {o} twice");
                seen[o] = true;
            }
        }
        // Switch 2: row 1 starts at 16, the second 16-byte column of row 0 at 64.
        assert_eq!(gob_offset(0, 1), 16);
        assert_eq!(gob_offset(16, 0), 64);
        assert_eq!(gob_offset(0, 2), 32);
    }

    #[test]
    fn deswizzle_roundtrip_one_block() {
        // 8x16 texels of 16 bytes (two GOBs wide, block height 2 GOBs).
        let (wb, hb, bpb) = (8u32, 16u32, 16u32);
        let row = (wb * bpb) as usize;
        let mut src = vec![0u8; 2 * 1024];
        for y in 0..hb as usize {
            for x in (0..row).step_by(16) {
                let s = (x / 64) * 1024 + y / 8 * 512 + gob_offset(x, y);
                src[s] = (y * 8 + x / 16) as u8;
            }
        }
        let lin = deswizzle_ounce(&src, wb, hb, bpb, 1).unwrap();
        for y in 0..hb as usize {
            for xb in 0..wb as usize {
                assert_eq!(lin[y * row + xb * 16], (y * 8 + xb) as u8);
            }
        }
    }
}

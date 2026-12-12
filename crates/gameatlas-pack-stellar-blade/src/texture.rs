//! Cooked UE 4.26 `Texture2D`: the platform data after the object's properties, and its mips.
//!
//! A mip is either inline in the package or in the `.ubulk` file next to it. Pixel formats:
//! BGRA8, DXT1, DXT5 and BC7.

use crate::iostore::Store;
use crate::props::PropReader;
use crate::usmap::Usmap;
use crate::zen::Package;
use anyhow::{Context, Result, bail};

const BULK_AT_END: u32 = 0x1;
const BULK_INLINE: u32 = 0x40;
const BULK_SEPARATE_FILE: u32 = 0x100;
const BULK_OPTIONAL: u32 = 0x800;
const BULK_SIZE_64: u32 = 0x2000;
const BULK_NO_OFFSET_FIXUP: u32 = 0x10000;
const HAS_OPT_DATA: u32 = 1 << 30;

#[derive(Debug, Clone)]
pub enum MipData {
    Inline(Vec<u8>),
    /// In the `.ubulk` (or, if `optional`, the `.uptnl`) next to the package.
    File { offset: u64, size: usize, optional: bool },
}

#[derive(Debug, Clone)]
pub struct Mip {
    pub width: u32,
    pub height: u32,
    pub data: MipData,
}

#[derive(Debug, Clone)]
pub struct Texture {
    /// e.g. `PF_DXT5`.
    pub format: String,
    pub width: u32,
    pub height: u32,
    /// Largest first.
    pub mips: Vec<Mip>,
}

/// A decoded picture, RGBA8, rows top to bottom.
#[derive(Debug, Clone)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Read the texture's description and mip table.
pub fn parse(pkg: &Package, usmap: &Usmap) -> Result<Texture> {
    let mut p = PropReader::export(pkg, usmap, pkg.main_export()?)?;
    p.object("Texture2D")?;
    p.r.bytes(4)?; // strip flags of UTexture and of UTexture2D
    if p.r.u32()? == 0 {
        bail!("texture is not cooked");
    }
    let format_name = p.fname()?;
    if format_name == "None" {
        bail!("texture has no platform data");
    }
    p.r.i64()?; // skip offset
    let (width, height, packed) = (p.r.u32()?, p.r.u32()?, p.r.u32()?);
    let format = p.r.fstring()?;
    if packed & HAS_OPT_DATA != 0 {
        p.r.bytes(8)?;
    }
    p.r.i32()?; // first mip to serialize
    let packed_limit = (width.max(4), height.max(4));
    let count = p.r.count(24)?;
    let mut mips = Vec::new();
    for _ in 0..count {
        if p.r.u32()? == 0 {
            bail!("mip is not cooked");
        }
        let flags = p.r.u32()?;
        if flags & BULK_SIZE_64 != 0 {
            bail!("64-bit bulk data is not supported");
        }
        let _elements = p.r.i32()?;
        let size = usize::try_from(p.r.i32()?).context("negative mip size")?;
        let offset = p.r.i64()?;
        let data = if flags & BULK_INLINE != 0 || flags & (BULK_AT_END | BULK_SEPARATE_FILE) == 0 {
            MipData::Inline(p.r.bytes(size)?.to_vec())
        } else if flags & BULK_SEPARATE_FILE != 0 && flags & BULK_NO_OFFSET_FIXUP != 0 {
            MipData::File { offset: u64::try_from(offset).context("negative mip offset")?, size, optional: flags & BULK_OPTIONAL != 0 }
        } else {
            bail!("unsupported bulk data flags {flags:#x}");
        };
        let (width, height, _depth) = (p.r.u32()?, p.r.u32()?, p.r.u32()?);
        // Block formats round tiny mips up to 4; anything bigger than the texture means we're lost.
        if width == 0 || height == 0 || width > packed_limit.0 || height > packed_limit.1 {
            bail!("mip size {width}x{height} doesn't fit the texture");
        }
        mips.push(Mip { width, height, data });
    }
    Ok(Texture { format, width, height, mips })
}

impl Texture {
    /// Decode the largest mip that can be read. `path` is the texture's `.uasset` path, used to
    /// find a `.ubulk`. Optional (high-resolution) mips are skipped if the game didn't ship them.
    pub fn decode(&self, store: &mut Store, path: &str) -> Result<Rgba> {
        let stem = path.strip_suffix(".uasset").unwrap_or(path);
        for mip in &self.mips {
            let bytes = match &mip.data {
                MipData::Inline(b) => b.clone(),
                MipData::File { offset, size, optional } => {
                    let file = format!("{stem}.{}", if *optional { "uptnl" } else { "ubulk" });
                    if *optional && !store.contains(&file) {
                        continue;
                    }
                    let all = store.read(&file)?;
                    let start = usize::try_from(*offset)?;
                    all.get(start..start.saturating_add(*size)).with_context(|| format!("{file}: mip out of range"))?.to_vec()
                }
            };
            return decode_pixels(&self.format, &bytes, mip.width, mip.height);
        }
        bail!("{path}: no readable mip")
    }
}

/// One mip's bytes → RGBA8.
pub fn decode_pixels(format: &str, data: &[u8], width: u32, height: u32) -> Result<Rgba> {
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        bail!("implausible texture size {width}x{height}");
    }
    let (w, h) = (width as usize, height as usize);
    let (block, block_bytes) = match format {
        "PF_B8G8R8A8" => (1, 4),
        "PF_DXT1" => (4, 8),
        "PF_DXT5" | "PF_BC7" => (4, 16),
        other => bail!("unsupported pixel format {other}"),
    };
    let need = w.div_ceil(block) * h.div_ceil(block) * block_bytes;
    let data = data.get(..need).with_context(|| format!("{format} {width}x{height} needs {need} bytes"))?;
    let rgba = if format == "PF_B8G8R8A8" {
        data.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect()
    } else {
        let mut px = vec![0u32; w * h];
        let decode = match format {
            "PF_DXT1" => texture2ddecoder::decode_bc1,
            "PF_DXT5" => texture2ddecoder::decode_bc3,
            _ => texture2ddecoder::decode_bc7,
        };
        decode(data, w, h, &mut px).map_err(|e| anyhow::anyhow!("{format}: {e}"))?;
        // texture2ddecoder packs pixels as 0xAARRGGBB.
        px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect()
    };
    Ok(Rgba { width, height, data: rgba })
}

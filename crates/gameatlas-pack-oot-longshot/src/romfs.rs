//! Reading Longshot's `romfs`: `.zs` files (zstd with the game's own dictionaries) and SARC archives.

use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The game's zstd dictionaries (from `Pack/ZsDic.pack.zs`), keyed by file name (`zs.zsdic`, ...).
pub struct Romfs {
    pub root: PathBuf,
    dicts: Vec<Vec<u8>>,
}

impl Romfs {
    pub fn open(root: &Path) -> Result<Self> {
        if !root.join("UI").is_dir() || !root.join("Pack").is_dir() {
            bail!("{} does not look like Longshot's romfs (no UI/ and Pack/)", root.display());
        }
        let raw = std::fs::read(root.join("Pack/ZsDic.pack.zs")).context("reading Pack/ZsDic.pack.zs")?;
        let sarc = zstd_decode(&raw, &[]).context("decompressing ZsDic.pack.zs")?;
        let files = sarc_files(&sarc).context("reading ZsDic.pack SARC")?;
        // `zs.zsdic` first: most files use it.
        let mut dicts: Vec<(String, Vec<u8>)> = files.into_iter().filter(|(n, _)| n.ends_with(".zsdic")).collect();
        dicts.sort_by_key(|(n, _)| (n != "zs.zsdic", n.clone()));
        if dicts.is_empty() {
            bail!("ZsDic.pack has no dictionaries");
        }
        Ok(Self { root: root.to_path_buf(), dicts: dicts.into_iter().map(|(_, d)| d).collect() })
    }

    /// Read a romfs file; `.zs` files are decompressed.
    pub fn read(&self, rel: &str) -> Result<Vec<u8>> {
        let path = self.root.join(rel);
        let raw = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        if rel.ends_with(".zs") { zstd_decode(&raw, &self.dicts).with_context(|| format!("decompressing {rel}")) } else { Ok(raw) }
    }
}

/// Decompress a zstd frame, picking the dictionary the frame asks for.
pub fn zstd_decode(data: &[u8], dicts: &[Vec<u8>]) -> Result<Vec<u8>> {
    use ruzstd::decoding::{Dictionary, FrameDecoder};
    let mut dec = FrameDecoder::new();
    for d in dicts {
        let dict = Dictionary::decode_dict(d).map_err(|e| anyhow::anyhow!("bad dictionary: {e}"))?;
        dec.add_dict(dict).map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    let mut out = Vec::new();
    let mut stream = ruzstd::decoding::StreamingDecoder::new_with_decoder(data, dec)
        .map_err(|e| anyhow::anyhow!("zstd: {e}"))?;
    stream.read_to_end(&mut out).context("zstd")?;
    Ok(out)
}

/// The files in a SARC archive (little-endian, as on Switch).
pub fn sarc_files(d: &[u8]) -> Result<BTreeMap<String, Vec<u8>>> {
    let u16_at = |o: usize| -> Result<u16> {
        Ok(u16::from_le_bytes(d.get(o..o + 2).context("SARC truncated")?.try_into()?))
    };
    let u32_at = |o: usize| -> Result<u32> {
        Ok(u32::from_le_bytes(d.get(o..o + 4).context("SARC truncated")?.try_into()?))
    };
    if d.get(0..4) != Some(b"SARC") {
        bail!("not a SARC");
    }
    if u16_at(6)? != 0xfeff {
        bail!("big-endian SARC not supported");
    }
    let header_len = u16_at(4)? as usize;
    let data_off = u32_at(12)? as usize;
    let mut p = header_len;
    if d.get(p..p + 4) != Some(b"SFAT") {
        bail!("SARC: no SFAT");
    }
    let count = u16_at(p + 6)? as usize;
    p += 12;
    let names_off = p + 16 * count + 8;
    if d.get(names_off - 8..names_off - 4) != Some(b"SFNT") {
        bail!("SARC: no SFNT");
    }
    let mut out = BTreeMap::new();
    for i in 0..count {
        let e = p + 16 * i;
        let attr = u32_at(e + 4)?;
        let (start, end) = (u32_at(e + 8)? as usize, u32_at(e + 12)? as usize);
        let name = if attr & 0x0100_0000 != 0 {
            let no = names_off + (attr & 0xffff) as usize * 4;
            let rest = d.get(no..).context("SARC name out of range")?;
            let len = rest.iter().position(|&b| b == 0).context("SARC name not terminated")?;
            String::from_utf8_lossy(&rest[..len]).into_owned()
        } else {
            format!("{:08x}", u32_at(e)?)
        };
        let body = d.get(data_off + start..data_off + end).context("SARC file out of range")?;
        out.insert(name, body.to_vec());
    }
    Ok(out)
}

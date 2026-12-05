//! The game's container formats, as far as the pack needs them: Yaz0 compression, SARC archives, the
//! external files of a BFRES (where the HD stages keep `stage.dzs` / `room.dzr`), and the chunk lists of
//! those actor files. Written from the formats' public descriptions; the port's `tools/shaderprep.py`
//! and `tools/rando/places.py` (MPL-2.0) were the reference.

use anyhow::{Result, bail, ensure};

pub fn be32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

fn bei32(d: &[u8], o: usize) -> Option<i64> {
    be32(d, o).map(|v| i64::from(v as i32))
}

/// Decompress a `Yaz0` stream.
pub fn yaz0(src: &[u8]) -> Result<Vec<u8>> {
    ensure!(src.len() >= 16 && &src[..4] == b"Yaz0", "not Yaz0");
    let n = be32(src, 4).unwrap_or(0) as usize;
    ensure!(n <= 256 << 20, "Yaz0 says {n} bytes");
    let mut out = Vec::with_capacity(n);
    let mut at = 16;
    let byte = |at: &mut usize| -> Result<u8> {
        let b = *src.get(*at).ok_or_else(|| anyhow::anyhow!("Yaz0 stream ends early"))?;
        *at += 1;
        Ok(b)
    };
    while out.len() < n {
        let code = byte(&mut at)?;
        for bit in (0..8).rev() {
            if out.len() >= n {
                break;
            }
            if code >> bit & 1 == 1 {
                out.push(byte(&mut at)?);
                continue;
            }
            let (a, b) = (byte(&mut at)?, byte(&mut at)?);
            let dist = ((usize::from(a) & 0xF) << 8 | usize::from(b)) + 1;
            let len = match a >> 4 {
                0 => usize::from(byte(&mut at)?) + 0x12,
                l => usize::from(l) + 2,
            };
            ensure!(dist <= out.len(), "Yaz0 copy before the start");
            for _ in 0..len.min(n - out.len()) {
                out.push(out[out.len() - dist]);
            }
        }
    }
    Ok(out)
}

/// The files of a SARC archive: `(name, bytes)`.
pub fn sarc(b: &[u8]) -> Result<Vec<(String, &[u8])>> {
    ensure!(b.len() >= 0x14 && &b[..4] == b"SARC", "not SARC");
    let little = b[6..8] == [0xFF, 0xFE];
    let u16_ = |o: usize| -> Result<usize> {
        let v = b.get(o..o + 2).ok_or_else(|| anyhow::anyhow!("SARC cut short"))?;
        Ok(usize::from(if little { u16::from_le_bytes([v[0], v[1]]) } else { u16::from_be_bytes([v[0], v[1]]) }))
    };
    let u32_ = |o: usize| -> Result<usize> {
        let v: [u8; 4] = b.get(o..o + 4).ok_or_else(|| anyhow::anyhow!("SARC cut short"))?.try_into()?;
        Ok((if little { u32::from_le_bytes(v) } else { u32::from_be_bytes(v) }) as usize)
    };
    let header = u16_(4)?;
    let data = u32_(0xC)?;
    let count = u16_(header + 6)?;
    let names = header + 12 + 16 * count;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let e = header + 12 + 16 * i;
        let (hash, attr, start, end) = (u32_(e)?, u32_(e + 4)?, u32_(e + 8)?, u32_(e + 12)?);
        let name = if attr & 0x0100_0000 != 0 {
            let off = names + 8 + (attr & 0xFFFF) * 4;
            let len = b.get(off..).and_then(|s| s.iter().position(|&c| c == 0)).unwrap_or(0);
            String::from_utf8_lossy(&b[off..off + len]).into_owned()
        } else {
            format!("{hash:08x}")
        };
        match b.get(data + start..data + end) {
            Some(file) => out.push((name, file)),
            None => bail!("SARC entry {name} is out of the archive"),
        }
    }
    Ok(out)
}

/// An external file of a BFRES (Wii U, version 3), or `None`.
pub fn bfres_file<'a>(f: &'a [u8], wanted: &str) -> Option<&'a [u8]> {
    if f.get(..4)? != b"FRES" {
        return None;
    }
    // The 11th index group offset (external files), relative to where it is stored.
    let g = 0x20 + 4 * 11;
    let rel = bei32(f, g)?;
    if rel == 0 {
        return None;
    }
    let group = (g as i64 + rel) as usize;
    let count = bei32(f, group + 4)?;
    for i in 1..=count {
        let e = group + 8 + 16 * i as usize;
        let name_at = (e as i64 + 8 + bei32(f, e + 8)?) as usize;
        let name_len = f.get(name_at..)?.iter().position(|&c| c == 0)?;
        if &f[name_at..name_at + name_len] != wanted.as_bytes() {
            continue;
        }
        let d = (e as i64 + 12 + bei32(f, e + 12)?) as usize;
        let start = (d as i64 + bei32(f, d)?) as usize;
        let len = be32(f, d + 4)? as usize;
        return f.get(start..start + len);
    }
    None
}

/// One chunk of a `stage.dzs` / `room.dzr`: tag (`TRES`, `ACTR`, `SCOB`, `STAG`, `SCLS`...), count, offset.
#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pub tag: String,
    pub count: usize,
    pub start: usize,
}

pub fn chunks(d: &[u8]) -> Vec<Chunk> {
    let Some(n) = be32(d, 0).map(|n| n as usize) else { return Vec::new() };
    if n > 256 || 4 + 12 * n > d.len() {
        return Vec::new();
    }
    (0..n)
        .filter_map(|i| {
            let e = 4 + 12 * i;
            Some(Chunk {
                tag: d[e..e + 4].iter().map(|&b| b as char).collect(),
                count: be32(d, e + 4)? as usize,
                start: be32(d, e + 8)? as usize,
            })
        })
        .collect()
}

/// An actor entry: its name, parameters and position.
#[derive(Debug, Clone, PartialEq)]
pub struct Actor {
    pub tag: String,
    pub name: String,
    pub params: u32,
    pub pos: [f32; 3],
}

fn cstr(b: &[u8]) -> String {
    b.split(|&c| c == 0).next().unwrap_or_default().iter().map(|&c| c as char).collect()
}

/// The actor entry (in a chunk whose tag starts with one of `tags`) holding byte `off`.
pub fn actor_at(d: &[u8], off: usize, tags: &[&str]) -> Option<Actor> {
    for c in chunks(d) {
        if !tags.iter().any(|t| c.tag.starts_with(t)) {
            continue;
        }
        let size = if c.tag.starts_with("SCO") || c.tag.starts_with("TGSC") { 0x24 } else { 0x20 };
        if (c.start..c.start + c.count * size).contains(&off) {
            let k = c.start + (off - c.start) / size * size;
            let f = |o| Some(f32::from_bits(be32(d, k + o)?));
            return Some(Actor {
                tag: c.tag,
                name: cstr(d.get(k..k + 8)?),
                params: be32(d, k + 8)?,
                pos: [f(12)?, f(16)?, f(20)?],
            });
        }
    }
    None
}

/// The save table of a stage (`STAG` chunk: `(byte 9 >> 1) & 0x7F`).
pub fn stage_table(dzs: &[u8]) -> Option<u8> {
    let c = chunks(dzs).into_iter().find(|c| c.tag == "STAG")?;
    Some((dzs.get(c.start + 9)? >> 1) & 0x7F)
}

/// The exits of a stage or room file (`SCLS`): `(stage, room)`.
pub fn exits(d: &[u8]) -> Vec<(String, i8)> {
    let mut out = Vec::new();
    for c in chunks(d).into_iter().filter(|c| c.tag == "SCLS") {
        for k in 0..c.count {
            let e = c.start + 0xC * k;
            if let Some(entry) = d.get(e..e + 0xC) {
                out.push((cstr(&entry[..8]), entry[9] as i8));
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Yaz0 that stores `data` as literals only (valid, not small).
    pub fn yaz0_literal(data: &[u8]) -> Vec<u8> {
        let mut out = b"Yaz0".to_vec();
        out.extend((data.len() as u32).to_be_bytes());
        out.extend([0; 8]);
        for group in data.chunks(8) {
            out.push(0xFF);
            out.extend(group);
        }
        out
    }

    /// A big-endian SARC holding `files`.
    pub fn sarc_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut names = Vec::new();
        let mut nodes = Vec::new();
        let mut data: Vec<u8> = Vec::new();
        for (name, body) in files {
            let name_at = names.len() / 4;
            names.extend(name.as_bytes());
            names.push(0);
            while names.len() % 4 != 0 {
                names.push(0);
            }
            let start = data.len();
            data.extend(*body);
            nodes.extend(0u32.to_be_bytes());
            nodes.extend((0x0100_0000u32 | name_at as u32).to_be_bytes());
            nodes.extend((start as u32).to_be_bytes());
            nodes.extend((data.len() as u32).to_be_bytes());
        }
        let header = 0x14usize;
        let sfat = 12 + nodes.len();
        let sfnt = 8 + names.len();
        let data_off = header + sfat + sfnt;
        let mut out = b"SARC".to_vec();
        out.extend((header as u16).to_be_bytes());
        out.extend([0xFE, 0xFF]);
        out.extend(((data_off + data.len()) as u32).to_be_bytes());
        out.extend((data_off as u32).to_be_bytes());
        out.extend([1, 0, 0, 0]);
        out.extend(b"SFAT");
        out.extend(12u16.to_be_bytes());
        out.extend((files.len() as u16).to_be_bytes());
        out.extend(0x65u32.to_be_bytes());
        out.extend(nodes);
        out.extend(b"SFNT");
        out.extend(8u16.to_be_bytes());
        out.extend([0, 0]);
        out.extend(names);
        out.extend(data);
        out
    }

    /// A minimal BFRES whose external files are `files`.
    pub fn bfres_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut f = b"FRES".to_vec();
        f.resize(0x20 + 4 * 12, 0);
        let group = f.len();
        let g = 0x20 + 4 * 11;
        f[g..g + 4].copy_from_slice(&((group - g) as i32).to_be_bytes());
        // group: size, count, then a root entry and one entry per file (16 bytes each)
        f.extend(0u32.to_be_bytes());
        f.extend((files.len() as i32).to_be_bytes());
        f.extend([0; 16]);
        let entries = f.len();
        f.resize(entries + 16 * files.len(), 0);
        for (i, (name, body)) in files.iter().enumerate() {
            let e = entries + 16 * i;
            let name_at = f.len();
            f.extend(name.as_bytes());
            f.push(0);
            f[e + 8..e + 12].copy_from_slice(&((name_at - (e + 8)) as i32).to_be_bytes());
            let d = f.len();
            f.extend([0; 8]);
            f[e + 12..e + 16].copy_from_slice(&((d - (e + 12)) as i32).to_be_bytes());
            let start = f.len();
            f.extend(*body);
            f[d..d + 4].copy_from_slice(&((start - d) as i32).to_be_bytes());
            f[d + 4..d + 8].copy_from_slice(&(body.len() as u32).to_be_bytes());
        }
        f
    }

    /// A dzr/dzs with the given chunks: `(tag, entry size, entries)`.
    pub fn dz_of(chunks: &[(&str, usize, Vec<Vec<u8>>)]) -> Vec<u8> {
        let mut out = (chunks.len() as u32).to_be_bytes().to_vec();
        let mut at = 4 + 12 * chunks.len();
        let mut body: Vec<u8> = Vec::new();
        for (tag, size, entries) in chunks {
            out.extend(tag.as_bytes());
            out.extend((entries.len() as u32).to_be_bytes());
            out.extend((at as u32).to_be_bytes());
            for e in entries {
                let mut e = e.clone();
                e.resize(*size, 0);
                body.extend(&e);
                at += size;
            }
        }
        out.extend(body);
        out
    }

    /// An actor entry: name, params, x/y/z.
    pub fn actor(name: &str, params: u32, pos: [f32; 3]) -> Vec<u8> {
        let mut e = name.as_bytes().to_vec();
        e.resize(8, 0);
        e.extend(params.to_be_bytes());
        for v in pos {
            e.extend(v.to_bits().to_be_bytes());
        }
        e
    }

    #[test]
    fn yaz0_literals_and_copies() {
        let data = b"windwaker windwaker windwaker!";
        assert_eq!(yaz0(&yaz0_literal(data)).unwrap(), data);
        // "ab" then copy 6 from distance 2 (short form), then 20 from distance 1 (long form)
        let mut s = b"Yaz0".to_vec();
        s.extend(28u32.to_be_bytes());
        s.extend([0; 8]);
        s.push(0b1100_0000);
        s.extend(b"ab");
        s.extend([0x40, 0x01]);
        s.extend([0x00, 0x00, 20 - 0x12]);
        assert_eq!(yaz0(&s).unwrap(), b"abababab".iter().chain(&[b'b'; 20]).copied().collect::<Vec<_>>());
        assert!(yaz0(b"Yaz1").is_err());
    }

    #[test]
    fn sarc_bfres_and_actors() {
        let dz = dz_of(&[
            ("STAG", 0x14, vec![{ let mut v = vec![0; 9]; v.push(13 << 1 | 1); v }]),
            ("TRES", 0x20, vec![actor("takara", 0x0000_0B83, [1.0, 2.0, 3.0]), actor("takara3", 7, [4.0, 5.0, 6.0])]),
            ("SCLS", 0xC, vec![{ let mut v = b"sea\0\0\0\0\0".to_vec(); v.extend([0, 11, 0, 0]); v }]),
        ]);
        let fres = bfres_of(&[("other.dat", b"x"), ("stage.dzs", &dz)]);
        let arc = sarc_of(&[("Stage.bfres", &fres), ("junk", b"123")]);
        let files = sarc(&arc).unwrap();
        assert_eq!(files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["Stage.bfres", "junk"]);
        let got = bfres_file(files[0].1, "stage.dzs").unwrap();
        assert_eq!(got, dz);
        assert!(bfres_file(files[0].1, "room.dzr").is_none());
        assert_eq!(stage_table(got), Some(13));
        assert_eq!(exits(got), [("sea".to_string(), 11)]);
        let start = chunks(got)[1].start;
        let a = actor_at(got, start + 0x20 + 5, &["TRE"]).unwrap();
        assert_eq!((a.name.as_str(), a.params, a.pos), ("takara3", 7, [4.0, 5.0, 6.0]));
        assert!(actor_at(got, start, &["ACT"]).is_none());
    }
}

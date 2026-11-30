//! The classic `.pak` (version 11) beside the IoStore containers: it holds the loose files, among
//! them the localization (`.locres`) tables. Unencrypted, Oodle or uncompressed.

use crate::reader::Reader;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAGIC: u32 = 0x5A6F_12E1;
const VERSION: u32 = 11;
/// Key GUID, encrypted flag, magic, version, index offset and size, hash, five method names.
const FOOTER: u64 = 16 + 1 + 4 + 4 + 8 + 8 + 20 + 5 * 32;
/// Refuse sizes no localization file or index comes near.
const MAX_READ: u64 = 256 << 20;

pub struct Pak {
    path: PathBuf,
    methods: Vec<String>,
    /// Path below the mount point → offset of the entry's data.
    files: HashMap<String, u64>,
}

fn read_at(file: &mut File, offset: u64, len: u64) -> Result<Vec<u8>> {
    if len > MAX_READ {
        bail!("implausible size {len}");
    }
    let mut data = vec![0; len as usize];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut data)?;
    Ok(data)
}

/// The data offset of the "encoded entry" at `at` (bit 31 of the flags says it is 32 bits wide).
fn entry_offset(encoded: &[u8], at: usize) -> Result<u64> {
    let mut r = Reader::at(encoded, at);
    let flags = r.u32()?;
    // A block size that doesn't fit the six flag bits is stored first.
    if flags & 0x3f == 0x3f {
        r.u32()?;
    }
    Ok(if flags & (1 << 31) != 0 { r.u32()? as u64 } else { r.u64()? })
}

impl Pak {
    pub fn open(path: &Path) -> Result<Pak> {
        let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let size = file.metadata()?.len();
        let footer = read_at(&mut file, size.checked_sub(FOOTER).context("not a .pak")?, FOOTER)?;
        let mut r = Reader::at(&footer, 16);
        let encrypted = r.u8()?;
        if r.u32()? != MAGIC || r.u32()? != VERSION {
            bail!("not a version {VERSION} .pak");
        }
        if encrypted != 0 {
            bail!("encrypted .pak");
        }
        let (offset, len) = (r.u64()?, r.u64()?);
        r.bytes(20)?;
        let mut methods = vec!["None".to_string()];
        for _ in 0..5 {
            let name = r.bytes(32)?;
            methods.push(String::from_utf8_lossy(name.split(|&c| c == 0).next().unwrap_or_default()).into_owned());
        }

        let index = read_at(&mut file, offset, len)?;
        let mut r = Reader::new(&index);
        let _mount = r.fstring()?;
        let _entry_count = r.u32()?;
        let _path_hash_seed = r.u64()?;
        if r.u32()? != 0 {
            r.bytes(8 + 8 + 20)?; // path hash index
        }
        if r.u32()? == 0 {
            bail!(".pak has no directory index");
        }
        let (dir_offset, dir_len) = (r.u64()?, r.u64()?);
        r.bytes(20)?;
        let n = r.count(1)?;
        let encoded = r.bytes(n)?;

        let dirs = read_at(&mut file, dir_offset, dir_len)?;
        let mut r = Reader::new(&dirs);
        let mut files = HashMap::new();
        for _ in 0..r.count(8)? {
            let dir = r.fstring()?;
            let dir = dir.trim_start_matches('/');
            for _ in 0..r.count(8)? {
                let name = r.fstring()?;
                // Negative: an entry too unusual to encode. None of the files read here is.
                if let Ok(at) = usize::try_from(r.i32()?) {
                    files.insert(format!("{dir}{name}"), entry_offset(encoded, at)?);
                }
            }
        }
        Ok(Pak { path: path.to_path_buf(), methods, files })
    }

    pub fn contains(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let &start = self.files.get(path).with_context(|| format!("no file \"{path}\" in the .pak"))?;
        let mut file = File::open(&self.path)?;
        let size = file.metadata()?.len();
        // Each entry is preceded by its own header, which lists the compressed blocks.
        let head = read_at(&mut file, start, 64.min(size.saturating_sub(start)))?;
        let mut r = Reader::new(&head);
        let (_offset, compressed, len) = (r.u64()?, r.u64()?, r.u64()?);
        let method = r.u32()? as usize;
        r.bytes(20)?;
        if len > MAX_READ || compressed > MAX_READ {
            bail!("{path}: implausible size");
        }
        if method == 0 {
            return read_at(&mut file, start + r.pos as u64 + 5, len);
        }
        let name = self.methods.get(method).context("bad compression index")?;
        if name != "Oodle" {
            bail!("{path}: unsupported compression \"{name}\"");
        }
        let count = r.u32()? as usize;
        if count > (MAX_READ >> 16) as usize {
            bail!("{path}: implausible block count");
        }
        let table = read_at(&mut file, start + r.pos as u64, count as u64 * 16 + 5)?;
        let mut r = Reader::new(&table);
        let blocks = (0..count).map(|_| Ok((r.u64()?, r.u64()?))).collect::<Result<Vec<_>>>()?;
        let _encrypted = r.u8()?;
        let block_size = r.u32()? as u64;
        let mut oodle = oozextract::Extractor::new();
        let mut out = Vec::with_capacity(len as usize);
        for (from, to) in blocks {
            let raw = read_at(&mut file, start + from, to.checked_sub(from).context("bad block")?)?;
            let mut dec = vec![0; (len - out.len() as u64).min(block_size) as usize];
            let n = oodle.read_from_slice(&raw, &mut dec).map_err(|e| anyhow::anyhow!("Oodle: {e:?}"))?;
            if n != dec.len() {
                bail!("{path}: Oodle block gave {n} bytes, expected {}", dec.len());
            }
            out.extend_from_slice(&dec);
        }
        if out.len() as u64 != len {
            bail!("{path}: blocks give {} bytes, expected {len}", out.len());
        }
        Ok(out)
    }
}

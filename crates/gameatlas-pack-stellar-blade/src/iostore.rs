//! UE 4.26 IoStore containers (`.utoc` index + `.ucas` data), unencrypted, Oodle or uncompressed.
//!
//! Files are found by the directory index; `global.utoc` has no paths, so its chunks are read by
//! chunk type. Decompressed blocks are cached: many small packages share one 1 MiB block.

use crate::reader::Reader;
use anyhow::{Context, Result, bail};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `global.utoc` chunk types.
pub const CHUNK_SCRIPT_OBJECTS: u8 = 7;
pub const CHUNK_GLOBAL_NAMES: u8 = 8;

const MAGIC: &[u8; 16] = b"-==--==--==--==-";
const FLAG_ENCRYPTED: u8 = 2;
const FLAG_SIGNED: u8 = 4;
const FLAG_INDEXED: u8 = 8;
const NONE: u32 = u32::MAX;
const CACHE_BLOCKS: usize = 128;

#[derive(Debug, Clone, Copy)]
pub struct Block {
    pub offset: u64,
    pub compressed: u32,
    pub size: u32,
    pub method: u8,
}

/// A parsed `.utoc`.
#[derive(Debug, Default)]
pub struct Toc {
    pub block_size: u64,
    pub chunk_types: Vec<u8>,
    /// Uncompressed (offset, length) of every chunk.
    pub chunks: Vec<(u64, u64)>,
    pub blocks: Vec<Block>,
    /// Compression method names; index 0 is "None".
    pub methods: Vec<String>,
    /// (path below the mount point, chunk index).
    pub files: Vec<(String, u32)>,
}

fn le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |a, &x| (a << 8) | x as u64)
}
fn be(b: &[u8]) -> u64 {
    b.iter().fold(0, |a, &x| (a << 8) | x as u64)
}

impl Toc {
    pub fn parse(data: &[u8]) -> Result<Toc> {
        if data.get(..16) != Some(MAGIC) {
            bail!("not a .utoc");
        }
        let mut r = Reader::at(data, 20);
        let header_size = r.u32()? as usize;
        let entries = r.u32()? as usize;
        let block_count = r.u32()? as usize;
        let _block_entry_size = r.u32()?;
        let method_count = r.u32()? as usize;
        let method_len = r.u32()? as usize;
        let block_size = r.u32()? as u64;
        let dir_size = r.u32()? as usize;
        let flags = *data.get(80).context("header truncated")?;
        if flags & FLAG_ENCRYPTED != 0 {
            bail!("encrypted container");
        }
        if block_size == 0 || entries > data.len() / 22 || block_count > data.len() / 12 {
            bail!("implausible .utoc header");
        }
        r.pos = header_size;
        let mut chunk_types = Vec::with_capacity(entries);
        for _ in 0..entries {
            chunk_types.push(r.bytes(12)?[11]);
        }
        let mut chunks = Vec::with_capacity(entries);
        for _ in 0..entries {
            let e = r.bytes(10)?;
            chunks.push((be(&e[..5]), be(&e[5..])));
        }
        let mut blocks = Vec::with_capacity(block_count);
        for _ in 0..block_count {
            let e = r.bytes(12)?;
            blocks.push(Block { offset: le(&e[..5]), compressed: le(&e[5..8]) as u32, size: le(&e[8..11]) as u32, method: e[11] });
        }
        let mut methods = vec!["None".to_string()];
        for _ in 0..method_count {
            let s = r.bytes(method_len)?;
            methods.push(String::from_utf8_lossy(s.split(|&c| c == 0).next().unwrap_or_default()).into_owned());
        }
        if flags & FLAG_SIGNED != 0 {
            let hash = r.i32()? as usize;
            r.bytes(hash.saturating_mul(2).saturating_add(block_count * 20))?;
        }
        let files = if flags & FLAG_INDEXED != 0 && dir_size > 0 { directory(r.bytes(dir_size)?)? } else { Vec::new() };
        Ok(Toc { block_size, chunk_types, chunks, blocks, methods, files })
    }

    /// The blocks that hold chunk `chunk`.
    pub fn block_range(&self, chunk: u32) -> Result<std::ops::Range<usize>> {
        let &(off, len) = self.chunks.get(chunk as usize).context("chunk index out of range")?;
        let first = (off / self.block_size) as usize;
        let last = ((off + len.max(1) - 1) / self.block_size) as usize;
        if last >= self.blocks.len() {
            bail!("chunk {chunk} runs past the block table");
        }
        Ok(first..last + 1)
    }
}

fn directory(d: &[u8]) -> Result<Vec<(String, u32)>> {
    let mut r = Reader::new(d);
    let mount = r.fstring()?;
    let mount = mount.trim_start_matches("../").to_string();
    let n = r.count(16)?;
    let dirs = (0..n).map(|_| Ok([r.u32()?, r.u32()?, r.u32()?, r.u32()?])).collect::<Result<Vec<_>>>()?;
    let n = r.count(12)?;
    let files = (0..n).map(|_| Ok([r.u32()?, r.u32()?, r.u32()?])).collect::<Result<Vec<_>>>()?;
    let n = r.count(4)?;
    let strings = (0..n).map(|_| r.fstring()).collect::<Result<Vec<_>>>()?;
    let string = |i: u32| strings.get(i as usize).context("bad string index in directory");

    let mut out = Vec::with_capacity(files.len());
    let mut stack = vec![(0u32, mount)];
    let mut visited = 0usize;
    while let Some((mut di, prefix)) = stack.pop() {
        while di != NONE {
            visited += 1;
            let &[name, child, sibling, mut file] = dirs.get(di as usize).context("bad directory index")?;
            let here = if name == NONE { prefix.clone() } else { format!("{prefix}{}/", string(name)?) };
            while file != NONE {
                let &[fname, next, chunk] = files.get(file as usize).context("bad file index")?;
                out.push((format!("{here}{}", string(fname)?), chunk));
                file = next;
                if out.len() > files.len() {
                    bail!("directory index loops");
                }
            }
            if child != NONE {
                stack.push((child, here));
            }
            if visited > dirs.len() {
                bail!("directory index loops");
            }
            di = sibling;
        }
    }
    Ok(out)
}

struct Container {
    toc: Toc,
    ucas_path: PathBuf,
    ucas: Option<File>,
}

/// Every container in a `Paks` folder (not its sub-folders, so mods are left out).
pub struct Store {
    containers: Vec<Container>,
    index: HashMap<String, (usize, u32)>,
    cache: HashMap<(usize, usize), Arc<Vec<u8>>>,
    order: VecDeque<(usize, usize)>,
    oodle: oozextract::Extractor,
}

impl Store {
    pub fn open(paks: &Path) -> Result<Store> {
        let mut tocs: Vec<PathBuf> = std::fs::read_dir(paks)
            .with_context(|| format!("reading {}", paks.display()))?
            .map(|e| Ok(e?.path()))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "utoc"))
            .collect();
        // Main containers before the "optional" ones, so their files win a path clash.
        tocs.sort_by_key(|p| (p.to_string_lossy().contains("optional"), p.clone()));
        if tocs.is_empty() {
            bail!("no .utoc files in {}", paks.display());
        }
        let mut store = Store {
            containers: Vec::new(),
            index: HashMap::new(),
            cache: HashMap::new(),
            order: VecDeque::new(),
            oodle: oozextract::Extractor::new(),
        };
        for path in tocs {
            let toc = Toc::parse(&std::fs::read(&path)?).with_context(|| path.display().to_string())?;
            if let Some(m) = toc.methods.iter().find(|m| !matches!(m.as_str(), "None" | "Oodle")) {
                bail!("{}: unsupported compression \"{m}\"", path.display());
            }
            let n = store.containers.len();
            for (file, chunk) in &toc.files {
                store.index.entry(file.clone()).or_insert((n, *chunk));
            }
            store.containers.push(Container { toc, ucas_path: path.with_extension("ucas"), ucas: None });
        }
        Ok(store)
    }

    /// All file paths, e.g. `SB/Content/Local/Data/ItemTable.uasset`, sorted.
    pub fn paths(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.index.keys().map(String::as_str).collect();
        v.sort_unstable();
        v
    }

    pub fn contains(&self, path: &str) -> bool {
        self.index.contains_key(path)
    }

    pub fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let &(container, chunk) = self.index.get(path).with_context(|| format!("no file \"{path}\" in the game's containers"))?;
        self.read_chunk(container, chunk).with_context(|| path.to_string())
    }

    /// The first chunk of a type in `global.utoc` (script objects, global names).
    pub fn read_global(&mut self, chunk_type: u8) -> Result<Vec<u8>> {
        let (container, chunk) = self
            .containers
            .iter()
            .enumerate()
            .filter(|(_, c)| c.ucas_path.file_stem().is_some_and(|s| s == "global"))
            .find_map(|(i, c)| c.toc.chunk_types.iter().position(|&t| t == chunk_type).map(|p| (i, p as u32)))
            .with_context(|| format!("global.utoc has no chunk of type {chunk_type}"))?;
        self.read_chunk(container, chunk)
    }

    fn read_chunk(&mut self, container: usize, chunk: u32) -> Result<Vec<u8>> {
        let toc = &self.containers[container].toc;
        let range = toc.block_range(chunk)?;
        let (off, len) = toc.chunks[chunk as usize];
        let start = (off % toc.block_size) as usize;
        let mut data = Vec::new();
        for block in range {
            data.extend_from_slice(&self.block(container, block)?);
        }
        let end = start + len as usize;
        if end > data.len() {
            bail!("chunk is shorter than the index says");
        }
        data.truncate(end);
        data.drain(..start);
        Ok(data)
    }

    fn block(&mut self, container: usize, index: usize) -> Result<Arc<Vec<u8>>> {
        let key = (container, index);
        if let Some(b) = self.cache.get(&key) {
            return Ok(b.clone());
        }
        let c = &mut self.containers[container];
        let b = c.toc.blocks[index];
        if c.ucas.is_none() {
            c.ucas = Some(File::open(&c.ucas_path).with_context(|| format!("opening {}", c.ucas_path.display()))?);
        }
        let file = c.ucas.as_mut().context("no .ucas")?;
        let mut raw = vec![0u8; b.compressed as usize];
        file.seek(SeekFrom::Start(b.offset))?;
        file.read_exact(&mut raw)?;
        let method = c.toc.methods.get(b.method as usize).context("bad compression index")?;
        let out = if method == "None" {
            raw.truncate(b.size as usize);
            raw
        } else {
            let mut dec = vec![0u8; b.size as usize];
            let n = self.oodle.read_from_slice(&raw, &mut dec).map_err(|e| anyhow::anyhow!("Oodle: {e:?}"))?;
            if n != dec.len() {
                bail!("Oodle block gave {n} bytes, expected {}", dec.len());
            }
            dec
        };
        let out = Arc::new(out);
        if self.order.len() >= CACHE_BLOCKS
            && let Some(old) = self.order.pop_front()
        {
            self.cache.remove(&old);
        }
        self.order.push_back(key);
        self.cache.insert(key, out.clone());
        Ok(out)
    }
}

//! UnityFS asset bundles (Addressables `.bundle` files): a header, a block/directory table and data blocks
//! (uncompressed or LZ4/LZ4HC; LZMA is not supported). The directory lists the files inside: usually one
//! SerializedFile `CAB-<hash>` plus its `CAB-<hash>.resS` / `.resource` data.

use crate::reader::Reader;
use anyhow::{Context, Result, bail, ensure};

const FLAG_COMPRESSION: u32 = 0x3f;
const FLAG_INFO_AT_END: u32 = 0x80;
const FLAG_INFO_PADDING: u32 = 0x200;

#[derive(Debug)]
pub struct BundleFile {
    pub path: String,
    pub data: Vec<u8>,
}

#[derive(Debug)]
pub struct Bundle {
    pub format: u32,
    /// The engine version written in the header; `5.x.x` / `0.0.0` when stripped (Silksong).
    pub unity_version: String,
    pub unity_revision: String,
    pub files: Vec<BundleFile>,
}

pub fn is_bundle(data: &[u8]) -> bool {
    data.starts_with(b"UnityFS\0")
}

fn decompress(kind: u32, src: &[u8], size: usize) -> Result<Vec<u8>> {
    match kind {
        0 => {
            ensure!(src.len() == size, "stored block is {} bytes, expected {size}", src.len());
            Ok(src.to_vec())
        }
        2 | 3 => {
            let out = lz4_flex::block::decompress(src, size).context("LZ4 block")?;
            ensure!(out.len() == size, "LZ4 block gave {} bytes, expected {size}", out.len());
            Ok(out)
        }
        1 => bail!("LZMA-compressed bundles are not supported"),
        k => bail!("unknown bundle compression {k}"),
    }
}

/// The header up to the block table: format, versions, flags, and where the table is.
struct Header {
    format: u32,
    unity_version: String,
    unity_revision: String,
    info_packed: usize,
    info_size: usize,
    flags: u32,
    /// The end of the header: the block table follows here unless it is at the end of the file.
    after_header: usize,
}

fn header(data: &[u8]) -> Result<Header> {
    let mut r = Reader::new(data, true);
    let sig = r.cstr()?;
    ensure!(sig == "UnityFS", "not a UnityFS bundle ({sig:?})");
    let format = r.u32()?;
    ensure!((6..=8).contains(&format), "unsupported UnityFS format {format}");
    let unity_version = r.cstr()?;
    let unity_revision = r.cstr()?;
    let _size = r.i64()?;
    let info_packed = r.u32()? as usize;
    let info_size = r.u32()? as usize;
    let flags = r.u32()?;
    if format >= 7 {
        r.align(16);
    }
    Ok(Header { format, unity_version, unity_revision, info_packed, info_size, flags, after_header: r.pos })
}

type Blocks = Vec<(usize, usize, u32)>;
type Nodes = Vec<(usize, usize, String)>;

fn block_table(info: &[u8]) -> Result<(Blocks, Nodes)> {
    let mut t = Reader::new(info, true);
    t.skip(16)?; // hash
    let n = t.count(10)?;
    let mut blocks = Vec::with_capacity(n);
    for _ in 0..n {
        blocks.push((t.u32()? as usize, t.u32()? as usize, t.u16()? as u32));
    }
    let n = t.count(21)?;
    let mut nodes = Vec::with_capacity(n);
    for _ in 0..n {
        let offset = usize::try_from(t.i64()?).context("negative bundle node offset")?;
        let size = usize::try_from(t.i64()?).context("negative bundle node size")?;
        let _flags = t.u32()?;
        nodes.push((offset, size, t.cstr()?));
    }
    Ok((blocks, nodes))
}

/// The names of the files inside a bundle on disk (`CAB-<hash>`, `CAB-<hash>.resS`), reading only the header and
/// the block table: cheap enough to index a whole Addressables folder, so a reference to another bundle
/// (`archive:/CAB-<hash>/CAB-<hash>`) can be followed to its `.bundle` file.
pub fn file_names(path: &std::path::Path) -> Result<Vec<String>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let len = f.metadata()?.len();
    let mut head = vec![0; len.min(1024) as usize];
    f.read_exact(&mut head)?;
    let h = header(&head).with_context(|| path.display().to_string())?;
    let start = if h.flags & FLAG_INFO_AT_END != 0 {
        len.checked_sub(h.info_packed as u64).context("block table larger than the file")?
    } else {
        h.after_header as u64
    };
    f.seek(SeekFrom::Start(start))?;
    let mut packed = vec![0; h.info_packed];
    f.read_exact(&mut packed).with_context(|| format!("{}: block table", path.display()))?;
    let info = decompress(h.flags & FLAG_COMPRESSION, &packed, h.info_size).context("bundle block table")?;
    Ok(block_table(&info)?.1.into_iter().map(|n| n.2).collect())
}

impl Bundle {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let Header { format, unity_version, unity_revision, info_packed, info_size, flags, after_header } = header(data)?;
        let mut r = Reader::at(data, after_header, true);
        let packed = if flags & FLAG_INFO_AT_END != 0 {
            let start = data.len().checked_sub(info_packed).context("block table larger than the file")?;
            &data[start..]
        } else {
            r.take(info_packed)?
        };
        let info = decompress(flags & FLAG_COMPRESSION, packed, info_size).context("bundle block table")?;
        if flags & FLAG_INFO_PADDING != 0 {
            r.align(16);
        }
        let (blocks, nodes) = block_table(&info)?;

        let total: usize = blocks
            .iter()
            .try_fold(0usize, |acc, b| acc.checked_add(b.0))
            .context("bundle block size overflow")?;
        let mut stream = Vec::with_capacity(total);
        for (i, &(size, packed_size, bflags)) in blocks.iter().enumerate() {
            let src = r.take(packed_size).with_context(|| format!("block {i}"))?;
            stream.extend(decompress(bflags & FLAG_COMPRESSION, src, size).with_context(|| format!("block {i}"))?);
        }
        let files = nodes
            .into_iter()
            .map(|(offset, size, path)| {
                let end = offset.checked_add(size).with_context(|| format!("{path}: offset overflow"))?;
                let data = stream.get(offset..end).with_context(|| format!("{path} runs past the data"))?.to_vec();
                Ok(BundleFile { path, data })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self { format, unity_version, unity_revision, files })
    }

    pub fn file(&self, path: &str) -> Option<&BundleFile> {
        self.files.iter().find(|f| f.path.eq_ignore_ascii_case(path))
    }
}

// Tested with bundles built on the fly in tests/fixtures.rs.

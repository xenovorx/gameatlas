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

impl Bundle {
    pub fn parse(data: &[u8]) -> Result<Self> {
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

        let mut t = Reader::new(&info, true);
        t.skip(16)?; // hash
        let n = t.count(10)?;
        let mut blocks = Vec::with_capacity(n);
        for _ in 0..n {
            blocks.push((t.u32()? as usize, t.u32()? as usize, t.u16()? as u32));
        }
        let n = t.count(21)?;
        let mut nodes = Vec::with_capacity(n);
        for _ in 0..n {
            let offset = t.i64()? as usize;
            let size = t.i64()? as usize;
            let _flags = t.u32()?;
            nodes.push((offset, size, t.cstr()?));
        }

        let total: usize = blocks.iter().map(|b| b.0).sum();
        let mut stream = Vec::with_capacity(total);
        for (i, &(size, packed_size, bflags)) in blocks.iter().enumerate() {
            let src = r.take(packed_size).with_context(|| format!("block {i}"))?;
            stream.extend(decompress(bflags & FLAG_COMPRESSION, src, size).with_context(|| format!("block {i}"))?);
        }
        let files = nodes
            .into_iter()
            .map(|(offset, size, path)| {
                let data = stream.get(offset..offset + size).with_context(|| format!("{path} runs past the data"))?.to_vec();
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

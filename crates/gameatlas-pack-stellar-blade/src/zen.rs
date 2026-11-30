//! UE 4.26 "zen" packages (what IoStore holds instead of classic `.uasset`/`.umap`) and the
//! global script-object table that names their native classes.

use crate::iostore::{CHUNK_GLOBAL_NAMES, CHUNK_SCRIPT_OBJECTS, Store};
use crate::reader::{Reader, latin1, utf16};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;

const SUMMARY_SIZE: usize = 64;
const EXPORT_SIZE: usize = 72;
const COMMAND_SERIALIZE: u32 = 1;

/// A name batch: big-endian 16-bit headers (high bit = UTF-16, 2-byte aligned) before each string.
pub fn read_names(data: &[u8]) -> Result<Vec<String>> {
    let mut r = Reader::new(data);
    let mut names = Vec::new();
    while r.remaining() >= 2 {
        let header = u16::from_be_bytes(r.array()?);
        let len = (header & 0x7fff) as usize;
        if header & 0x8000 != 0 {
            r.pos += r.pos & 1;
            names.push(utf16(r.bytes(len * 2)?));
        } else {
            names.push(latin1(r.bytes(len)?));
        }
    }
    Ok(names)
}

/// `FName` as text: number `n > 0` is the suffix `_{n-1}`.
pub fn join_name(base: &str, number: u32) -> String {
    if number == 0 { base.to_string() } else { format!("{base}_{}", number - 1) }
}

/// An `FPackageObjectIndex`: the top two bits say what it points at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectIndex(pub u64);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ObjectKind {
    Export,
    ScriptImport,
    PackageImport,
    Null,
}

impl ObjectIndex {
    pub fn kind(self) -> ObjectKind {
        match self.0 >> 62 {
            0 => ObjectKind::Export,
            1 => ObjectKind::ScriptImport,
            2 => ObjectKind::PackageImport,
            _ => ObjectKind::Null,
        }
    }

    /// The export number, if this points at an export of the same package.
    pub fn export(self) -> Option<usize> {
        (self.kind() == ObjectKind::Export).then_some((self.0 & 0xffff_ffff) as usize)
    }
}

/// Native classes and objects (`/Script/...`), from `global.utoc`.
#[derive(Debug, Default)]
pub struct ScriptObjects {
    names: HashMap<u64, String>,
}

impl ScriptObjects {
    pub fn parse(names: &[u8], meta: &[u8]) -> Result<ScriptObjects> {
        let names = read_names(names)?;
        let mut r = Reader::new(meta);
        let n = r.count(32)?;
        let mut out = HashMap::with_capacity(n);
        for _ in 0..n {
            let (index, number) = (r.u32()?, r.u32()?);
            let global = r.u64()?;
            r.bytes(16)?; // outer, CDO class
            let base = names.get((index & 0x3fff_ffff) as usize).context("bad global name index")?;
            out.insert(global, join_name(base, number));
        }
        Ok(ScriptObjects { names: out })
    }

    pub fn load(store: &mut Store) -> Result<ScriptObjects> {
        let names = store.read_global(CHUNK_GLOBAL_NAMES)?;
        let meta = store.read_global(CHUNK_SCRIPT_OBJECTS)?;
        ScriptObjects::parse(&names, &meta)
    }

    pub fn name(&self, index: ObjectIndex) -> Option<&str> {
        self.names.get(&index.0).map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub struct Export {
    pub name: String,
    pub outer: ObjectIndex,
    pub class: ObjectIndex,
    /// Where the export's serialized bytes are in [`Package::data`].
    pub offset: usize,
    pub size: usize,
}

pub struct Package {
    pub data: Vec<u8>,
    pub flags: u32,
    pub names: Vec<String>,
    pub imports: Vec<ObjectIndex>,
    pub exports: Vec<Export>,
}

impl Package {
    pub fn parse(data: Vec<u8>) -> Result<Package> {
        let mut r = Reader::at(&data, 16);
        let flags = r.u32()?;
        let _cooked_header_size = r.u32()?;
        let mut section = || -> Result<usize> { Ok(r.u32()? as usize) };
        let names_offset = section()?;
        let names_size = section()?;
        let _hashes_offset = section()?;
        let _hashes_size = section()?;
        let import_offset = section()?;
        let export_offset = section()?;
        let bundle_offset = section()?;
        let graph_offset = section()?;
        let graph_size = section()?;
        if data.len() < SUMMARY_SIZE || import_offset > export_offset || export_offset > bundle_offset || bundle_offset > graph_offset {
            bail!("not a zen package");
        }

        let names = read_names(data.get(names_offset..names_offset + names_size).context("name map out of range")?)?;

        let mut r = Reader::at(&data, import_offset);
        let imports = (0..(export_offset - import_offset) / 8).map(|_| Ok(ObjectIndex(r.u64()?))).collect::<Result<Vec<_>>>()?;

        let count = (bundle_offset - export_offset) / EXPORT_SIZE;
        let mut r = Reader::at(&data, export_offset);
        let mut exports = Vec::new();
        for _ in 0..count {
            let _cooked_offset = r.u64()?;
            let size = r.u64()? as usize;
            let (index, number) = (r.u32()?, r.u32()?);
            let outer = ObjectIndex(r.u64()?);
            let class = ObjectIndex(r.u64()?);
            r.bytes(EXPORT_SIZE - 40)?; // super, template, global import, flags
            let base = names.get((index & 0x3fff_ffff) as usize).context("bad export name index")?;
            exports.push(Export { name: join_name(base, number), outer, class, offset: usize::MAX, size });
        }

        // Export data follows the header in export-bundle order. The bundle count isn't stored:
        // (first, count) headers run until they cover the two commands of every export.
        let mut r = Reader::at(&data, bundle_offset);
        let mut headers = Vec::new();
        let mut total = 0usize;
        while total < 2 * count {
            let (first, n) = (r.u32()? as usize, r.u32()? as usize);
            if first != total || n == 0 {
                bail!("bad export bundle header");
            }
            headers.push((first, n));
            total += n;
        }
        let entries = r.pos;
        let mut pos = graph_offset + graph_size;
        for (first, n) in headers {
            for k in 0..n {
                let mut e = Reader::at(&data, entries + (first + k) * 8);
                let (local, command) = (e.u32()? as usize, e.u32()?);
                if command == COMMAND_SERIALIZE {
                    let export = exports.get_mut(local).context("bundle names a missing export")?;
                    export.offset = pos;
                    pos = pos.checked_add(export.size).context("export size overflow")?;
                }
            }
        }
        if let Some(e) = exports.iter().find(|e| e.offset.checked_add(e.size).is_none_or(|end| end > data.len())) {
            bail!("export \"{}\" runs past the package", e.name);
        }
        Ok(Package { data, flags, names, imports, exports })
    }

    /// The serialized bytes of export `i`.
    pub fn export_data(&self, i: usize) -> Result<&[u8]> {
        let e = self.exports.get(i).context("no such export")?;
        self.data.get(e.offset..e.offset + e.size).context("export out of range")
    }

    /// The first export that isn't a class default object: the asset itself.
    pub fn main_export(&self) -> Result<usize> {
        self.exports.iter().position(|e| !e.name.starts_with("Default__")).context("package has no asset export")
    }
}

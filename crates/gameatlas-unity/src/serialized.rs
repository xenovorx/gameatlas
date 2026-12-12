//! SerializedFile: Unity's asset file (`levelN`, `resources.assets`, `globalgamemanagers`, a bundle's `CAB-…`).
//! Format versions 17–22 (Unity 2017.x–6000.x); the v22 header has 64-bit sizes.

use crate::reader::Reader;
use crate::typetree::{self, TypeTree};
use crate::value::Value;
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashMap;

/// Class ids used here.
pub mod class {
    pub const GAME_OBJECT: i32 = 1;
    pub const TRANSFORM: i32 = 4;
    pub const TEXTURE_2D: i32 = 28;
    pub const MONO_BEHAVIOUR: i32 = 114;
    pub const MONO_SCRIPT: i32 = 115;
    pub const BUILD_SETTINGS: i32 = 141;
    pub const ASSET_BUNDLE: i32 = 142;
    pub const SPRITE_RENDERER: i32 = 212;
    pub const SPRITE: i32 = 213;
    pub const RECT_TRANSFORM: i32 = 224;
    pub const SPRITE_ATLAS: i32 = 687_078_895;
}

#[derive(Debug, Clone)]
pub struct SerializedType {
    pub class_id: i32,
    pub stripped: bool,
    pub script_type_index: i16,
    pub script_id: Option<[u8; 16]>,
    /// Empty when the file has no type trees.
    pub tree: TypeTree,
}

#[derive(Debug, Clone, Copy)]
pub struct ObjectInfo {
    pub path_id: i64,
    /// Absolute offset of the object's bytes in the file.
    pub offset: usize,
    pub size: usize,
    pub type_index: usize,
    pub class_id: i32,
}

#[derive(Debug, Clone)]
pub struct External {
    pub guid: [u8; 16],
    /// As written: `archive:/CAB-…/CAB-…`, `globalgamemanagers.assets`, `library/unity default resources`.
    pub path: String,
}

impl External {
    /// The file name the path points at (after the last `/`), lower case.
    pub fn file_name(&self) -> String {
        self.path.rsplit('/').next().unwrap_or(&self.path).to_ascii_lowercase()
    }
}

pub struct SerializedFile {
    pub name: String,
    pub data: Vec<u8>,
    pub version: u32,
    pub unity_version: String,
    pub big_endian: bool,
    pub type_trees: bool,
    pub types: Vec<SerializedType>,
    pub objects: Vec<ObjectInfo>,
    pub externals: Vec<External>,
    index: HashMap<i64, usize>,
}

impl std::fmt::Debug for SerializedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SerializedFile")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("unity_version", &self.unity_version)
            .field("objects", &self.objects.len())
            .finish()
    }
}

/// Whether these bytes look like a SerializedFile (and not a bundle or a resource blob).
pub fn looks_serialized(data: &[u8]) -> bool {
    if data.len() < 48 || data.starts_with(b"UnityFS") {
        return false;
    }
    let mut r = Reader::new(data, true);
    let (Ok(_), Ok(_), Ok(version)) = (r.u32(), r.u32(), r.u32()) else { return false };
    (9..=50).contains(&version)
}

impl SerializedFile {
    pub fn parse(name: impl Into<String>, data: Vec<u8>) -> Result<Self> {
        let name = name.into();
        let (version, big_endian, unity_version, type_trees, types, objects, externals) =
            parse_meta(&data).with_context(|| format!("reading {name}"))?;
        let index = objects.iter().enumerate().map(|(i, o)| (o.path_id, i)).collect();
        Ok(Self { name, data, version, unity_version, big_endian, type_trees, types, objects, externals, index })
    }

    pub fn object(&self, path_id: i64) -> Option<&ObjectInfo> {
        self.index.get(&path_id).map(|&i| &self.objects[i])
    }

    pub fn objects_of(&self, class_id: i32) -> impl Iterator<Item = &ObjectInfo> + '_ {
        self.objects.iter().filter(move |o| o.class_id == class_id)
    }

    /// The object's raw bytes.
    pub fn raw(&self, o: &ObjectInfo) -> Result<&[u8]> {
        o.offset
            .checked_add(o.size)
            .and_then(|end| self.data.get(o.offset..end))
            .context("object runs past the end of the file")
    }

    /// The type tree used for an object: the file's own, else the built-in layout.
    pub fn tree(&self, o: &ObjectInfo) -> Result<&TypeTree> {
        let t = &self.types[o.type_index].tree;
        if !t.is_empty() {
            return Ok(t);
        }
        typetree::builtin(o.class_id)
            .with_context(|| format!("{}: class {} has no type tree and no built-in layout", self.name, o.class_id))
    }

    /// Decode an object.
    pub fn read(&self, o: &ObjectInfo) -> Result<Value> {
        self.read_prefix(o).map(|(v, _)| v)
    }

    /// Decode an object and return the bytes after what the type tree covered (a MonoBehaviour read with the
    /// built-in layout stops after `m_Name`: its script fields follow).
    pub fn read_prefix(&self, o: &ObjectInfo) -> Result<(Value, &[u8])> {
        let raw = self.raw(o)?;
        let mut r = Reader::new(raw, self.big_endian);
        let v = self.tree(o)?.read(&mut r).with_context(|| format!("{}: object {} (class {})", self.name, o.path_id, o.class_id))?;
        Ok((v, &raw[r.pos.min(raw.len())..]))
    }

    /// The type's index into the file's script type list (MonoBehaviours), or -1.
    pub fn script_type_index(&self, o: &ObjectInfo) -> i16 {
        self.types[o.type_index].script_type_index
    }
}

type Meta = (u32, bool, String, bool, Vec<SerializedType>, Vec<ObjectInfo>, Vec<External>);

fn parse_meta(data: &[u8]) -> Result<Meta> {
    let mut h = Reader::new(data, true);
    let _meta_size = h.u32()?;
    let mut file_size = h.u32()? as u64;
    let version = h.u32()?;
    let mut data_offset = h.u32()? as u64;
    ensure!((17..=50).contains(&version), "unsupported SerializedFile version {version} (Unity 2017.3 and newer)");
    let big_endian = h.u8()? != 0;
    h.skip(3)?;
    if version >= 22 {
        let _meta_size = h.u32()?;
        file_size = h.u64()?;
        data_offset = h.u64()?;
        h.skip(8)?;
    }
    let file_size = usize::try_from(file_size).context("file size overflow")?;
    ensure!(file_size <= data.len(), "file is cut short ({} of {file_size} bytes)", data.len());
    let data_offset = usize::try_from(data_offset).context("data offset overflow")?;

    let mut r = Reader::at(data, h.pos, big_endian);
    let unity_version = r.cstr()?;
    let _platform = r.i32()?;
    let type_trees = r.bool()?;

    let n = r.count(4)?;
    let mut types = Vec::with_capacity(n);
    for _ in 0..n {
        types.push(read_type(&mut r, version, type_trees, false)?);
    }

    let n = r.count(20)?;
    let mut objects = Vec::with_capacity(n);
    for _ in 0..n {
        r.align(4);
        let path_id = r.i64()?;
        let start = if version >= 22 {
            u64::try_from(r.i64()?).context("negative object offset")?
        } else {
            u64::from(r.u32()?)
        };
        let size = r.u32()? as usize;
        let type_index = r.i32()?;
        let Some(t) = usize::try_from(type_index).ok().filter(|&t| t < types.len()) else {
            bail!("object {path_id}: type index {type_index} out of range");
        };
        let start_usize = usize::try_from(start).context("object offset overflow")?;
        let offset = data_offset.checked_add(start_usize).context("object offset overflow")?;
        let end = offset.checked_add(size).context("object size overflow")?;
        ensure!(end <= data.len(), "object {path_id} runs past the end of the file");
        objects.push(ObjectInfo { path_id, offset, size, type_index: t, class_id: types[t].class_id });
    }

    let n = r.count(12)?;
    for _ in 0..n {
        let _file = r.i32()?;
        r.align(4);
        let _id = r.i64()?;
    }

    let n = r.count(21)?;
    let mut externals = Vec::with_capacity(n);
    for _ in 0..n {
        let _empty = r.cstr()?;
        let guid: [u8; 16] = r.take(16)?.try_into().unwrap();
        let _kind = r.i32()?;
        let path = r.cstr()?;
        externals.push(External { guid, path });
    }
    // Reference types (v20+) and user information follow; nothing here needs them.
    Ok((version, big_endian, unity_version, type_trees, types, objects, externals))
}

fn read_type(r: &mut Reader, version: u32, type_trees: bool, is_ref: bool) -> Result<SerializedType> {
    let class_id = r.i32()?;
    let stripped = r.bool()?;
    let script_type_index = r.i16()?;
    let mut script_id = None;
    if (is_ref && script_type_index >= 0) || class_id == class::MONO_BEHAVIOUR {
        script_id = Some(r.take(16)?.try_into().unwrap());
    }
    let _old_type_hash = r.take(16)?;
    let mut tree = TypeTree::default();
    if type_trees {
        tree = TypeTree::parse_blob(r, version).with_context(|| format!("type tree of class {class_id}"))?;
        if version >= 21 {
            if is_ref {
                let _class = r.cstr()?;
                let _ns = r.cstr()?;
                let _asm = r.cstr()?;
            } else {
                let n = r.count(4)?;
                let skip_bytes = n.checked_mul(4).context("type dependency count overflow")?;
                r.skip(skip_bytes)?;
            }
        }
    }
    Ok(SerializedType { class_id, stripped, script_type_index, script_id, tree })
}

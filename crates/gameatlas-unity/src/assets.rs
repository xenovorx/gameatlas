//! A set of loaded Unity files that can follow references (`PPtr`) between them, and read texture data kept in
//! `.resS` / `.resource` files (from a bundle, or next to the asset file on disk, read by range).

use crate::bundle::{self, Bundle};
use crate::serialized::{ObjectInfo, SerializedFile, looks_serialized};
use crate::value::{PPtr, Value};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// An object in an [`Assets`] set: which file, which path id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjRef {
    pub file: usize,
    pub path_id: i64,
}

#[derive(Default)]
pub struct Assets {
    pub files: Vec<SerializedFile>,
    by_name: HashMap<String, usize>,
    /// Resource data from bundles, by lower-case file name.
    blobs: HashMap<String, Vec<u8>>,
    /// Folders to look in for resource files named by a loose asset file (`resources.assets.resS`).
    dirs: Vec<PathBuf>,
}

fn key(name: &str) -> String {
    name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase()
}

impl Assets {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load an asset file or a bundle from disk; a loose file's folder is also searched for its `.resS`.
    pub fn load(&mut self, path: &Path) -> Result<Vec<usize>> {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        if let Some(dir) = path.parent()
            && !self.dirs.iter().any(|d| d == dir)
        {
            self.dirs.push(dir.to_path_buf());
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.add(&name, data).with_context(|| format!("loading {}", path.display()))
    }

    /// Add an asset file or a bundle from memory. Returns the indices of the asset files added.
    pub fn add(&mut self, name: &str, data: Vec<u8>) -> Result<Vec<usize>> {
        if bundle::is_bundle(&data) {
            let b = Bundle::parse(&data)?;
            let mut added = Vec::new();
            for f in b.files {
                if looks_serialized(&f.data) && !f.path.ends_with(".resS") && !f.path.ends_with(".resource") {
                    added.push(self.add_serialized(SerializedFile::parse(f.path, f.data)?));
                } else {
                    self.blobs.insert(key(&f.path), f.data);
                }
            }
            return Ok(added);
        }
        if !looks_serialized(&data) {
            bail!("{name} is neither a Unity asset file nor a UnityFS bundle");
        }
        Ok(vec![self.add_serialized(SerializedFile::parse(name, data)?)])
    }

    fn add_serialized(&mut self, f: SerializedFile) -> usize {
        let i = self.files.len();
        self.by_name.insert(key(&f.name), i);
        self.files.push(f);
        i
    }

    pub fn file_index(&self, name: &str) -> Option<usize> {
        self.by_name.get(&key(name)).copied()
    }

    pub fn info(&self, o: ObjRef) -> Option<&ObjectInfo> {
        self.files.get(o.file)?.object(o.path_id)
    }

    /// Where a reference made from `from` points; `None` for null references and files not loaded.
    pub fn resolve(&self, from: usize, p: PPtr) -> Option<ObjRef> {
        if p.is_null() {
            return None;
        }
        let file = if p.file_id == 0 {
            from
        } else {
            let ext = self.files.get(from)?.externals.get(usize::try_from(p.file_id - 1).ok()?)?;
            self.file_index(&ext.file_name())?
        };
        self.files[file].object(p.path_id).map(|_| ObjRef { file, path_id: p.path_id })
    }

    pub fn read(&self, o: ObjRef) -> Result<Value> {
        let f = &self.files[o.file];
        let info = f.object(o.path_id).with_context(|| format!("{}: no object {}", f.name, o.path_id))?;
        f.read(info)
    }

    /// Follow a reference from `from` and decode the object.
    pub fn read_ptr(&self, from: usize, p: PPtr) -> Result<(ObjRef, Value)> {
        let o = self.resolve(from, p).with_context(|| format!("reference {p:?} from {} not loaded", self.files[from].name))?;
        Ok((o, self.read(o)?))
    }

    /// Every object of a class in every loaded file.
    pub fn objects_of(&self, class_id: i32) -> impl Iterator<Item = ObjRef> + '_ {
        self.files.iter().enumerate().flat_map(move |(i, f)| f.objects_of(class_id).map(move |o| ObjRef { file: i, path_id: o.path_id }))
    }

    /// `size` bytes at `offset` of a resource file (`StreamingInfo.path`): from a loaded bundle, else from disk.
    pub fn resource(&self, path: &str, offset: u64, size: usize) -> Result<Vec<u8>> {
        let k = key(path);
        if let Some(b) = self.blobs.get(&k) {
            let start = offset as usize;
            return b.get(start..start + size).map(<[u8]>::to_vec).with_context(|| format!("{path}: range out of bounds"));
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        for d in &self.dirs {
            let p = d.join(name);
            if p.is_file() {
                let mut f = std::fs::File::open(&p).with_context(|| format!("opening {}", p.display()))?;
                f.seek(SeekFrom::Start(offset))?;
                let mut out = vec![0; size];
                f.read_exact(&mut out).with_context(|| format!("reading {} bytes at {offset} of {}", size, p.display()))?;
                return Ok(out);
            }
        }
        bail!("resource file {path} not found (load its bundle, or keep it next to the asset file)")
    }
}

//! `.usmap` type maps (version 0, uncompressed), as dumped by UE4SS: the field names and types
//! that unversioned packages leave out.

use crate::reader::{Reader, latin1};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum PropType {
    Byte,
    Bool,
    Int,
    Float,
    Object,
    Name,
    Delegate,
    Double,
    Array(Box<PropType>),
    Struct(String),
    Str,
    Text,
    Interface,
    MulticastDelegate,
    WeakObject,
    LazyObject,
    AssetObject,
    SoftObject,
    UInt64,
    UInt32,
    UInt16,
    Int64,
    Int16,
    Int8,
    Map(Box<PropType>, Box<PropType>),
    Set(Box<PropType>),
    Enum(Box<PropType>, String),
    FieldPath,
}

#[derive(Debug, Clone)]
pub struct Struct {
    pub parent: Option<String>,
    /// One slot per serializable index of this struct itself (static arrays take several).
    pub slots: Vec<Option<(String, PropType)>>,
}

#[derive(Debug, Default)]
pub struct Usmap {
    pub enums: HashMap<String, Vec<String>>,
    pub structs: HashMap<String, Struct>,
}

fn prop_type(r: &mut Reader, names: &[String], depth: u32) -> Result<PropType> {
    use PropType as T;
    if depth > 8 {
        bail!("property type nested too deep");
    }
    let inner = |r: &mut Reader| prop_type(r, names, depth + 1).map(Box::new);
    Ok(match r.u8()? {
        0 => T::Byte,
        1 => T::Bool,
        2 => T::Int,
        3 => T::Float,
        4 => T::Object,
        5 => T::Name,
        6 => T::Delegate,
        7 => T::Double,
        8 => T::Array(inner(r)?),
        9 => T::Struct(name(r, names)?),
        10 => T::Str,
        11 => T::Text,
        12 => T::Interface,
        13 => T::MulticastDelegate,
        14 => T::WeakObject,
        15 => T::LazyObject,
        16 => T::AssetObject,
        17 => T::SoftObject,
        18 => T::UInt64,
        19 => T::UInt32,
        20 => T::UInt16,
        21 => T::Int64,
        22 => T::Int16,
        23 => T::Int8,
        24 => {
            let k = inner(r)?;
            T::Map(k, inner(r)?)
        }
        25 => T::Set(inner(r)?),
        26 => {
            let i = inner(r)?;
            T::Enum(i, name(r, names)?)
        }
        27 => T::FieldPath,
        other => bail!("unknown usmap property type {other}"),
    })
}

fn name(r: &mut Reader, names: &[String]) -> Result<String> {
    let i = r.u32()? as usize;
    names.get(i).cloned().with_context(|| format!("usmap name index {i} out of range"))
}

impl Usmap {
    pub fn parse(data: &[u8]) -> Result<Usmap> {
        let mut r = Reader::new(data);
        let (magic, version, compression) = (r.u16()?, r.u8()?, r.u8()?);
        if magic != 0x30c4 || version != 0 || compression != 0 {
            bail!("unsupported .usmap (magic {magic:#x}, version {version}, compression {compression})");
        }
        r.bytes(8)?; // compressed and uncompressed size
        let n = r.u32()? as usize;
        let mut names = Vec::new();
        for _ in 0..n {
            let len = r.u8()? as usize;
            names.push(latin1(r.bytes(len)?));
        }
        let mut map = Usmap::default();
        for _ in 0..r.u32()? {
            let key = name(&mut r, &names)?;
            let count = r.u8()?;
            let values = (0..count).map(|_| name(&mut r, &names)).collect::<Result<Vec<_>>>()?;
            map.enums.insert(key, values);
        }
        for _ in 0..r.u32()? {
            let key = name(&mut r, &names)?;
            let parent = match r.u32()? {
                u32::MAX => None,
                i => Some(names.get(i as usize).cloned().context("bad parent struct name")?),
            };
            let slot_count = r.u16()? as usize;
            let prop_count = r.u16()?;
            let mut slots = vec![None; slot_count];
            for _ in 0..prop_count {
                let index = r.u16()? as usize;
                let dim = r.u8()? as usize;
                let pname = name(&mut r, &names)?;
                let ty = prop_type(&mut r, &names, 0)?;
                for k in 0..dim {
                    if let Some(slot) = slots.get_mut(index + k) {
                        let n = if dim == 1 { pname.clone() } else { format!("{pname}[{k}]") };
                        *slot = Some((n, ty.clone()));
                    }
                }
            }
            map.structs.insert(key, Struct { parent, slots });
        }
        Ok(map)
    }

    /// The property list in unversioned order: the struct's own properties, then its parent's
    /// (the order of `UStruct::PropertyLink`).
    pub fn flat(&self, name: &str) -> Result<Vec<Option<(&str, &PropType)>>> {
        let mut out = Vec::new();
        let mut next = Some(name);
        for _ in 0..64 {
            let Some(n) = next else { return Ok(out) };
            let s = self.structs.get(n).with_context(|| format!("struct \"{n}\" is not in the .usmap"))?;
            out.extend(s.slots.iter().map(|p| p.as_ref().map(|(n, t)| (n.as_str(), t))));
            next = s.parent.as_deref();
        }
        bail!("struct \"{name}\" has a parent loop")
    }
}

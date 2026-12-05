//! Type trees: the field list Unity writes next to each object type (when the build keeps them), and the reader
//! that turns an object's bytes into a [`Value`] by walking it.
//!
//! Player builds that strip type trees (Hollow Knight's `levelN` and `resources.assets`) fall back to
//! [`builtin`]: the release layouts of the few engine classes the pack builders need, for Unity 6000.0, in
//! `layouts/unity-6000.0.txt` (dumped with UnityPy 1.25.4 and checked against the real files).

use crate::reader::Reader;
use crate::value::Value;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::sync::OnceLock;

/// `kAlignBytes`: align to 4 bytes after this field.
const ALIGN: i32 = 0x4000;

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub level: u8,
    pub ty: String,
    pub name: String,
    pub byte_size: i32,
    pub meta_flag: i32,
}

/// A type's fields, depth-first, with each node's children worked out once.
#[derive(Debug, Clone, Default)]
pub struct TypeTree {
    pub nodes: Vec<Node>,
    children: Vec<Vec<usize>>,
}

impl TypeTree {
    pub fn new(nodes: Vec<Node>) -> Self {
        let mut children = vec![Vec::new(); nodes.len()];
        let mut stack: Vec<usize> = Vec::new();
        for (i, n) in nodes.iter().enumerate() {
            while let Some(&top) = stack.last() {
                if nodes[top].level >= n.level {
                    stack.pop();
                } else {
                    break;
                }
            }
            if let Some(&parent) = stack.last() {
                children[parent].push(i);
            }
            stack.push(i);
        }
        Self { nodes, children }
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The root type's name (`GameObject`, `MonoBehaviour`, …).
    pub fn type_name(&self) -> &str {
        self.nodes.first().map(|n| n.ty.as_str()).unwrap_or("")
    }

    /// The type tree blob of SerializedFile v12+: node count, string buffer size, nodes, strings.
    pub fn parse_blob(r: &mut Reader, version: u32) -> Result<Self> {
        let count = r.count(24)?;
        let strings_len = r.i32()?;
        if strings_len < 0 {
            bail!("bad type tree string buffer size {strings_len}");
        }
        let mut raw = Vec::with_capacity(count);
        for _ in 0..count {
            let _version = r.u16()?;
            let level = r.u8()?;
            let _type_flags = r.u8()?;
            let ty = r.u32()?;
            let name = r.u32()?;
            let byte_size = r.i32()?;
            let _index = r.i32()?;
            let meta_flag = r.i32()?;
            if version >= 19 {
                let _ref_type_hash = r.u64()?;
            }
            raw.push((level, ty, name, byte_size, meta_flag));
        }
        let strings = r.take(strings_len as usize)?;
        let text = |off: u32| -> Result<String> {
            if off & 0x8000_0000 != 0 {
                let k = off & 0x7fff_ffff;
                return common_strings().get(&k).cloned().with_context(|| format!("unknown common string {k}"));
            }
            let rest = strings.get(off as usize..).context("type tree string offset out of range")?;
            let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
            Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
        };
        let nodes = raw
            .into_iter()
            .map(|(level, ty, name, byte_size, meta_flag)| {
                Ok(Node { level, ty: text(ty)?, name: text(name)?, byte_size, meta_flag })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self::new(nodes))
    }

    /// Decode one object's bytes.
    pub fn read(&self, r: &mut Reader) -> Result<Value> {
        if self.nodes.is_empty() {
            bail!("empty type tree");
        }
        self.read_node(0, r)
    }

    fn read_node(&self, i: usize, r: &mut Reader) -> Result<Value> {
        let node = &self.nodes[i];
        let kids = &self.children[i];
        let mut align = node.meta_flag & ALIGN != 0;
        let v = match node.ty.as_str() {
            "bool" => Value::Bool(r.bool()?),
            "SInt8" => Value::Int(r.u8()? as i8 as i64),
            "UInt8" | "char" => Value::UInt(r.u8()? as u64),
            "SInt16" | "short" => Value::Int(r.i16()? as i64),
            "UInt16" | "unsigned short" => Value::UInt(r.u16()? as u64),
            "SInt32" | "int" | "Type*" => Value::Int(r.i32()? as i64),
            "UInt32" | "unsigned int" => Value::UInt(r.u32()? as u64),
            "SInt64" | "long long" => Value::Int(r.i64()?),
            "UInt64" | "unsigned long long" | "FileSize" => Value::UInt(r.u64()?),
            "float" => Value::Float(r.f32()? as f64),
            "double" => Value::Float(r.f64()?),
            "string" => {
                if let Some(&a) = kids.first() {
                    align |= self.nodes[a].meta_flag & ALIGN != 0;
                }
                Value::String(r.lstr()?)
            }
            "TypelessData" => {
                let n = r.count(1)?;
                Value::Bytes(r.take(n)?.to_vec())
            }
            "ManagedReferencesRegistry" => bail!("SerializeReference data (ManagedReferencesRegistry) is not supported"),
            _ if kids.first().is_some_and(|&a| self.nodes[a].ty == "Array") => {
                let a = kids[0];
                align |= self.nodes[a].meta_flag & ALIGN != 0;
                self.read_array(a, r)?
            }
            "Array" => self.read_array(i, r)?,
            _ => {
                let mut fields = Vec::with_capacity(kids.len());
                for &k in kids {
                    let v = self.read_node(k, r).with_context(|| format!("{}.{}", node.name, self.nodes[k].name))?;
                    fields.push((self.nodes[k].name.clone(), v));
                }
                Value::Object(fields)
            }
        };
        if align {
            r.align(4);
        }
        Ok(v)
    }

    /// An `Array` node: `size`, then `data` that many times (bytes stay bytes).
    fn read_array(&self, a: usize, r: &mut Reader) -> Result<Value> {
        let kids = &self.children[a];
        let Some(&data) = kids.get(1) else { bail!("array without a data node") };
        let elem = &self.nodes[data];
        let min = elem.byte_size.max(1) as usize;
        let n = r.count(min)?;
        if matches!(elem.ty.as_str(), "UInt8" | "char" | "SInt8") && self.children[data].is_empty() {
            let b = r.take(n)?.to_vec();
            if elem.meta_flag & ALIGN != 0 {
                r.align(4);
            }
            return Ok(Value::Bytes(b));
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.read_node(data, r)?);
        }
        Ok(Value::Array(out))
    }
}

/// Unity's shared type-tree strings (offset → text), for node names whose offset has the high bit set.
pub fn common_strings() -> &'static HashMap<u32, String> {
    static MAP: OnceLock<HashMap<u32, String>> = OnceLock::new();
    MAP.get_or_init(|| {
        include_str!("../layouts/common-strings.txt")
            .lines()
            .filter_map(|l| {
                let (k, v) = l.split_once('\t')?;
                Some((k.parse().ok()?, v.to_string()))
            })
            .collect()
    })
}

/// The built-in layout of an engine class (Unity 6000.0 release), for files without type trees.
pub fn builtin(class_id: i32) -> Option<&'static TypeTree> {
    static MAP: OnceLock<HashMap<i32, TypeTree>> = OnceLock::new();
    MAP.get_or_init(|| parse_layouts(include_str!("../layouts/unity-6000.0.txt"))).get(&class_id)
}

fn parse_layouts(text: &str) -> HashMap<i32, TypeTree> {
    let mut out = HashMap::new();
    let mut current: Option<(i32, Vec<Node>)> = None;
    for line in text.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(rest) = line.strip_prefix("class ") {
            if let Some((id, nodes)) = current.take() {
                out.insert(id, TypeTree::new(nodes));
            }
            let id = rest.split_whitespace().next().and_then(|s| s.parse().ok()).expect("layout class id");
            current = Some((id, Vec::new()));
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let (Some((_, nodes)), [level, ty, name, size, meta, ..]) = (current.as_mut(), f.as_slice()) else {
            panic!("bad layout line: {line}");
        };
        nodes.push(Node {
            level: level.parse().expect("level"),
            ty: ty.to_string(),
            name: name.to_string(),
            byte_size: size.parse().expect("byte size"),
            meta_flag: meta.parse().expect("meta flag"),
        });
    }
    if let Some((id, nodes)) = current {
        out.insert(id, TypeTree::new(nodes));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(level: u8, ty: &str, name: &str, size: i32, meta: i32) -> Node {
        Node { level, ty: ty.into(), name: name.into(), byte_size: size, meta_flag: meta }
    }

    #[test]
    fn reads_strings_arrays_and_alignment() {
        let tree = TypeTree::new(vec![
            n(0, "Thing", "Base", -1, 0),
            n(1, "string", "m_Name", -1, 0),
            n(2, "Array", "Array", -1, ALIGN),
            n(3, "int", "size", 4, 0),
            n(3, "char", "data", 1, 0),
            n(1, "bool", "m_On", 1, ALIGN),
            n(1, "vector", "m_List", -1, 0),
            n(2, "Array", "Array", -1, 0),
            n(3, "int", "size", 4, 0),
            n(3, "Vector2f", "data", 8, 0),
            n(4, "float", "x", 4, 0),
            n(4, "float", "y", 4, 0),
            n(1, "SInt64", "m_Id", 8, 0),
        ]);
        let mut d = Vec::new();
        d.extend(3i32.to_le_bytes());
        d.extend(b"abc\0"); // "abc" + 1 pad byte
        d.extend([1, 0, 0, 0]); // bool + 3 pad
        d.extend(2i32.to_le_bytes());
        for f in [1.0f32, 2.0, 3.0, 4.0] {
            d.extend(f.to_le_bytes());
        }
        d.extend((-5i64).to_le_bytes());
        let v = tree.read(&mut Reader::new(&d, false)).unwrap();
        assert_eq!(v.str_of("m_Name").unwrap(), "abc");
        assert_eq!(v.field("m_On").unwrap().as_bool(), Some(true));
        let list = v.field("m_List").unwrap().as_array().unwrap();
        assert_eq!(list[1].floats(&["x", "y"]).unwrap(), [3.0, 4.0]);
        assert_eq!(v.i64_of("m_Id").unwrap(), -5);
    }

    #[test]
    fn builtin_layouts_load() {
        for (id, name) in [(1, "GameObject"), (4, "Transform"), (114, "MonoBehaviour"), (212, "SpriteRenderer"), (213, "Sprite"), (28, "Texture2D")] {
            let t = builtin(id).unwrap_or_else(|| panic!("no layout for {name}"));
            assert_eq!(t.type_name(), name);
        }
        assert!(common_strings().values().any(|s| s == "m_Name"));
    }
}

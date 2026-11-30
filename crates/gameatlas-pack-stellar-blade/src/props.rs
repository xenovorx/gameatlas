//! Unversioned property serialization (UE 4.26), decoded with a `.usmap` into JSON values.
//!
//! A property that was saved as "zero" is left out of the object. Values have no size prefix, so
//! an unknown one can't be skipped: it is an error, and the caller drops that export or table.

use crate::reader::Reader;
use crate::usmap::{PropType, Usmap};
use crate::zen::{Package, join_name};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

const MAX_DEPTH: u32 = 32;

pub struct PropReader<'a> {
    pub r: Reader<'a>,
    pub names: &'a [String],
    pub usmap: &'a Usmap,
    depth: u32,
}

impl<'a> PropReader<'a> {
    pub fn new(data: &'a [u8], names: &'a [String], usmap: &'a Usmap) -> Self {
        PropReader { r: Reader::new(data), names, usmap, depth: 0 }
    }

    /// A reader over one export's bytes.
    pub fn export(pkg: &'a Package, usmap: &'a Usmap, i: usize) -> Result<Self> {
        Ok(PropReader::new(pkg.export_data(i)?, &pkg.names, usmap))
    }

    pub fn fname(&mut self) -> Result<String> {
        let (index, number) = (self.r.u32()?, self.r.u32()?);
        let base = self.names.get((index & 0x3fff_ffff) as usize).with_context(|| format!("name index {index} out of range"))?;
        Ok(join_name(base, number))
    }

    /// An `FText`: only the histories cooked game data uses.
    fn ftext(&mut self) -> Result<Value> {
        let _flags = self.r.u32()?;
        Ok(match self.r.i8()? {
            -1 => {
                if self.r.u32()? != 0 {
                    json!(self.r.fstring()?)
                } else {
                    json!("")
                }
            }
            0 => {
                let (ns, key, text) = (self.r.fstring()?, self.r.fstring()?, self.r.fstring()?);
                json!({ "ns": ns, "key": key, "text": text })
            }
            11 => {
                let (table, key) = (self.fname()?, self.r.fstring()?);
                json!({ "table": table, "key": key })
            }
            other => bail!("unsupported FText history {other}"),
        })
    }

    /// The fragment header and zero mask: which property indices follow, and which are zero.
    fn header(&mut self) -> Result<Vec<(usize, bool)>> {
        let mut fragments = Vec::new();
        loop {
            let h = self.r.u16()?;
            let (skip, has_zeroes, last, values) = ((h & 0x7f) as usize, h & 0x80 != 0, h & 0x100 != 0, (h >> 9) as usize);
            fragments.push((skip, has_zeroes, values));
            if last {
                break;
            }
            if fragments.len() > 4096 {
                bail!("endless property header");
            }
        }
        // The mask only has bits for values of fragments flagged as containing zeroes.
        let bits: usize = fragments.iter().filter(|f| f.1).map(|f| f.2).sum();
        let mut mask = Vec::new();
        if bits > 0 && bits <= 8 {
            mask.push(self.r.u8()? as u32);
        } else if bits > 8 && bits <= 16 {
            mask.push(self.r.u16()? as u32);
        } else if bits > 16 {
            for _ in 0..bits.div_ceil(32) {
                mask.push(self.r.u32()?);
            }
        }
        let mut out = Vec::new();
        let (mut index, mut bit) = (0, 0);
        for (skip, has_zeroes, values) in fragments {
            index += skip;
            for _ in 0..values {
                let mut zero = false;
                if has_zeroes {
                    zero = mask[bit / 32] >> (bit % 32) & 1 != 0;
                    bit += 1;
                }
                out.push((index, zero));
                index += 1;
            }
        }
        Ok(out)
    }

    /// The properties of one struct or object of class `name`.
    pub fn properties(&mut self, name: &str) -> Result<Map<String, Value>> {
        let usmap = self.usmap;
        let flat = usmap.flat(name)?;
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            bail!("properties nested too deep");
        }
        let mut out = Map::new();
        for (index, zero) in self.header()? {
            let (pname, ty) = flat.get(index).copied().flatten().with_context(|| format!("{name}: no property at index {index} (is the .usmap older than the game?)"))?;
            if !zero {
                let v = self.value(ty).with_context(|| format!("{name}.{pname}"))?;
                out.insert(pname.to_string(), v);
            }
        }
        self.depth -= 1;
        Ok(out)
    }

    fn floats(&mut self, n: usize) -> Result<Value> {
        Ok(Value::Array((0..n).map(|_| Ok(json!(self.r.f32()?))).collect::<Result<_>>()?))
    }

    fn names_array(&mut self) -> Result<Value> {
        let n = self.r.count(8)?;
        Ok(Value::Array((0..n).map(|_| Ok(json!(self.fname()?))).collect::<Result<_>>()?))
    }

    fn struct_value(&mut self, name: &str) -> Result<Value> {
        Ok(match name {
            "Vector" | "Rotator" => self.floats(3)?,
            "Vector2D" => self.floats(2)?,
            "Vector4" | "Quat" | "LinearColor" => self.floats(4)?,
            "IntPoint" => json!([self.r.i32()?, self.r.i32()?]),
            "Color" => json!(self.r.array::<4>()?),
            "DateTime" | "Timespan" => json!(self.r.i64()?),
            "Box2D" => {
                let Value::Array(mut v) = self.floats(4)? else { unreachable!() };
                v.push(json!(self.r.u8()?));
                Value::Array(v)
            }
            "Box" => {
                let Value::Array(mut v) = self.floats(6)? else { unreachable!() };
                v.push(json!(self.r.u8()?));
                Value::Array(v)
            }
            "Guid" => json!(self.r.bytes(16)?.iter().map(|b| format!("{b:02x}")).collect::<String>()),
            "SoftObjectPath" | "SoftClassPath" => self.soft_path()?,
            "GameplayTag" => json!(self.fname()?),
            "GameplayTagContainer" => self.names_array()?,
            _ => Value::Object(self.properties(name)?),
        })
    }

    fn soft_path(&mut self) -> Result<Value> {
        Ok(json!([self.fname()?, self.r.fstring()?]))
    }

    /// A container element: unlike a single field, an enum there is stored as its name.
    fn item(&mut self, ty: &PropType) -> Result<Value> {
        match ty {
            PropType::Enum(..) => Ok(json!(self.fname()?)),
            _ => self.value(ty),
        }
    }

    pub fn value(&mut self, ty: &PropType) -> Result<Value> {
        use PropType as T;
        Ok(match ty {
            T::Bool => json!(self.r.u8()? != 0),
            T::Byte => json!(self.r.u8()?),
            T::Enum(inner, name) => {
                let v = self.value(inner)?;
                let known = v.as_u64().and_then(|i| self.usmap.enums.get(name)?.get(i as usize));
                known.map_or(v, |n| json!(n))
            }
            T::Int => json!(self.r.i32()?),
            T::UInt32 => json!(self.r.u32()?),
            T::Int64 => json!(self.r.i64()?),
            T::UInt64 => json!(self.r.u64()?),
            T::Int16 => json!(self.r.i16()?),
            T::UInt16 => json!(self.r.u16()?),
            T::Int8 => json!(self.r.i8()?),
            T::Float => json!(self.r.f32()?),
            T::Double => json!(self.r.f64()?),
            T::Name => json!(self.fname()?),
            T::Str => json!(self.r.fstring()?),
            T::Text => self.ftext()?,
            T::Object | T::WeakObject | T::LazyObject | T::Interface => json!(self.r.i32()?),
            T::SoftObject | T::AssetObject => self.soft_path()?,
            T::Struct(name) => self.struct_value(name)?,
            T::Array(inner) => {
                let n = self.r.count(1)?;
                Value::Array((0..n).map(|_| self.item(inner)).collect::<Result<_>>()?)
            }
            T::Set(inner) => {
                self.r.i32()?; // elements to remove: always 0 in cooked data
                let n = self.r.count(1)?;
                Value::Array((0..n).map(|_| self.item(inner)).collect::<Result<_>>()?)
            }
            T::Map(key, value) => {
                self.r.i32()?;
                let n = self.r.count(1)?;
                let mut out = Map::new();
                for _ in 0..n {
                    let k = match self.item(key)? {
                        Value::String(s) => s,
                        other => other.to_string(),
                    };
                    out.insert(k, self.item(value)?);
                }
                Value::Object(out)
            }
            T::Delegate => json!([self.r.i32()?, self.fname()?]),
            T::MulticastDelegate => {
                let n = self.r.count(12)?;
                Value::Array((0..n).map(|_| Ok(json!([self.r.i32()?, self.fname()?]))).collect::<Result<_>>()?)
            }
            T::FieldPath => {
                let path = self.names_array()?;
                json!([path, self.r.i32()?])
            }
        })
    }

    /// The end of a `UObject`'s base serialization: properties, then an optional object GUID.
    pub fn object(&mut self, class: &str) -> Result<Map<String, Value>> {
        let props = self.properties(class)?;
        if self.r.u32()? != 0 {
            self.r.bytes(16)?;
        }
        Ok(props)
    }
}

//! A small BYML (v7, little-endian) reader that turns a file into `serde_json::Value`.
//!
//! Enough for the game's parameter tables (`MapParam`, `GameBancInfo`...): hashes, arrays, strings,
//! numbers. Hash-keyed dictionaries (types 0x20/0x21) get their keys as hex strings.

use anyhow::{Context, Result, bail};
use serde_json::{Map, Number, Value};

struct Reader<'a> {
    d: &'a [u8],
    keys: Vec<String>,
    strings: Vec<String>,
}

impl Reader<'_> {
    fn u32(&self, o: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.d.get(o..o + 4).context("BYML truncated")?.try_into()?))
    }
    fn u24(&self, o: usize) -> Result<usize> {
        let b = self.d.get(o..o + 3).context("BYML truncated")?;
        Ok(b[0] as usize | (b[1] as usize) << 8 | (b[2] as usize) << 16)
    }
    fn u64(&self, o: usize) -> Result<u64> {
        Ok(u64::from_le_bytes(self.d.get(o..o + 8).context("BYML truncated")?.try_into()?))
    }

    fn string_table(&self, o: usize) -> Result<Vec<String>> {
        if o == 0 {
            return Ok(Vec::new());
        }
        if self.d.get(o) != Some(&0xC2) {
            bail!("BYML: string table expected at {o:#x}");
        }
        let n = self.u24(o + 1)?;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let s = o + self.u32(o + 4 + 4 * i)? as usize;
            let rest = self.d.get(s..).context("BYML string out of range")?;
            let len = rest.iter().position(|&b| b == 0).context("BYML string not terminated")?;
            out.push(String::from_utf8_lossy(&rest[..len]).into_owned());
        }
        Ok(out)
    }

    fn value(&self, ty: u8, v: u32, depth: usize) -> Result<Value> {
        Ok(match ty {
            0xA0 => Value::String(self.strings.get(v as usize).context("BYML string index")?.clone()),
            0xD0 => Value::Bool(v != 0),
            0xD1 => Value::from(v as i32),
            0xD2 => Number::from_f64(f32::from_bits(v) as f64).map(Value::Number).unwrap_or(Value::Null),
            0xD3 => Value::from(v),
            0xD4 => Value::from(self.u64(v as usize)? as i64),
            0xD5 => Value::from(self.u64(v as usize)?),
            0xD6 => Number::from_f64(f64::from_bits(self.u64(v as usize)?)).map(Value::Number).unwrap_or(Value::Null),
            0xE1 | 0xFF => Value::Null,
            0xC0 | 0xC1 | 0x20 | 0x21 => self.node(v as usize, depth + 1)?,
            _ => Value::String(format!("<byml type {ty:#x}>")),
        })
    }

    fn node(&self, o: usize, depth: usize) -> Result<Value> {
        if depth > 64 {
            bail!("BYML nested too deep");
        }
        let ty = *self.d.get(o).context("BYML node out of range")?;
        let n = self.u24(o + 1)?;
        match ty {
            0xC0 => {
                let types = self.d.get(o + 4..o + 4 + n).context("BYML array types")?;
                let base = o + 4 + n.div_ceil(4) * 4;
                let mut out = Vec::with_capacity(n);
                for (i, &t) in types.iter().enumerate() {
                    out.push(self.value(t, self.u32(base + 4 * i)?, depth)?);
                }
                Ok(Value::Array(out))
            }
            0xC1 => {
                let mut out = Map::new();
                for i in 0..n {
                    let e = o + 4 + 8 * i;
                    let key = self.keys.get(self.u24(e)?).context("BYML key index")?.clone();
                    let t = *self.d.get(e + 3).context("BYML truncated")?;
                    out.insert(key, self.value(t, self.u32(e + 4)?, depth)?);
                }
                Ok(Value::Object(out))
            }
            0x20 | 0x21 => {
                let size = if ty == 0x20 { 8 } else { 12 };
                let types = o + 4 + n * size;
                let mut out = Map::new();
                for i in 0..n {
                    let e = o + 4 + i * size;
                    let key: String = self.d[e..e + size - 4].iter().rev().map(|b| format!("{b:02x}")).collect();
                    let t = *self.d.get(types + i).context("BYML truncated")?;
                    out.insert(key, self.value(t, self.u32(e + size - 4)?, depth)?);
                }
                Ok(Value::Object(out))
            }
            _ => bail!("BYML: unknown node type {ty:#x} at {o:#x}"),
        }
    }
}

pub fn parse(d: &[u8]) -> Result<Value> {
    if d.get(0..2) != Some(b"YB") {
        bail!("not a little-endian BYML");
    }
    let mut r = Reader { d, keys: Vec::new(), strings: Vec::new() };
    let (kt, st, root) = (r.u32(4)? as usize, r.u32(8)? as usize, r.u32(12)? as usize);
    r.keys = r.string_table(kt)?;
    r.strings = r.string_table(st)?;
    if root == 0 { Ok(Value::Null) } else { r.node(root, 0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hand-built BYML: `{"a": [1, "x"], "b": 2.5}`.
    #[test]
    fn parses_small_file() {
        let mut d = Vec::new();
        d.extend(b"YB");
        d.extend(7u16.to_le_bytes());
        d.extend([0u8; 12]); // table offsets, filled below
        let mut keys = vec![0xC2, 2, 0, 0];
        keys.extend(12u32.to_le_bytes());
        keys.extend(14u32.to_le_bytes());
        keys.extend(b"a\0b\0");
        let kt = 0x10;
        let st = kt + keys.len();
        let mut strs = vec![0xC2, 1, 0, 0];
        strs.extend(8u32.to_le_bytes());
        strs.extend(b"x\0\0\0");
        let root = st + strs.len();
        let arr = root + 4 + 16;
        let mut dict = vec![0xC1, 2, 0, 0];
        dict.extend([0, 0, 0, 0xC0]);
        dict.extend((arr as u32).to_le_bytes());
        dict.extend([1, 0, 0, 0xD2]);
        dict.extend(2.5f32.to_bits().to_le_bytes());
        let mut array = vec![0xC0, 2, 0, 0, 0xD1, 0xA0, 0, 0];
        array.extend(1u32.to_le_bytes());
        array.extend(0u32.to_le_bytes());
        d[4..8].copy_from_slice(&(kt as u32).to_le_bytes());
        d[8..12].copy_from_slice(&(st as u32).to_le_bytes());
        d[12..16].copy_from_slice(&(root as u32).to_le_bytes());
        d.extend(keys);
        d.extend(strs);
        d.extend(dict);
        d.extend(array);
        let v = parse(&d).unwrap();
        assert_eq!(v, serde_json::json!({"a": [1, "x"], "b": 2.5}));
    }
}

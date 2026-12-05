//! A decoded object: what a type tree read gives, field names kept in order.

use anyhow::{Result, anyhow};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    String(String),
    /// `TypelessData` and byte arrays (`vector<UInt8>`, `vector<char>`).
    Bytes(Vec<u8>),
    Array(Vec<Value>),
    /// Fields in file order.
    Object(Vec<(String, Value)>),
}

/// A reference to an object: `file_id` 0 = this file, N = the file's external N-1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PPtr {
    pub file_id: i32,
    pub path_id: i64,
}

impl PPtr {
    pub fn is_null(&self) -> bool {
        self.path_id == 0
    }
}

impl Value {
    /// A field of an object.
    pub fn get(&self, name: &str) -> Option<&Value> {
        match self {
            Value::Object(f) => f.iter().find(|(k, _)| k == name).map(|(_, v)| v),
            _ => None,
        }
    }

    /// A field that must be there.
    pub fn field(&self, name: &str) -> Result<&Value> {
        self.get(name).ok_or_else(|| anyhow!("no field `{name}`"))
    }

    /// A field path: `"m_RD.texture"`.
    pub fn path(&self, path: &str) -> Option<&Value> {
        path.split('.').try_fold(self, |v, k| v.get(k))
    }

    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Value::Int(i) => Some(i),
            Value::UInt(u) => i64::try_from(u).ok(),
            Value::Bool(b) => Some(b as i64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Value::Float(f) => Some(f),
            Value::Int(i) => Some(i as f64),
            Value::UInt(u) => Some(u as f64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Value::Bool(b) => Some(b),
            Value::Int(i) => Some(i != 0),
            Value::UInt(u) => Some(u != 0),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn fields(&self) -> &[(String, Value)] {
        match self {
            Value::Object(f) => f,
            _ => &[],
        }
    }

    /// `{m_FileID, m_PathID}`.
    pub fn as_pptr(&self) -> Option<PPtr> {
        Some(PPtr { file_id: self.get("m_FileID")?.as_i64()? as i32, path_id: self.get("m_PathID")?.as_i64()? })
    }

    /// `{x, y}`, `{x, y, z}`, `{x, y, z, w}` or a rectangle's `{x, y, width, height}`, as floats.
    pub fn floats(&self, keys: &[&str]) -> Option<Vec<f64>> {
        keys.iter().map(|k| self.get(k)?.as_f64()).collect()
    }

    pub fn i64_of(&self, name: &str) -> Result<i64> {
        self.field(name)?.as_i64().ok_or_else(|| anyhow!("`{name}` is not an integer"))
    }

    pub fn f64_of(&self, name: &str) -> Result<f64> {
        self.field(name)?.as_f64().ok_or_else(|| anyhow!("`{name}` is not a number"))
    }

    pub fn str_of(&self, name: &str) -> Result<&str> {
        self.field(name)?.as_str().ok_or_else(|| anyhow!("`{name}` is not a string"))
    }

    pub fn pptr_of(&self, name: &str) -> Result<PPtr> {
        self.field(name)?.as_pptr().ok_or_else(|| anyhow!("`{name}` is not a PPtr"))
    }

    pub fn vec3_of(&self, name: &str) -> Result<[f64; 3]> {
        let v = self.field(name)?.floats(&["x", "y", "z"]).ok_or_else(|| anyhow!("`{name}` is not a Vector3"))?;
        Ok([v[0], v[1], v[2]])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_pptrs() {
        let p = Value::Object(vec![("m_FileID".into(), Value::Int(1)), ("m_PathID".into(), Value::Int(-7))]);
        let v = Value::Object(vec![
            ("m_RD".into(), Value::Object(vec![("texture".into(), p)])),
            ("m_Pos".into(), Value::Object(vec![("x".into(), Value::Float(1.0)), ("y".into(), Value::Float(2.0)), ("z".into(), Value::Int(3))])),
        ]);
        assert_eq!(v.path("m_RD.texture").unwrap().as_pptr(), Some(PPtr { file_id: 1, path_id: -7 }));
        assert_eq!(v.vec3_of("m_Pos").unwrap(), [1.0, 2.0, 3.0]);
        assert!(v.field("nope").is_err());
    }
}

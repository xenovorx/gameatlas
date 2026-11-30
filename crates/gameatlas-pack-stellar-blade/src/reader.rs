//! Bounds-checked little-endian cursor: bad game data gives an error, never a panic.

use anyhow::{Context, Result, bail};

#[derive(Clone)]
pub struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

macro_rules! prim {
    ($($name:ident: $t:ty),*) => {$(
        pub fn $name(&mut self) -> Result<$t> {
            Ok(<$t>::from_le_bytes(self.array()?))
        }
    )*};
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    pub fn at(data: &'a [u8], pos: usize) -> Self {
        Reader { data, pos }
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).context("length overflow")?;
        let s = self.data.get(self.pos..end).with_context(|| format!("data ends at {}: {n} bytes wanted at {}", self.data.len(), self.pos))?;
        self.pos = end;
        Ok(s)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.bytes(N)?.try_into()?)
    }

    prim!(u8: u8, i8: i8, u16: u16, i16: i16, u32: u32, i32: i32, u64: u64, i64: i64, f32: f32, f64: f64);

    /// An element count: non-negative, and no larger than the bytes left (each element takes at
    /// least `min_size` bytes), so a corrupt count can't allocate gigabytes.
    pub fn count(&mut self, min_size: usize) -> Result<usize> {
        let n = self.i32()?;
        if n < 0 || (n as usize).saturating_mul(min_size.max(1)) > self.remaining() {
            bail!("implausible count {n} at {}", self.pos - 4);
        }
        Ok(n as usize)
    }

    /// Unreal `FString`: positive length is Latin-1, negative is UTF-16; both NUL-terminated.
    pub fn fstring(&mut self) -> Result<String> {
        let n = self.i32()?;
        if n >= 0 {
            let b = self.bytes(n as usize)?;
            Ok(latin1(b.strip_suffix(&[0]).unwrap_or(b)))
        } else {
            let b = self.bytes((n.unsigned_abs() as usize).saturating_mul(2))?;
            let s = utf16(b);
            Ok(s.strip_suffix('\0').map(str::to_owned).unwrap_or(s))
        }
    }
}

pub fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

pub fn utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units)
}

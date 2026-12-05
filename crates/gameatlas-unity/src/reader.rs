//! A bounds-checked byte reader with Unity's alignment and either byte order.

use anyhow::{Result, bail};

pub struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
    pub big_endian: bool,
}

macro_rules! num {
    ($name:ident, $t:ty) => {
        pub fn $name(&mut self) -> Result<$t> {
            let b: [u8; size_of::<$t>()] = self.take(size_of::<$t>())?.try_into().unwrap();
            Ok(if self.big_endian { <$t>::from_be_bytes(b) } else { <$t>::from_le_bytes(b) })
        }
    };
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], big_endian: bool) -> Self {
        Self { data, pos: 0, big_endian }
    }

    pub fn at(data: &'a [u8], pos: usize, big_endian: bool) -> Self {
        Self { data, pos, big_endian }
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        match self.pos.checked_add(n).filter(|&e| e <= self.data.len()) {
            Some(end) => {
                let s = &self.data[self.pos..end];
                self.pos = end;
                Ok(s)
            }
            None => bail!("read of {n} bytes at {} runs past the end ({} bytes)", self.pos, self.data.len()),
        }
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.take(n).map(|_| ())
    }

    pub fn align(&mut self, to: usize) {
        let r = self.pos % to;
        if r != 0 {
            self.pos = (self.pos + to - r).min(self.data.len());
        }
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    num!(u16, u16);
    num!(i16, i16);
    num!(u32, u32);
    num!(i32, i32);
    num!(u64, u64);
    num!(i64, i64);
    num!(f32, f32);
    num!(f64, f64);

    /// A NUL-terminated string.
    pub fn cstr(&mut self) -> Result<String> {
        let rest = &self.data[self.pos.min(self.data.len())..];
        let Some(n) = rest.iter().position(|&b| b == 0) else { bail!("unterminated string at {}", self.pos) };
        let s = String::from_utf8_lossy(&rest[..n]).into_owned();
        self.pos += n + 1;
        Ok(s)
    }

    /// A length-prefixed (int32) string, as type trees store `string`.
    pub fn lstr(&mut self) -> Result<String> {
        let n = self.i32()?;
        if n < 0 {
            bail!("negative string length {n} at {}", self.pos - 4);
        }
        Ok(String::from_utf8_lossy(self.take(n as usize)?).into_owned())
    }

    /// An int32 element count, checked against what is left (each element takes at least `min_size` bytes).
    pub fn count(&mut self, min_size: usize) -> Result<usize> {
        let n = self.i32()?;
        if n < 0 || (n as usize).saturating_mul(min_size.max(1)) > self.remaining() {
            bail!("bad element count {n} at {} ({} bytes left)", self.pos - 4, self.remaining());
        }
        Ok(n as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_orders_and_aligns() {
        let d = [0x01, 0x02, 0x03, 0x04, b'h', b'i', 0, 0xff];
        let mut r = Reader::new(&d, true);
        assert_eq!(r.u16().unwrap(), 0x0102);
        r.big_endian = false;
        assert_eq!(r.u16().unwrap(), 0x0403);
        assert_eq!(r.cstr().unwrap(), "hi");
        r.align(4);
        assert_eq!(r.pos, 8);
        assert!(r.u8().is_err());
        let mut r = Reader::new(&[0xff, 0xff, 0xff, 0x7f], false);
        assert!(r.count(1).is_err());
    }
}

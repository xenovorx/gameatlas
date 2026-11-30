//! `.locres` (version 2 and 3, and the game's own 4): the translated texts, by namespace and key.
//!
//! Version 4 is Stellar Blade's: as 3, with one more number after each key's text index.

use crate::reader::Reader;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;

const MAGIC: [u8; 16] = [0x0E, 0x14, 0x74, 0x75, 0x67, 0x4A, 0x03, 0xFC, 0x4A, 0x15, 0x90, 0x9D, 0xC3, 0x37, 0x7F, 0x1B];

/// Key → text. Namespaces are merged: the keys the pack builder looks up are unique.
pub fn parse(data: &[u8]) -> Result<HashMap<String, String>> {
    let mut r = Reader::new(data);
    if r.array::<16>()? != MAGIC {
        bail!("not a .locres");
    }
    let version = r.u8()?;
    if !(2..=4).contains(&version) {
        bail!("unsupported .locres version {version}");
    }
    let strings_at = r.u64()? as usize;
    let mut s = Reader::at(data, strings_at);
    let strings = (0..s.count(8)?)
        .map(|_| {
            let text = s.fstring()?;
            s.i32()?; // reference count
            Ok(text)
        })
        .collect::<Result<Vec<_>>>()?;

    let _entry_count = r.u32()?;
    let mut out = HashMap::new();
    for _ in 0..r.count(12)? {
        r.u32()?; // namespace hash
        let _namespace = r.fstring()?;
        for _ in 0..r.count(16)? {
            r.u32()?; // key hash
            let key = r.fstring()?;
            r.u32()?; // source string hash
            let text = strings.get(r.u32()? as usize).context("bad text index")?;
            if version == 4 {
                r.u32()?;
            }
            out.entry(key).or_insert_with(|| text.clone());
        }
    }
    Ok(out)
}

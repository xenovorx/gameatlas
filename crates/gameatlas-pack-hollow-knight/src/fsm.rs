//! PlayMaker FSM variables, read by hand: Hollow Knight's build has no type trees, and its shinies keep what they
//! give in the FSM's variables (`Charm ID`, `PD Bool Name`, `Item Name`, `Trinket Num`, …).
//!
//! A `PlayMakerFSM` MonoBehaviour holds a whole serialized `Fsm` (states, actions, events, …) before its
//! `FsmVariables`. Instead of walking all of it, [`variables`] looks for the spot where the variable lists parse:
//! `floatVariables`, `intVariables`, `boolVariables`, `stringVariables`, each a count and then entries of
//! `useVariable` (bool, aligned), `name`, `tooltip`, `showInInspector` + `networkSync` (aligned), a category index
//! (int32) and the value. The checks are strict, so a random spot rarely parses; the spot that gives the most variables wins (a tail of
//! the real table also parses, with fewer).

use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Variables {
    pub floats: BTreeMap<String, f32>,
    pub ints: BTreeMap<String, i32>,
    pub bools: BTreeMap<String, bool>,
    pub strings: BTreeMap<String, String>,
}

impl Variables {
    pub fn int(&self, name: &str) -> Option<i32> {
        self.ints.get(name).copied()
    }
    pub fn bool(&self, name: &str) -> bool {
        self.bools.get(name).copied().unwrap_or(false)
    }
    pub fn string(&self, name: &str) -> Option<&str> {
        self.strings.get(name).map(String::as_str).filter(|s| !s.is_empty())
    }
    fn len(&self) -> usize {
        self.floats.len() + self.ints.len() + self.bools.len() + self.strings.len()
    }
}

struct Cur<'a> {
    b: &'a [u8],
    p: usize,
}

impl Cur<'_> {
    fn word(&mut self) -> Option<u32> {
        let v = u32::from_le_bytes(self.b.get(self.p..self.p + 4)?.try_into().ok()?);
        self.p += 4;
        Some(v)
    }
    fn string(&mut self, max: usize, name: bool) -> Option<String> {
        let n = self.word()? as usize;
        if n > max {
            return None;
        }
        let s = self.b.get(self.p..self.p + n)?;
        if name && n == 0 {
            return None;
        }
        if s.iter().any(|&c| c < 0x20 && c != b'\n' && c != b'\t' && c != b'\r') {
            return None;
        }
        let s = std::str::from_utf8(s).ok()?.to_string();
        self.p = (self.p + n + 3) & !3;
        Some(s)
    }
    fn count(&mut self) -> Option<usize> {
        let n = self.word()? as usize;
        (n <= 256).then_some(n)
    }
    /// Everything before the value: `useVariable`, name, tooltip, flags, category.
    fn head(&mut self) -> Option<String> {
        if self.word()? > 1 {
            return None;
        }
        let name = self.string(128, true)?;
        self.string(1024, false)?;
        let flags = self.word()?;
        if flags & !0x0101 != 0 {
            return None;
        }
        if self.word()? > 64 {
            return None;
        }
        Some(name)
    }
}

fn parse_at(b: &[u8], p: usize) -> Option<Variables> {
    let mut c = Cur { b, p };
    let mut v = Variables::default();
    for _ in 0..c.count()? {
        let name = c.head()?;
        let f = f32::from_bits(c.word()?);
        if !f.is_finite() {
            return None;
        }
        v.floats.insert(name, f);
    }
    for _ in 0..c.count()? {
        let name = c.head()?;
        v.ints.insert(name, c.word()? as i32);
    }
    for _ in 0..c.count()? {
        let name = c.head()?;
        let w = c.word()?;
        if w > 1 {
            return None;
        }
        v.bools.insert(name, w == 1);
    }
    for _ in 0..c.count()? {
        let name = c.head()?;
        v.strings.insert(name, c.string(4096, false)?);
    }
    // vector2Variables follows: a count, then entries with a head.
    let n = c.count()?;
    if n > 0 {
        c.head()?;
    }
    (v.len() > 0).then_some(v)
}

/// The FSM's variables, if they can be found in the MonoBehaviour's own bytes (after `m_Name`).
pub fn variables(raw: &[u8]) -> Option<Variables> {
    let mut best = None;
    let mut p = 0;
    while p + 16 <= raw.len() {
        if let Some(v) = parse_at(raw, p)
            && best.as_ref().is_none_or(|b: &Variables| v.len() >= b.len())
        {
            best = Some(v);
        }
        p += 4;
    }
    best
}

/// The FSM's name (`Fsm.name`, e.g. `Shiny Control`): the first string of its bytes after the owner reference.
pub fn fsm_name(raw: &[u8]) -> Option<String> {
    // MonoBehaviour fields: fsm { dataVersion int, owner PPtr (12), usedInTemplate PPtr (12), name string, … }
    let mut c = Cur { b: raw, p: 28 };
    c.string(128, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(out: &mut Vec<u8>, name: &str, tooltip: &str, flags: u32) {
        out.extend(1u32.to_le_bytes());
        for s in [name, tooltip] {
            out.extend((s.len() as u32).to_le_bytes());
            out.extend(s.as_bytes());
            while !out.len().is_multiple_of(4) {
                out.push(0);
            }
        }
        out.extend(flags.to_le_bytes());
        out.extend(0u32.to_le_bytes());
    }

    /// The layout as Hollow Knight 1.5.12620 writes it, after some unrelated bytes.
    pub fn synthetic(ints: &[(&str, i32)], bools: &[(&str, bool)], strings: &[(&str, &str)]) -> Vec<u8> {
        let mut out = vec![0u8; 64];
        out.extend(b"\x05\x00\x00\x00Shiny\0\0\0");
        out.extend(1u32.to_le_bytes());
        head(&mut out, "Speed", "", 0);
        out.extend(0f32.to_le_bytes());
        out.extend((ints.len() as u32).to_le_bytes());
        for (n, v) in ints {
            head(&mut out, n, "0=Charm", 1);
            out.extend(v.to_le_bytes());
        }
        out.extend((bools.len() as u32).to_le_bytes());
        for (n, v) in bools {
            head(&mut out, n, "", 0x0001);
            out.extend((*v as u32).to_le_bytes());
        }
        out.extend((strings.len() as u32).to_le_bytes());
        for (n, v) in strings {
            head(&mut out, n, "", 0);
            out.extend((v.len() as u32).to_le_bytes());
            out.extend(v.as_bytes());
            while !out.len().is_multiple_of(4) {
                out.push(0);
            }
        }
        out.extend(0u32.to_le_bytes()); // no Vector2 variables
        out.extend([0u8; 40]);
        out
    }

    #[test]
    fn finds_the_variables() {
        let raw = synthetic(&[("Charm ID", 17), ("Trinket Num", 0)], &[("Charm", true), ("Quake", false)], &[("PD Bool Name", "hasDash"), ("Item Name", "")]);
        let v = variables(&raw).unwrap();
        assert_eq!(v.int("Charm ID"), Some(17));
        assert!(v.bool("Charm") && !v.bool("Quake") && !v.bool("Missing"));
        assert_eq!(v.string("PD Bool Name"), Some("hasDash"));
        assert_eq!(v.string("Item Name"), None);
        assert_eq!(v.floats["Speed"], 0.0);
    }

    #[test]
    fn garbage_has_none() {
        assert!(variables(&[0xffu8; 300]).is_none());
        assert!(variables(&[]).is_none());
    }
}

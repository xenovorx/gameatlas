//! Which collectibles Longshot has recorded as true, from `progress.sav` or from guest memory.
//!
//! A marker's progress flag is one of two kinds:
//! - `gd:<name>`: a 32-bit GameData flag. `progress.sav` stores `(MurmurHash3(name), value)` pairs from 0x28.
//! - `b64:<hash>`: a `Bool64bitKey` entry. The last pair, keyed `MurmurHash3("Game")`, points to a sorted,
//!   zero-terminated `u64` list of every key that is true.

use anyhow::{Context, Result, bail};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAGIC: [u8; 4] = [4, 3, 2, 1];
const PAIRS_AT: usize = 0x28;

/// MurmurHash3 x86 32-bit with seed 0: how GameData names are keyed.
pub fn murmur3(name: &str) -> u32 {
    let mix = |k: u32| k.wrapping_mul(0xcc9e_2d51).rotate_left(15).wrapping_mul(0x1b87_3593);
    let data = name.as_bytes();
    let chunks = data.chunks_exact(4);
    let tail = chunks.remainder();
    let mut h = 0u32;
    for c in chunks {
        h ^= mix(u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
        h = h.rotate_left(13).wrapping_mul(5).wrapping_add(0xe654_6b64);
    }
    if !tail.is_empty() {
        h ^= mix(tail.iter().rev().fold(0, |k, &b| (k << 8) | u32::from(b)));
    }
    h ^= data.len() as u32;
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^ (h >> 16)
}

/// The parts of a `progress.sav` that collectibles need.
#[derive(Debug, Default)]
pub struct SaveFile {
    values: HashMap<u32, u32>,
    keys: HashSet<u64>,
}

impl SaveFile {
    /// Fails on anything cut short, so a save read while the game writes it is tried again later.
    pub fn parse(d: &[u8]) -> Result<Self> {
        if d.get(..4) != Some(&MAGIC) {
            bail!("not a progress.sav");
        }
        let end_key = murmur3("Game");
        let mut values = HashMap::new();
        let mut p = PAIRS_AT;
        let list = loop {
            let pair = d.get(p..p + 8).context("progress.sav: no end of the flag table")?;
            let key = u32::from_le_bytes(pair[..4].try_into()?);
            let value = u32::from_le_bytes(pair[4..].try_into()?);
            p += 8;
            if key == end_key {
                break value as usize;
            }
            values.insert(key, value);
        };
        if list < p {
            bail!("progress.sav: bad 64-bit key list offset");
        }
        let mut keys = HashSet::new();
        let mut p = list;
        loop {
            let b = d.get(p..p + 8).context("progress.sav: 64-bit key list cut short")?;
            match u64::from_le_bytes(b.try_into()?) {
                0 => break,
                k => keys.insert(k),
            };
            p += 8;
        }
        Ok(Self { values, keys })
    }

    pub fn is_set(&self, flag: &str) -> bool {
        if let Some(name) = flag.strip_prefix("gd:") {
            self.values.get(&murmur3(name)).is_some_and(|&v| v != 0)
        } else {
            b64_key(flag).is_some_and(|k| self.keys.contains(&k))
        }
    }
}

/// The key of a `b64:` progress flag.
pub fn b64_key(flag: &str) -> Option<u64> {
    flag.strip_prefix("b64:")?.parse().ok()
}

/// A save that changed since the last poll.
#[derive(Debug)]
pub struct SaveUpdate {
    pub file: SaveFile,
    /// Slot id without `slot_`, as the bridge's `saves` reply names it.
    pub slot: String,
    pub mtime_ms: u64,
}

/// Follows the most recently written `<root>/slot_*/progress.sav` (the game rotates between slots).
#[derive(Debug, Default)]
pub struct SaveWatch {
    /// The save folder the game mounts (`path` in the `saves` reply).
    pub root: Option<PathBuf>,
    seen: Option<(PathBuf, SystemTime, u64)>,
}

impl SaveWatch {
    pub fn new(root: Option<PathBuf>) -> Self {
        Self { root, seen: None }
    }

    /// The newest save, if it is another file or was written since the last successful poll.
    pub fn poll(&mut self) -> Option<SaveUpdate> {
        let (path, mtime, len, slot) = newest_save(self.root.as_deref()?)?;
        let stamp = (path, mtime, len);
        if self.seen.as_ref() == Some(&stamp) {
            return None;
        }
        match std::fs::read(&stamp.0).map_err(Into::into).and_then(|d| SaveFile::parse(&d)) {
            Ok(file) => {
                self.seen = Some(stamp);
                let mtime_ms = mtime.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
                Some(SaveUpdate { file, slot, mtime_ms })
            }
            Err(e) => {
                tracing::debug!("longshot: {}: {e:#}", stamp.0.display());
                None
            }
        }
    }
}

fn newest_save(root: &Path) -> Option<(PathBuf, SystemTime, u64, String)> {
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let slot = e.file_name().to_str()?.strip_prefix("slot_")?.to_string();
            let path = e.path().join("progress.sav");
            let meta = std::fs::metadata(&path).ok()?;
            Some((path, meta.modified().ok()?, meta.len(), slot))
        })
        .max_by_key(|s| s.1)
}

/// Where Linux builds keep saves, for when the game is closed and has not told us: the account folder under
/// `<data>/longshot/save` with the newest save.
pub fn default_save_root() -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    std::fs::read_dir(data.join("longshot/save"))
        .ok()?
        .flatten()
        .filter_map(|e| Some((newest_save(&e.path())?.1, e.path())))
        .max_by_key(|a| a.0)
        .map(|a| a.1)
}

/// Guest memory of the 64-bit flag table (Longshot's 1.1.1 game image), readable with `HOS_CONTROL_MEM=ro`:
/// `*MGR_SLOT` -> holder, `*holder` -> GameDataMgr, then at `+TABLE_AT`: `count: u32`, `+8 entries: *Entry`.
pub mod mem {
    use super::*;

    pub const MGR_SLOT: u64 = 0x84c9_e180;
    pub const TABLE_AT: u64 = 0xc58;
    /// One entry: `key: u64` at 0, `value: u8` at 12.
    pub const ENTRY: usize = 16;
    /// The game has 11,657 entries; far more means the address is not the table.
    pub const MAX_ENTRIES: u32 = 40_000;

    /// The `wanted` keys that are true. `None` unless every wanted key has an entry: otherwise these bytes are
    /// not the table (another game version, or a save not loaded yet).
    pub fn true_keys(entries: &[u8], wanted: &BTreeSet<u64>) -> Option<Vec<u64>> {
        let mut found = HashSet::new();
        let mut set = Vec::new();
        for e in entries.chunks_exact(ENTRY) {
            let key = u64::from_le_bytes(e[..8].try_into().ok()?);
            if wanted.contains(&key) && found.insert(key) && e[12] != 0 {
                set.push(key);
            }
        }
        (found.len() == wanted.len()).then_some(set)
    }
}

/// Test support: a `progress.sav` with these 32-bit values and true 64-bit keys.
#[cfg(test)]
pub(crate) fn synthetic_save(values: &[(&str, u32)], keys: &[u64]) -> Vec<u8> {
    let mut d = MAGIC.to_vec();
    d.resize(PAIRS_AT, 0);
    let mut sorted = keys.to_vec();
    sorted.sort_unstable();
    // Pairs, the end pair, some unrelated data, then the list.
    let list = PAIRS_AT + 8 * (values.len() + 1) + 24;
    for (name, v) in values {
        d.extend(murmur3(name).to_le_bytes());
        d.extend(v.to_le_bytes());
    }
    d.extend(murmur3("Game").to_le_bytes());
    d.extend((list as u32).to_le_bytes());
    d.resize(list, 0xab);
    for k in sorted.iter().chain(&[0]) {
        d.extend(k.to_le_bytes());
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn murmur3_matches_the_games_hashes() {
        assert_eq!(murmur3("DungeonRoom"), 0x9b52_9f63);
        assert_eq!(murmur3("Game"), 0xa3db_7114);
        assert_eq!(murmur3("IsTreasureBoxOpen.821372075822700622"), 0x40f8_3ad5);
    }

    #[test]
    fn reads_both_kinds_of_flag() {
        let d = synthetic_save(&[("IsTreasureBoxOpen.1", 1), ("IsTreasureBoxOpen.2", 0)], &[18_000_000_000_000_000_000, 7]);
        let s = SaveFile::parse(&d).unwrap();
        assert!(s.is_set("gd:IsTreasureBoxOpen.1"));
        assert!(!s.is_set("gd:IsTreasureBoxOpen.2") && !s.is_set("gd:IsTreasureBoxOpen.3"));
        assert!(s.is_set("b64:18000000000000000000") && s.is_set("b64:7"));
        assert!(!s.is_set("b64:8") && !s.is_set("b64:x") && !s.is_set("other:7"));
    }

    #[test]
    fn rejects_other_and_half_written_files() {
        let d = synthetic_save(&[("A", 1)], &[5, 6]);
        assert!(SaveFile::parse(b"nope").is_err());
        for len in [0x28, 0x30, d.len() - 8, d.len() - 1] {
            assert!(SaveFile::parse(&d[..len]).is_err(), "{len}");
        }
    }

    #[test]
    fn watch_follows_the_newest_slot() {
        let dir = tempfile::tempdir().unwrap();
        let write = |slot: &str, key: u64, age_s: u64| {
            let p = dir.path().join(format!("slot_{slot}"));
            std::fs::create_dir_all(&p).unwrap();
            let f = p.join("progress.sav");
            std::fs::write(&f, synthetic_save(&[], &[key])).unwrap();
            let t = SystemTime::now() - std::time::Duration::from_secs(age_s);
            std::fs::File::options().write(true).open(&f).unwrap().set_modified(t).unwrap();
        };
        let mut w = SaveWatch::new(Some(dir.path().into()));
        assert!(w.poll().is_none());
        write("05", 1, 60);
        write("01", 2, 30);
        let u = w.poll().unwrap();
        assert_eq!(u.slot, "01");
        assert!(u.file.is_set("b64:2"));
        assert!(w.poll().is_none(), "unchanged");
        write("05", 3, 0);
        let u = w.poll().unwrap();
        assert_eq!(u.slot, "05");
        assert!(u.file.is_set("b64:3"));
    }

    #[test]
    fn memory_table_needs_every_wanted_key() {
        let entry = |key: u64, val: u8| {
            let mut e = [0u8; mem::ENTRY];
            e[..8].copy_from_slice(&key.to_le_bytes());
            e[12] = val;
            e
        };
        let table = [entry(9, 1), entry(10, 0), entry(11, 1)].concat();
        assert_eq!(mem::true_keys(&table, &BTreeSet::from([9, 10])), Some(vec![9]));
        assert_eq!(mem::true_keys(&table, &BTreeSet::from([9, 12])), None);
    }
}

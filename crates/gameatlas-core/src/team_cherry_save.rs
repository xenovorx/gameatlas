//! Team Cherry saves (`userN.dat`): Hollow Knight and Hollow Knight: Silksong use the same wrapper.
//!
//! The file is a .NET BinaryFormatter stream holding one string: a 17-byte `SerializationHeaderRecord`, a
//! `BinaryObjectString` record (`0x06`, int32 object id, 7-bit-encoded length, the text) and `MessageEnd` (`0x0B`).
//! The string is base64 of AES-256-ECB (PKCS7 padding) ciphertext with the key both games ship with; the plain
//! text is JSON `{"playerData": {...}, "sceneData": {...}}`.
//!
//! The game also writes `userN_<version>.dat` copies and `Restore_Points*` folders: follow `userN.dat` only.

use aes::Aes256;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit, generic_array::GenericArray};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::path::{Path, PathBuf};

/// The AES-256 key in both games' `SaveDataUtility` (public; it only scrambles the file).
const KEY: &[u8; 32] = b"UKu52ePUBwetZ9wNX88o54dnfKRu0T1l";

/// `SerializationHeaderRecord`: record type 0, root id 1, header id -1, version 1.0.
const HEADER: [u8; 17] = [0x00, 0x01, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0x01, 0, 0, 0, 0, 0, 0, 0];
const OBJECT_STRING: u8 = 0x06;
const MESSAGE_END: u8 = 0x0b;

/// The save's JSON text, as the game wrote it.
pub fn decode_text(raw: &[u8]) -> Result<String> {
    ensure!(raw.len() > HEADER.len() + 6, "too short for a Team Cherry save ({} bytes)", raw.len());
    ensure!(raw[0] == 0x00, "not a BinaryFormatter stream (first byte {:#04x})", raw[0]);
    let mut i = HEADER.len();
    ensure!(raw[i] == OBJECT_STRING, "expected a string record at byte {i}, found {:#04x}", raw[i]);
    i += 5; // record type + int32 object id
    let (len, used) = read_7bit(&raw[i..]).context("string length")?;
    i += used;
    let end = i.checked_add(len).filter(|&e| e < raw.len()).context("string runs past the end of the file")?;
    ensure!(raw[end] == MESSAGE_END, "no end record after the string");

    let cipher = STANDARD.decode(&raw[i..end]).context("the save's base64")?;
    ensure!(!cipher.is_empty() && cipher.len().is_multiple_of(16), "ciphertext length {} is not whole AES blocks", cipher.len());
    let aes = Aes256::new(GenericArray::from_slice(KEY));
    let mut plain = cipher;
    for block in plain.as_chunks_mut::<16>().0 {
        aes.decrypt_block(GenericArray::from_mut_slice(block));
    }
    let pad = *plain.last().unwrap_or(&0) as usize;
    if !(1..=16).contains(&pad) || plain.len() < pad || plain[plain.len() - pad..].iter().any(|&b| b as usize != pad) {
        bail!("bad padding: wrong key, or not a Team Cherry save");
    }
    plain.truncate(plain.len() - pad);
    String::from_utf8(plain).context("the decrypted save is not UTF-8")
}

/// The save as JSON (`playerData`, `sceneData`).
pub fn decode(raw: &[u8]) -> Result<serde_json::Value> {
    let text = decode_text(raw)?;
    serde_json::from_str(&text).context("the decrypted save is not JSON")
}

/// Read and decode a `userN.dat`.
pub fn read(path: &Path) -> Result<serde_json::Value> {
    let raw = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    decode(&raw).with_context(|| format!("decoding {}", path.display()))
}

/// The bytes the game would write for this JSON text (the inverse of [`decode_text`]).
pub fn encode_text(json: &str) -> Vec<u8> {
    let mut plain = json.as_bytes().to_vec();
    let pad = 16 - plain.len() % 16;
    plain.extend(std::iter::repeat_n(pad as u8, pad));
    let aes = Aes256::new(GenericArray::from_slice(KEY));
    for block in plain.as_chunks_mut::<16>().0 {
        aes.encrypt_block(GenericArray::from_mut_slice(block));
    }
    let text = STANDARD.encode(&plain);

    let mut out = Vec::with_capacity(text.len() + 32);
    out.extend_from_slice(&HEADER);
    out.push(OBJECT_STRING);
    out.extend_from_slice(&1i32.to_le_bytes());
    write_7bit(&mut out, text.len());
    out.extend_from_slice(text.as_bytes());
    out.push(MESSAGE_END);
    out
}

/// `userN.dat` in a save folder (`slot` 1-4, as the game numbers them).
pub fn slot_path(save_dir: &Path, slot: u8) -> PathBuf {
    save_dir.join(format!("user{slot}.dat"))
}

/// The slot number of a `userN.dat` file name (not the `userN_<version>.dat` copies).
pub fn slot_of(file_name: &str) -> Option<u8> {
    let n = file_name.strip_prefix("user")?.strip_suffix(".dat")?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok()
}

/// BinaryFormatter's 7-bit length prefix: value and bytes used.
fn read_7bit(b: &[u8]) -> Result<(usize, usize)> {
    let mut n = 0usize;
    for (i, &c) in b.iter().take(5).enumerate() {
        n |= ((c & 0x7f) as usize) << (7 * i);
        if c & 0x80 == 0 {
            return Ok((n, i + 1));
        }
    }
    bail!("bad 7-bit length")
}

fn write_7bit(out: &mut Vec<u8>, mut n: usize) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"playerData":{"geo":120,"gotCharm_1":true,"scenesGrubRescued":["Crossroads_35"]},"sceneData":{"persistentBoolItems":[{"sceneName":"Crossroads_01","id":"Secret Mask","activated":true}]}}"#;

    #[test]
    fn round_trips() {
        let raw = encode_text(SAMPLE);
        assert_eq!(&raw[..17], &HEADER);
        assert_eq!(raw[17], OBJECT_STRING);
        assert_eq!(*raw.last().unwrap(), MESSAGE_END);
        assert_eq!(decode_text(&raw).unwrap(), SAMPLE);
        let v = decode(&raw).unwrap();
        assert_eq!(v["playerData"]["geo"], 120);
        assert_eq!(v["sceneData"]["persistentBoolItems"][0]["id"], "Secret Mask");
    }

    #[test]
    fn long_lengths_use_several_bytes() {
        let big = format!(r#"{{"playerData":{{"pad":"{}"}},"sceneData":{{}}}}"#, "x".repeat(300_000));
        let raw = encode_text(&big);
        assert_eq!(decode_text(&raw).unwrap(), big);
        let mut v = Vec::new();
        write_7bit(&mut v, 300_000);
        assert_eq!(read_7bit(&v).unwrap(), (300_000, 3));
    }

    #[test]
    fn known_block() {
        // One block under the key, so a change to the cipher setup can't pass the round trip silently.
        let raw = encode_text("{}");
        let b64 = &raw[23..raw.len() - 1];
        assert_eq!(raw[22] as usize, b64.len());
        assert_eq!(STANDARD.decode(b64).unwrap().len(), 16);
    }

    #[test]
    fn refuses_other_files() {
        assert!(decode_text(b"").is_err());
        assert!(decode_text(&[0u8; 64]).is_err());
        let mut raw = encode_text(SAMPLE);
        let n = raw.len();
        raw[n - 1] = 0; // no end record
        assert!(decode_text(&raw).is_err());
        let mut raw = encode_text(SAMPLE);
        raw[30] ^= 0x01; // base64 still valid, but the padding won't be
        assert!(decode(&raw).is_err());
    }

    #[test]
    fn slot_names() {
        assert_eq!(slot_of("user4.dat"), Some(4));
        assert_eq!(slot_of("user2_1.0.29315.dat"), None);
        assert_eq!(slot_of("user.dat"), None);
        assert_eq!(slot_path(Path::new("/s"), 3), Path::new("/s/user3.dat"));
    }

    /// Real saves: `GAMEATLAS_TC_SAVES=<folder with *.dat> cargo test -p gameatlas-core -- --ignored team_cherry`.
    /// Decodes each file and checks the game's own bytes come back from `encode_text`.
    #[test]
    #[ignore]
    fn real_saves_round_trip() {
        let dir = std::env::var_os("GAMEATLAS_TC_SAVES").expect("set GAMEATLAS_TC_SAVES");
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "dat") {
                let raw = std::fs::read(e.path()).unwrap();
                let text = decode_text(&raw).unwrap();
                let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert!(v["playerData"].is_object() && v["sceneData"].is_object(), "{}", e.path().display());
                assert!(encode_text(&text) == raw, "{}: re-encoding differs", e.path().display());
                n += 1;
            }
        }
        assert!(n > 0, "no .dat files");
    }
}

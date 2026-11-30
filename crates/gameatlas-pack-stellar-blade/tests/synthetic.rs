//! The readers on hand-built files: no game data.

use gameatlas_pack_stellar_blade::datatable::{read_datatable, read_string_table};
use gameatlas_pack_stellar_blade::iostore::{CHUNK_SCRIPT_OBJECTS, Store};
use gameatlas_pack_stellar_blade::props::PropReader;
use gameatlas_pack_stellar_blade::texture;
use gameatlas_pack_stellar_blade::usmap::Usmap;
use gameatlas_pack_stellar_blade::zen::{ObjectIndex, ObjectKind, Package, ScriptObjects, read_names};
use serde_json::json;

#[derive(Default)]
struct B(Vec<u8>);

impl B {
    fn raw(mut self, b: &[u8]) -> Self {
        self.0.extend_from_slice(b);
        self
    }
    fn u8(self, v: u8) -> Self {
        self.raw(&[v])
    }
    fn u16(self, v: u16) -> Self {
        self.raw(&v.to_le_bytes())
    }
    fn u32(self, v: u32) -> Self {
        self.raw(&v.to_le_bytes())
    }
    fn u64(self, v: u64) -> Self {
        self.raw(&v.to_le_bytes())
    }
    fn fstr(self, s: &str) -> Self {
        self.u32(s.len() as u32 + 1).raw(s.as_bytes()).u8(0)
    }
    fn fname(self, index: u32, number: u32) -> Self {
        self.u32(index).u32(number)
    }
    /// An unversioned header for `n` properties from index 0, none zero.
    fn props(self, n: u16) -> Self {
        self.u16(0x100 | n << 9)
    }
}

fn name_batch(names: &[&str]) -> Vec<u8> {
    let mut b = Vec::new();
    for n in names {
        if n.is_ascii() {
            b.extend_from_slice(&(n.len() as u16).to_be_bytes());
            b.extend_from_slice(n.as_bytes());
        } else {
            let units: Vec<u16> = n.encode_utf16().collect();
            b.extend_from_slice(&(0x8000 | units.len() as u16).to_be_bytes());
            if b.len() % 2 != 0 {
                b.push(0);
            }
            units.iter().for_each(|u| b.extend_from_slice(&u.to_le_bytes()));
        }
    }
    b
}

// Usmap property type bytes.
const BYTE: u8 = 0;
const INT: u8 = 2;
const FLOAT: u8 = 3;
const ARRAY: u8 = 8;
const STRUCT: u8 = 9;
const ENUM: u8 = 26;

/// Structs: `Row` (own: Count, Kind, Kinds, Pos) with parent `Base` (Weight);
/// `DataTable`, `StringTable` and `Texture2D` without properties.
fn usmap() -> Usmap {
    let names = ["Count", "Kind", "Kinds", "Pos", "Weight", "EKind", "A", "B", "Vector", "Base", "Row", "DataTable", "StringTable", "Texture2D"];
    let id = |n: &str| names.iter().position(|x| *x == n).unwrap() as u32;
    let mut d = B::default().u32(names.len() as u32);
    for n in names {
        d = d.u8(n.len() as u8).raw(n.as_bytes());
    }
    d = d.u32(1).u32(id("EKind")).u8(2).u32(id("A")).u32(id("B"));
    d = d.u32(5);
    d = d.u32(id("Base")).u32(u32::MAX).u16(1).u16(1);
    d = d.u16(0).u8(1).u32(id("Weight")).u8(FLOAT);
    d = d.u32(id("Row")).u32(id("Base")).u16(4).u16(4);
    d = d.u16(0).u8(1).u32(id("Count")).u8(INT);
    d = d.u16(1).u8(1).u32(id("Kind")).u8(ENUM).u8(BYTE).u32(id("EKind"));
    d = d.u16(2).u8(1).u32(id("Kinds")).u8(ARRAY).u8(ENUM).u8(BYTE).u32(id("EKind"));
    d = d.u16(3).u8(1).u32(id("Pos")).u8(STRUCT).u32(id("Vector"));
    for n in ["DataTable", "StringTable", "Texture2D"] {
        d = d.u32(id(n)).u32(u32::MAX).u16(0).u16(0);
    }
    let head = B::default().u16(0x30c4).u8(0).u8(0).u32(d.0.len() as u32).u32(d.0.len() as u32);
    Usmap::parse(&head.raw(&d.0).0).unwrap()
}

/// A zen package with the given exports (name index, data), serialized in two bundles in
/// reverse order, so offsets only come out right if the bundles are followed.
fn package(names: &[&str], exports: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let batch = name_batch(names);
    let n = exports.len();
    let names_offset = 64;
    let export_offset = names_offset + batch.len();
    let bundle_offset = export_offset + n * 72;
    let mut bundles = B::default();
    for i in 0..n {
        bundles = bundles.u32(2 * i as u32).u32(2);
    }
    for i in (0..n).rev() {
        bundles = bundles.u32(i as u32).u32(0).u32(i as u32).u32(1);
    }
    let graph_offset = bundle_offset + bundles.0.len();
    let mut p = B::default().u64(0).u64(0).u32(0).u32(0);
    for v in [names_offset, batch.len(), 0, 0, export_offset, export_offset, bundle_offset, graph_offset, 0] {
        p = p.u32(v as u32);
    }
    p = p.u32(0).raw(&batch); // the summary is padded to 64 bytes
    for (name, data) in exports {
        p = p.u64(0).u64(data.len() as u64).fname(*name, 0).u64(u64::MAX).u64(1 << 62 | 7).raw(&[0; 32]);
    }
    p = p.raw(&bundles.0);
    for (_, data) in exports.iter().rev() {
        p = p.raw(data);
    }
    p.0
}

#[test]
fn names_wide_and_aligned() {
    assert_eq!(read_names(&name_batch(&["ab", "é€", "c"])).unwrap(), ["ab", "é€", "c"]);
}

#[test]
fn zen_exports_follow_the_bundles() {
    let pkg = Package::parse(package(&["One", "Two"], &[(0, vec![1; 3]), (1, vec![2; 5])])).unwrap();
    assert_eq!(pkg.exports[0].name, "One");
    assert_eq!(pkg.export_data(0).unwrap(), [1; 3]);
    assert_eq!(pkg.export_data(1).unwrap(), [2; 5]);
    assert_eq!(pkg.exports[0].class.kind(), ObjectKind::ScriptImport);
    assert!(Package::parse(vec![0; 10]).is_err());
}

#[test]
fn datatable_rows() {
    let names = ["Table", "r1", "B", "r2", "None"];
    let mut d = B::default().props(0).u32(0).u32(2); // no GUID, two rows
    // r1: every property, own first and then the parent's.
    d = d.fname(1, 0).props(5).u32(7).u8(1);
    d = d.u32(1).fname(2, 0); // enum in an array: a name
    d = d.raw(&1.0f32.to_le_bytes()).raw(&2.0f32.to_le_bytes()).raw(&3.0f32.to_le_bytes());
    d = d.raw(&0.5f32.to_le_bytes());
    // r2_4: Count zero (mask bit), then a skip to Weight in a fragment without zeroes: the mask
    // only counts the first fragment's value.
    d = d.fname(3, 5).u16(0x80 | 1 << 9).u16(3 | 0x100 | 1 << 9).u8(0b1).raw(&2.5f32.to_le_bytes());
    let pkg = Package::parse(package(&names, &[(0, d.0)])).unwrap();
    let rows = read_datatable(&pkg, &usmap(), "Row").unwrap();
    assert_eq!(json!(rows), json!({
        "r1": { "Count": 7, "Kind": "B", "Kinds": ["B"], "Pos": [1.0, 2.0, 3.0], "Weight": 0.5 },
        "r2_4": { "Weight": 2.5 },
    }));
    assert!(read_datatable(&pkg, &usmap(), "Base").is_err(), "wrong row struct");
}

#[test]
fn unknown_property_index_is_an_error() {
    let data = B::default().u16(9 | 0x100 | 1 << 9).0;
    let (map, names) = (usmap(), Vec::new());
    let e = PropReader::new(&data, &names, &map).properties("Row").unwrap_err();
    assert!(e.to_string().contains("no property at index 9"), "{e}");
}

#[test]
fn string_table() {
    let d = B::default().props(0).u32(0).fstr("ns").u32(1).fstr("key").fstr("text").u32(0);
    let pkg = Package::parse(package(&["Strings"], &[(0, d.0)])).unwrap();
    assert_eq!(read_string_table(&pkg, &usmap()).unwrap()["key"], "text");
}

/// A `.utoc` + `.ucas` pair, uncompressed, with 16-byte blocks. Chunks are packed back to back
/// across block borders. `files` are paths under the mount point's `SB/` folder.
fn container(dir: &std::path::Path, stem: &str, chunks: &[(u8, Vec<u8>)], files: &[&str]) {
    const BLOCK: usize = 16;
    let all: Vec<u8> = chunks.iter().flat_map(|c| c.1.clone()).collect();
    let blocks: Vec<&[u8]> = all.chunks(BLOCK).collect();
    let mut index = B::default().fstr("../../../SB/");
    if files.is_empty() {
        index = B::default();
    } else {
        index = index.u32(1).u32(u32::MAX).u32(u32::MAX).u32(u32::MAX).u32(0).u32(files.len() as u32);
        for i in 0..files.len() as u32 {
            let next = if i + 1 < files.len() as u32 { i + 1 } else { u32::MAX };
            index = index.u32(i).u32(next).u32(i);
        }
        index = index.u32(files.len() as u32);
        for f in files {
            index = index.fstr(f);
        }
    }
    let mut t = B::default().raw(b"-==--==--==--==-").u32(3).u32(144).u32(chunks.len() as u32).u32(blocks.len() as u32);
    t = t.u32(12).u32(0).u32(32).u32(BLOCK as u32).u32(index.0.len() as u32);
    t.0.resize(144, 0);
    t.0[80] = if files.is_empty() { 0 } else { 8 };
    for (kind, _) in chunks {
        t = t.raw(&[0; 11]).u8(*kind);
    }
    let mut at = 0u64;
    for (_, c) in chunks {
        t = t.raw(&at.to_be_bytes()[3..]).raw(&(c.len() as u64).to_be_bytes()[3..]);
        at += c.len() as u64;
    }
    let mut at = 0u64;
    for b in &blocks {
        let len = &(b.len() as u32).to_le_bytes()[..3];
        t = t.raw(&at.to_le_bytes()[..5]).raw(len).raw(len).u8(0);
        at += b.len() as u64;
    }
    t = t.raw(&index.0);
    std::fs::write(dir.join(format!("{stem}.utoc")), t.0).unwrap();
    std::fs::write(dir.join(format!("{stem}.ucas")), all).unwrap();
}

fn temp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("gameatlas-sb-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn iostore_files_global_chunks_and_a_ubulk_texture() {
    let dir = temp("store");
    // A 4x4 BGRA texture whose only mip is in the .ubulk at offset 8.
    let mut d = B::default().props(0).u32(0).u16(1).u16(1).u32(1).fname(1, 0).u64(0).u32(4).u32(4).u32(1);
    d = d.fstr("PF_B8G8R8A8").u32(0).u32(1);
    d = d.u32(1).u32(0x10501).u32(64).u32(64).u64(8).u32(4).u32(4).u32(1);
    d = d.u32(0).fname(2, 0);
    let asset = package(&["Tex", "PF_B8G8R8A8", "None"], &[(0, d.0)]);
    let mut bulk = vec![0; 8];
    bulk.extend([10, 20, 30, 40].repeat(16));
    container(&dir, "pakchunk0", &[(2, asset.clone()), (3, bulk)], &["t.uasset", "t.ubulk"]);

    let global = name_batch(&["Foo"]);
    let meta = B::default().u32(1).fname(0, 3).u64(1 << 62 | 5).u64(0).u64(0).0;
    container(&dir, "global", &[(8, global), (CHUNK_SCRIPT_OBJECTS, meta)], &[]);

    let mut store = Store::open(&dir).unwrap();
    assert_eq!(store.paths(), ["SB/t.uasset", "SB/t.ubulk"]);
    assert_eq!(store.read("SB/t.uasset").unwrap(), asset);
    assert!(store.read("SB/missing").is_err());
    let so = ScriptObjects::load(&mut store).unwrap();
    assert_eq!(so.name(ObjectIndex(1 << 62 | 5)), Some("Foo_2"));

    let t = texture::parse(&Package::parse(asset).unwrap(), &usmap()).unwrap();
    assert_eq!((t.format.as_str(), t.width, t.mips.len()), ("PF_B8G8R8A8", 4, 1));
    let image = t.decode(&mut store, "SB/t.uasset").unwrap();
    assert_eq!(&image.data[..4], [30, 20, 10, 40]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn block_formats() {
    // BC1: two equal colours, pure red (RGB565 0xF800).
    let image = texture::decode_pixels("PF_DXT1", &[0, 0xf8, 0, 0xf8, 0, 0, 0, 0], 4, 4).unwrap();
    assert_eq!(&image.data[..4], [255, 0, 0, 255]);
    assert!(texture::decode_pixels("PF_DXT5", &[0; 8], 4, 4).is_err(), "too short");
    assert!(texture::decode_pixels("PF_FloatRGBA", &[0; 64], 4, 4).is_err());
}

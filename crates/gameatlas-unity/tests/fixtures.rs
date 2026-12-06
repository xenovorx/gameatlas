//! Small Unity files built on the fly (no game bytes): a v22 SerializedFile without type trees (read with the
//! built-in layouts), one with a type tree blob, and both inside a UnityFS bundle.

use gameatlas_unity::{Assets, PPtr, SerializedFile, class};

/// Little-endian writer for object data.
#[derive(Default)]
struct W(Vec<u8>);

impl W {
    fn i32(&mut self, v: i32) -> &mut Self {
        self.0.extend(v.to_le_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend(v.to_le_bytes());
        self
    }
    fn i64(&mut self, v: i64) -> &mut Self {
        self.0.extend(v.to_le_bytes());
        self
    }
    fn f32s(&mut self, v: &[f32]) -> &mut Self {
        for f in v {
            self.0.extend(f.to_le_bytes());
        }
        self
    }
    fn pptr(&mut self, path_id: i64) -> &mut Self {
        self.i32(0).i64(path_id)
    }
    fn align(&mut self) -> &mut Self {
        while !self.0.len().is_multiple_of(4) {
            self.0.push(0);
        }
        self
    }
    fn string(&mut self, s: &str) -> &mut Self {
        self.i32(s.len() as i32);
        self.0.extend(s.as_bytes());
        self.align()
    }
}

fn game_object(name: &str, components: &[i64]) -> Vec<u8> {
    let mut w = W::default();
    w.i32(components.len() as i32);
    for &c in components {
        w.pptr(c);
    }
    w.u32(0).string(name);
    w.0.extend(0u16.to_le_bytes());
    w.0.push(1); // m_IsActive
    w.0
}

fn transform(go: i64, pos: [f32; 3], scale: [f32; 3], children: &[i64], father: i64) -> Vec<u8> {
    let mut w = W::default();
    w.pptr(go).f32s(&[0.0, 0.0, 0.0, 1.0]).f32s(&pos).f32s(&scale);
    w.i32(children.len() as i32);
    for &c in children {
        w.pptr(c);
    }
    w.pptr(father);
    w.0
}

struct Obj {
    path_id: i64,
    type_index: i32,
    data: Vec<u8>,
}

/// A v22 SerializedFile. `types`: (class id, type tree blob or empty).
fn serialized(types: &[(i32, Vec<u8>)], objects: &[Obj], externals: &[&str]) -> Vec<u8> {
    let type_trees = types.iter().any(|t| !t.1.is_empty());
    let mut m = W::default();
    m.0.extend(b"6000.0.61f1\0");
    m.i32(24); // Linux
    m.0.push(type_trees as u8);
    m.i32(types.len() as i32);
    for (cid, blob) in types {
        m.i32(*cid);
        m.0.push(0);
        m.0.extend((-1i16).to_le_bytes());
        if *cid == class::MONO_BEHAVIOUR {
            m.0.extend([0u8; 16]);
        }
        m.0.extend([0u8; 16]);
        if type_trees {
            m.0.extend(blob);
            m.i32(0); // dependencies
        }
    }
    // Object data first (to know offsets), aligned to 8.
    let mut data = Vec::new();
    let mut table = Vec::new();
    for o in objects {
        while !data.len().is_multiple_of(8) {
            data.push(0);
        }
        table.push((o.path_id, data.len() as i64, o.data.len() as u32, o.type_index));
        data.extend(&o.data);
    }
    m.i32(objects.len() as i32);
    for (pid, start, size, ti) in table {
        m.align();
        m.i64(pid).i64(start).u32(size).i32(ti);
    }
    m.i32(0); // script types
    m.i32(externals.len() as i32);
    for e in externals {
        m.0.push(0);
        m.0.extend([0u8; 16]);
        m.i32(0);
        m.0.extend(e.as_bytes());
        m.0.push(0);
    }
    m.i32(0); // ref types
    m.0.push(0); // user info
    let header = 48;
    let mut data_offset = header + m.0.len();
    data_offset = data_offset.div_ceil(16) * 16;
    let total = data_offset + data.len();
    let mut out = Vec::new();
    out.extend(0u32.to_be_bytes());
    out.extend(0u32.to_be_bytes());
    out.extend(22u32.to_be_bytes());
    out.extend(0u32.to_be_bytes());
    out.extend([0u8, 0, 0, 0]); // little endian
    out.extend((m.0.len() as u32).to_be_bytes());
    out.extend((total as u64).to_be_bytes());
    out.extend((data_offset as u64).to_be_bytes());
    out.extend(0u64.to_be_bytes());
    out.extend(&m.0);
    out.resize(data_offset, 0);
    out.extend(&data);
    out
}

/// A level without type trees: Root (10, 5) scaled ×2 → Child at local (1, 1).
fn level() -> Vec<u8> {
    serialized(
        &[(class::GAME_OBJECT, vec![]), (class::TRANSFORM, vec![])],
        &[
            Obj { path_id: 1, type_index: 0, data: game_object("Root", &[2]) },
            Obj { path_id: 2, type_index: 1, data: transform(1, [10.0, 5.0, 0.0], [2.0, 2.0, 1.0], &[4], 0) },
            Obj { path_id: 3, type_index: 0, data: game_object("Shiny Item", &[4]) },
            Obj { path_id: 4, type_index: 1, data: transform(3, [1.0, 1.0, 0.0], [1.0, 1.0, 1.0], &[], 2) },
        ],
        &["globalgamemanagers.assets"],
    )
}

#[test]
fn level_without_type_trees() {
    let raw = level();
    let f = SerializedFile::parse("level0", raw.clone()).unwrap();
    assert_eq!((f.version, f.unity_version.as_str(), f.type_trees), (22, "6000.0.61f1", false));
    assert_eq!(f.externals[0].file_name(), "globalgamemanagers.assets");
    let go = f.read(f.object(3).unwrap()).unwrap();
    assert_eq!(go.str_of("m_Name").unwrap(), "Shiny Item");

    let mut a = Assets::new();
    let i = a.add("level0", raw).unwrap()[0];
    let objs = a.scene_objects(i).unwrap();
    let shiny = objs.iter().find(|o| o.name == "Shiny Item").unwrap();
    assert_eq!(shiny.path, "Root/Shiny Item");
    assert_eq!(shiny.position(), [12.0, 7.0, 0.0]);
    let t = a.transform_of(shiny.game_object).unwrap();
    assert_eq!(a.world_matrix(t).unwrap().translation(), [12.0, 7.0, 0.0]);
    // A reference into a file that isn't loaded resolves to nothing.
    assert!(a.resolve(i, PPtr { file_id: 1, path_id: 5 }).is_none());
    assert!(SerializedFile::parse("cut", level()[..100].to_vec()).is_err());
}

/// A type tree blob for `class Pin { string m_Name; int m_Count; }`, with one common string (`int`).
fn pin_tree() -> Vec<u8> {
    let local = b"Pin\0Base\0string\0m_Name\0Array\0size\0char\0data\0m_Count\0";
    let off = |s: &str| -> u32 {
        let needle = format!("{s}\0");
        local.windows(needle.len()).position(|w| w == needle.as_bytes()).unwrap() as u32
    };
    let int_common = gameatlas_unity::typetree::common_strings().iter().find(|(_, v)| *v == "int").map(|(k, _)| *k).unwrap();
    let nodes: [(u8, u32, u32, i32, i32); 6] = [
        (0, off("Pin"), off("Base"), -1, 0),
        (1, off("string"), off("m_Name"), -1, 0),
        (2, off("Array"), off("Array"), -1, 0x4000),
        (3, int_common | 0x8000_0000, off("size"), 4, 0),
        (3, off("char"), off("data"), 1, 0),
        (1, int_common | 0x8000_0000, off("m_Count"), 4, 0),
    ];
    let mut w = W::default();
    w.i32(nodes.len() as i32).i32(local.len() as i32);
    for (level, ty, name, size, meta) in &nodes {
        w.0.extend(1u16.to_le_bytes());
        w.0.push(*level);
        w.0.push(0);
        w.u32(*ty).u32(*name).i32(*size).i32(0).i32(*meta);
        w.0.extend(0u64.to_le_bytes());
    }
    w.0.extend(local);
    w.0
}

#[test]
fn type_trees_and_bundles() {
    let mut pin = W::default();
    pin.string("Flea").i32(3);
    let cab = serialized(&[(class::MONO_BEHAVIOUR, pin_tree())], &[Obj { path_id: 9, type_index: 0, data: pin.0 }], &[]);
    let f = SerializedFile::parse("CAB-1", cab.clone()).unwrap();
    assert!(f.type_trees);
    let v = f.read(f.object(9).unwrap()).unwrap();
    assert_eq!((v.str_of("m_Name").unwrap(), v.i64_of("m_Count").unwrap()), ("Flea", 3));

    let bundle = gameatlas_unity::bundle::Bundle::parse(&build_bundle(&[("CAB-1", &cab), ("CAB-2", &level()), ("CAB-1.resS", &[1, 2, 3, 4])])).unwrap();
    assert_eq!(bundle.files.len(), 3);
    let mut a = Assets::new();
    let added = a.add("test.bundle", build_bundle(&[("CAB-1", &cab), ("CAB-1.resS", &[1, 2, 3, 4])])).unwrap();
    assert_eq!(added.len(), 1);
    assert_eq!(a.resource("archive:/CAB-1/CAB-1.resS", 1, 2).unwrap(), [2, 3]);
    assert!(a.resource("archive:/CAB-1/CAB-1.resS", 3, 2).is_err());
}

#[test]
fn bundle_file_names_from_the_header() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.bundle");
    std::fs::write(&path, build_bundle(&[("CAB-abc", &level()), ("CAB-abc.resS", &[0; 64])])).unwrap();
    assert_eq!(gameatlas_unity::bundle::file_names(&path).unwrap(), ["CAB-abc", "CAB-abc.resS"]);
    std::fs::write(&path, b"not a bundle").unwrap();
    assert!(gameatlas_unity::bundle::file_names(&path).is_err());
}

/// The same bundle layout `gameatlas_unity::bundle` reads (LZ4 block table and one LZ4 block).
fn build_bundle(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut stream = Vec::new();
    let mut nodes = Vec::new();
    for (path, d) in files {
        nodes.push((stream.len(), d.len(), *path));
        stream.extend_from_slice(d);
    }
    let block = lz4_flex::block::compress(&stream);
    let mut info = vec![0u8; 16];
    info.extend(1i32.to_be_bytes());
    info.extend((stream.len() as u32).to_be_bytes());
    info.extend((block.len() as u32).to_be_bytes());
    info.extend(2u16.to_be_bytes());
    info.extend((nodes.len() as i32).to_be_bytes());
    for (off, size, path) in &nodes {
        info.extend((*off as i64).to_be_bytes());
        info.extend((*size as i64).to_be_bytes());
        info.extend(4u32.to_be_bytes());
        info.extend(path.as_bytes());
        info.push(0);
    }
    let packed = lz4_flex::block::compress(&info);
    let mut out = b"UnityFS\0".to_vec();
    out.extend(8u32.to_be_bytes());
    out.extend(b"5.x.x\0");
    out.extend(b"0.0.0\0");
    out.extend(0i64.to_be_bytes());
    out.extend((packed.len() as u32).to_be_bytes());
    out.extend((info.len() as u32).to_be_bytes());
    out.extend((3u32 | 0x40 | 0x200).to_be_bytes());
    while !out.len().is_multiple_of(16) {
        out.push(0);
    }
    out.extend(&packed);
    while !out.len().is_multiple_of(16) {
        out.push(0);
    }
    out.extend(&block);
    out
}

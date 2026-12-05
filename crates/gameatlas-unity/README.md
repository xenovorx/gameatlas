# gameatlas-unity

Reads Unity player files so pack builders can work from the player's own game install, with no Python or
Unity tools: SerializedFile v17–22, UnityFS bundles (LZ4), type trees, GameObject/Transform hierarchies with
world positions, Sprites (also packed in a SpriteAtlas, trimmed edges put back) and Texture2D
(RGBA32, ARGB32, BGRA32, RGB24, Alpha8, R8, DXT1, DXT5, BC4, BC5, BC7).

```rust
let mut a = gameatlas_unity::Assets::new();
let level = a.load(path_to_level)?[0];          // a loose asset file, or a .bundle
for o in a.scene_objects(level)? {
    println!("{} at {:?}", o.path, o.position());
}
```

- **Type trees:** a file's own trees are used when it has them (Silksong's Addressables bundles). Builds that strip
  them (Hollow Knight's `levelN`, `resources.assets`) are read with `layouts/unity-6000.0.txt`: the release
  layouts of GameObject, Transform, RectTransform, MonoBehaviour (header), MonoScript, SpriteRenderer, Sprite,
  SpriteAtlas, Texture2D, BuildSettings and AssetBundle for Unity 6000.0, dumped with UnityPy 1.25.4. Other
  classes in such files can't be read. A MonoBehaviour read that way stops after `m_Name`;
  `SerializedFile::read_prefix` returns the script's own fields as bytes.
- **Textures:** pixels inline, or streamed from a `.resS`: from a loaded bundle, or read by range from the folder
  of the loose asset file.
- **Not supported:** LZMA bundles, `SerializeReference` data, big-endian bundles with type-tree-less files,
  tight-packed sprite masks (sprites are cut by rectangle).

Checked against Hollow Knight 1.5.12620 and Silksong 1.0.29315 (`tests/real_files.rs`, ignored by default;
it needs copies of the player's own files): every object of a supported class reads to its exact last byte;
the scene list, the 437 entries under HK's `Game_Map` (positions and sprites) and object positions in
both games match UnityPy; a decoded map sprite matches UnityPy's to within 5/255 per channel.

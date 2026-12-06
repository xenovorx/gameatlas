# gameatlas-pack-silksong

Builds the GameAtlas Map Pack for Hollow Knight: Silksong from your own game files (checked on 1.0.29315, Unity
6000.0.50f1, native Linux). Nothing from the game is in this repository.

```sh
gameatlas-pack-silksong build \
  --game "<Steam>/steamapps/common/Hollow Knight Silksong" \
  --out ~/.local/share/gameatlas/packs/silksong
```

About 10 s (it reads all 590 scene bundles, a few at a time). Silksong keeps its assets in Addressables bundles
(`StreamingAssets/aa/StandaloneLinux64`) that keep their type trees, so every script's fields are read by name. A
bundle names the bundles it uses by their inner file (`CAB-<hash>`); the builder indexes every bundle's header to
follow those. It writes:

- `map.png`: the in-game map (`Game_Map_Hornet` in `maps_assets_all.bundle`, pictures in
  `hornet_map(_patch).spriteatlas.bundle`), every room's full picture composed at 100 px per map unit (about
  5400 × 4800) on a dark background. One scene, `pharloom`, in map units (`north = "+z"`).
- `markers.json`:
  - from every scene, each `CollectableItemPickup` with the item it gives (the item asset's class and name: tools,
    relics, mementos, memory lockets, craftmetal, keys, maps, quest items, shell shard pouches, rosaries), and the
    `PersistentBoolItem`s that are collectibles themselves (`Heart Piece` = mask shard, `Silk Spool` = spool
    fragment); placed with the compass formula (`map = rect centre − size/2 + scene position / tilemap × size`);
  - from the map itself: one pin per flea under `Flea Tracker Markers` (named after its save bool
    `SavedFlea_<Scene>`), and the bench, bellway, ventrica and shop pins.
- `rooms.json`: scene → map rectangle and tilemap size; points for scenes off the map (the door that leads there);
  respawn points (`RespawnMarker` objects). The collector uses it for the live position and for where Hornet rests
  while the game is closed.
- `save_rules.toml`: how the `silksong` collector reads `userN.dat` (`gameatlas_core::team_cherry`). Flags are
  `pbi:<scene>:<id>` (`sceneData.persistentBools`) and `pd:<name>` (fleas, maps `HasXMap`, mementos
  `CollectedMementoX`).

A scene's rectangle on the map is its own room's (the room object named like the scene), else the union of its parts
(`Bone_01c_top`, `Ward_01_mid_right`, …); variants of a scene without a room (`Aqueduct_05_festival`) use their base
scene's room and tilemap. Room bounds are the `fullSprite` of rooms that start rough, else the renderer's sprite, ×
the room's scale.

The live position comes from the BepInEx plugin in `collectors/silksong-bepinex/`.

Checks: unit tests on synthetic values; `tests/real_game.rs` (ignored) builds from a real install and checks the
counts (29 fleas, 13 spool fragments, 18 memory lockets), a few known items, that the collector's projection lands
on a marker, and with a save that the flea pins are exactly the save's 27 `SavedFlea_*` bools and every bool the
rules read exists. `examples/stats.rs` counts scripts over all scenes; `examples/mapcheck.rs` compares each scene's
map rectangle with its tilemap's shape.

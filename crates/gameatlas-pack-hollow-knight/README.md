# gameatlas-pack-hollow-knight

Builds the GameAtlas Map Pack for Hollow Knight from your own game files (the Unity 6 patches, 1.5.12459 and later;
checked on 1.5.12620). Nothing from the game is in this repository.

```sh
gameatlas-pack-hollow-knight build \
  --data "<Steam>/steamapps/common/Hollow Knight/hollow_knight_Data" \
  --out ~/.local/share/gameatlas/packs/hollow-knight
# --geo-rocks also marks the ~200 geo rocks
```

About 2 s. It writes:

- `map.png`: the in-game map (`Game_Map` in `resources.assets`), every room's full sprite composed at 100 px per
  map unit (about 4300 × 2800), on a dark background. One scene, `hallownest`, in map units (`north = "+z"`).
- `markers.json`: from every scene (`levelN`), the objects the save tracks, put on the map with the game's own
  compass formula (`map = room centre − size/2 + scene position / tilemap size × size`): grubs, mask shards, vessel
  fragments, charms, charm notches, Pale Ore, relics, Rancid Eggs, keys, abilities, geo chests, Whispering Roots,
  lifeblood cocoons. What a shiny gives is read from its PlayMaker FSM variables (`Charm ID`, `PD Bool Name`,
  `Trinket Num`). Benches, stag stations, trams and hot springs come from the map's own pins. Rooms that are not on
  the map (shops, houses, arenas) are shown at the door that leads there.
- `rooms.json`: scene → room centre, size and tilemap size; door points for scenes off the map; bench positions.
  The collector uses it for the live position and for where the Knight rests while the game is closed.
- `save_rules.toml`: how the `hollow-knight` collector reads `userN.dat` (`gameatlas_core::team_cherry`). Flags are
  `pbi:<scene>:<id>` (`persistentBoolItems`), `geo:<scene>:<id>` (`geoRocks`) and `pd:<name>` (player bools).

The live position comes from the BepInEx plugin in `collectors/hollow-knight-bepinex/`.

Checks: unit tests on synthetic bytes; `tests/real_game.rs` (ignored) builds from a real install and checks the counts
(46 grubs, 15 Whispering Roots, 8 lifeblood cocoons), a few known items and positions, and with a save that the
ticked grubs match the save's own count.

# Hollow Knight live position (BepInEx 5 plugin)

`GameAtlasTelemetry.dll` is a [BepInEx 5](https://github.com/BepInEx/BepInEx) plugin that writes, about 5 times a
second and at once on every scene change, the Knight's scene, position, facing, save slot and the scene's tilemap
size:

```json
{"game":"hollow-knight","scene":"Crossroads_01","x":40.6,"y":30.19,"facing_right":true,"slot":4,"tilemap":[100,42],"ts_ms":1764980000000}
```

GameAtlas's `hollow-knight` collector puts that on the map with the pack's `rooms.json` (the game's own compass
formula) and reads the save folder for what is done:

```toml
[[game]]
pack = "hollow-knight"
collector = "hollow-knight"
telemetry_file = "~/.local/share/gameatlas/telemetry/hollow-knight.json"
save_dir = "~/.local/share/Steam/steamapps/compatdata/367520/pfx/drive_c/users/steamuser/AppData/LocalLow/Team Cherry/Hollow Knight"
# slot = 4   # else the slot the game plays, else the newest userN.dat
```

It needs no Modding API, so it works on the Unity 6 patches (1.5.12459 and later), which the HK Modding API does not
support yet.

## Build

Against your own copy of the game and BepInEx (nothing from them is committed):

```sh
dotnet build -c Release \
  -p:GameManaged="<Steam>/steamapps/common/Hollow Knight/hollow_knight_Data/Managed" \
  -p:BepInExCore=<unzipped BepInEx_win_x64_5.4.23.x>/BepInEx/core
# → bin/Release/netstandard2.1/GameAtlasTelemetry.dll
```

## Install (Steam on Linux, Windows build under Proton)

1. Unzip `BepInEx_win_x64_5.4.23.6.zip` (BepInEx releases on GitHub) into the game folder
   (`Hollow Knight/`, next to `hollow_knight.exe`): `winhttp.dll`, `doorstop_config.ini`, `BepInEx/`.
2. Steam → Hollow Knight → Properties → Launch options: `WINEDLLOVERRIDES="winhttp=n,b" %command%`.
3. Start the game once (BepInEx makes its folders), quit, then copy `GameAtlasTelemetry.dll` to
   `BepInEx/plugins/`.
4. Optional: `GAMEATLAS_TELEMETRY='Z:\path\to\file.json'` in the launch options picks the output file. The default is
   `~/.local/share/gameatlas/telemetry/hollow-knight.json`, found through `HOME` or Wine's `WINEHOMEDIR`; if neither
   is set it writes `hollow-knight-gameatlas.json` next to the game. `BepInEx/LogOutput.log` says which path it uses.

The folder must exist: GameAtlas creates the folder of its `telemetry_file` when it starts.

**Status:** compiled against Hollow Knight 1.5.12620 (Unity 6000.0.61f1) and BepInEx 5.4.23.6. Not yet run in the
game. Known BepInEx trap on Unity 6: issue #1385 (stack overflow when much is written to the Unity log); the plugin
logs once at start and once per failure streak.

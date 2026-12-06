# Silksong live position (BepInEx 5 plugin)

`GameAtlasTelemetry.dll` is a [BepInEx 5](https://github.com/BepInEx/BepInEx) plugin that writes, about 5 times a
second and at once on every scene change, Hornet's scene, position, facing, save slot and the scene's tilemap size:

```json
{"game":"silksong","scene":"Bone_01c","x":184.05,"y":58.46,"facing_right":true,"slot":2,"tilemap":[198,91],"ts_ms":1764980000000}
```

GameAtlas's `silksong` collector puts that on the map with the pack's `rooms.json` (the game's own compass formula)
and reads the save folder for what is done:

```toml
[[game]]
pack = "silksong"
collector = "silksong"
telemetry_file = "~/.local/share/gameatlas/telemetry/silksong.json"
save_dir = "~/.config/unity3d/Team Cherry/Hollow Knight Silksong/<Steam ID>"   # the userN.dat folder
# slot = 2   # else the slot the game plays, else the newest userN.dat
```

The source is the same as the Hollow Knight plugin's (`collectors/hollow-knight-bepinex/`) apart from the names: both
games keep `GameManager.sceneName`, `profileID`, `tilemap` and `HeroController.cState.facingRight`.

## Build

Against your own copy of the game and BepInEx (nothing from them is committed):

```sh
dotnet build -c Release \
  -p:GameManaged="<Steam>/steamapps/common/Hollow Knight Silksong/Hollow Knight Silksong_Data/Managed" \
  -p:BepInExCore=<unzipped BepInEx_linux_x64_5.4.23.x>/BepInEx/core
# → bin/Release/netstandard2.1/GameAtlasTelemetry.dll
```

## Install (Steam on Linux, native build)

1. BepInEx 5.4.23.4 or later (what Silksong needs; 5.4.23.6 when written). Either the
   Thunderstore `BepInExPack_Silksong`, whose `run_bepinex.sh` already names the game's executable, or
   `BepInEx_linux_x64_5.4.23.6.zip` from GitHub with `executable_name="Hollow Knight Silksong"` set in
   `run_bepinex.sh`. Unzip into the game folder (`Hollow Knight Silksong/`, next to the executable).
2. Steam → Silksong → Properties → Launch options: `./run_bepinex.sh %command%`.
3. Start the game once (BepInEx only writes its config the first time), quit, then copy `GameAtlasTelemetry.dll`
   to `BepInEx/plugins/`.
4. Optional: `GAMEATLAS_TELEMETRY=/path/to/file.json ./run_bepinex.sh %command%` picks the output file. The default
   is `~/.local/share/gameatlas/telemetry/silksong.json`. `BepInEx/LogOutput.log` says which path it uses.

The folder must exist: GameAtlas creates the folder of its `telemetry_file` when it starts.

**Status:** compiled against Silksong 1.0.29315 (Unity 6000.0.50f1, native Linux) and BepInEx 5.4.23.6. Not yet run
in the game. Known BepInEx trap on Unity 6: issue #1385 (stack overflow when much is written to the Unity log); the
plugin logs once at start and once per failure streak.

# Stellar Blade live position (UE4SS Lua mod)

`GameAtlasTelemetry` is a [UE4SS](https://github.com/UE4SS-RE/RE-UE4SS) Lua mod that writes a GameAtlas
`TelemetryFrame` about 5 times a second: the current world (`scene_id`), Eve's position and facing.
GameAtlas follows it, together with the save folder (so pins and ticks are kept per save slot), with:

```sh
gameatlas --stellar-blade \
  --telemetry-file ~/.local/share/gameatlas/telemetry/stellar-blade.json \
  --save-dir "<Steam>/steamapps/compatdata/3489700/pfx/drive_c/users/steamuser/AppData/Local/SB/Saved/SaveGames/<your Steam ID>"
```

The slot is the newest `StellarBladeSaveNN.sav` by modification time; `--slot N` picks one by hand.

## Install (Steam on Linux, Proton)

1. Stellar Blade needs the game-specific UE4SS build: [Chrisr0/RE-UE4SS](https://github.com/Chrisr0/RE-UE4SS)
   (MIT, Build 6 = `3.1.0-6`). Put `dwmapi.dll` and the `ue4ss/` folder in `SB/Binaries/Win64/`.
2. Copy `GameAtlasTelemetry/` to `SB/Binaries/Win64/ue4ss/Mods/` and add `GameAtlasTelemetry : 1`
   to `ue4ss/Mods/mods.txt`.
3. Proton: current Proton-CachyOS and GE-Proton have a protonfix (`gamefixes-steam/3489700.py`) that
   sets `dwmapi=n,b` when `SB/Binaries/Win64/ue4ss/` exists. With other Protons add
   `WINEDLLOVERRIDES="dwmapi=n,b" %command%` to the launch options.
4. Optional: `GAMEATLAS_TELEMETRY='Z:\path\to\file.json'` in the launch options picks the output file.
   The default is `~/.local/share/gameatlas/telemetry/stellar-blade.json` (the folder must exist; GameAtlas creates
   the folder of its `--telemetry-file`), found
   through `HOME` or Wine's `WINEHOMEDIR`. Proton does not pass `HOME`; if neither is set the mod writes
   `gameatlas-telemetry.json` next to `SB-Win64-Shipping.exe`. `ue4ss/UE4SS.log` says which path it uses.
5. Game version 2026-11 (Steam build `26123051`): UE4SS Build 6 crashes the game at start
   ("Crashed calling FText constructor"). Rename `ue4ss/UE4SS_Signatures/FText_Constructor.lua` to
   `dFText_Constructor.lua` (the fork's own advice after a game update).

**Status:** tested in the game under Proton-CachyOS: live position and facing written 5×/s (2026-11-29), and kept
through several area travels (2026-11-30). Sampling pauses from a map load until 5 s after the player restarts.

## Type map for pack builders

The game's data tables are cooked without field names ("unversioned"), so reading them needs a
`.usmap` dumped from the running game. UE4SS does that on Ctrl + Numpad 6, but under Moonlight or
Wine/Wayland the key often never arrives. With the mod running, create an empty
`gameatlas-dump-usmap.flag` next to `SB-Win64-Shipping.exe`. Within a second the mod deletes it and
UE4SS writes `ue4ss/Mappings.usmap`.

## Coordinates

Unreal is Z-up and in centimetres. GameAtlas maps use `coords[0]`/`coords[2]` as the map plane and
`coords[1]` as height, and the game's own map has world +Y to the right and +X up. So the frame carries
`[Y, Z, X]` in metres, `heading_deg` is the Unreal yaw (0-360, clockwise from map-up), and a pack uses
`"north": "+z"`. The raw values are in `context.ue_cm` and `context.ue_yaw`.

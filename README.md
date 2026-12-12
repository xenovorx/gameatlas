# GameAtlas

A local-first live companion map for PC games, ports and recompilations. One Rust binary serves a
mobile-friendly map to any browser on your network: the player's position and heading, the right
floor and era, collectibles ticked off as you get them, and your own pins.

Status: **v0.3**: single static binary with built-in pack builders and browser Setup (`/setup`), multi-game hub, mock player, telemetry-file collector, live **Longshot** (v3 & v4), **Stellar Blade**, **Wind Waker HD**, **Hollow Knight**, **Hollow Knight: Silksong**, and 1-tap GitHub Releases self-updates (Linux, macOS, and Windows).

## Install

### Windows (`x86_64`)

**Option A — PowerShell 1-liner** (downloads, verifies `SHA256SUMS`, installs to `%LOCALAPPDATA%\GameAtlas`, adds Start Menu + Startup shortcuts, and opens GameAtlas in your browser):

```powershell
irm https://raw.githubusercontent.com/xenovorx/gameatlas/main/install.ps1 | iex
```

**Option B — Manual:** download `gameatlas-v...-x86_64-pc-windows-msvc.zip` from [GitHub Releases](https://github.com/xenovorx/gameatlas/releases/latest), unzip it, and double-click `gameatlas.exe`. Your browser opens automatically on `http://localhost:8791/setup`.

### Linux / Steam Deck / macOS

**1-line installer** (downloads the latest release, verifies `SHA256SUMS`, installs `~/.local/bin/gameatlas`, and on Linux enables a `systemd --user` background service + app menu shortcut):

```sh
curl -fsSL https://raw.githubusercontent.com/xenovorx/gameatlas/main/install.sh | bash
```

**Manual:** download the `.tar.gz` for your platform and `SHA256SUMS` from [GitHub Releases](https://github.com/xenovorx/gameatlas/releases/latest), verify with `sha256sum --ignore-missing -c SHA256SUMS`, extract `gameatlas` to `~/.local/bin`, and run `gameatlas`. On Linux, if a firewall (`ufw`) is active, allow TCP port `8791` from your home Wi-Fi so your phone can connect (`sudo ufw allow 8791/tcp`).

## First-time setup

1. Open `http://localhost:8791/setup` in your browser (opens automatically on Windows or on first run when no games are configured).
2. GameAtlas scans your Steam libraries and common game folders for supported games and pre-fills their paths.
3. Click **Build Map Pack & Add** on each game you want, then click **Restart & Apply**.
4. Open **Add a phone** (or scan the terminal QR) with your phone on the same Wi-Fi, then use **Add to Home Screen** in your phone's browser.

## Build from source

```sh
cargo run -p gameatlas-server -- --mock          # fake player walking around the demo pack
cargo run -p gameatlas-server -- --telemetry-file /path/to/telemetry.json
cargo test --workspace
```

Options:
`--port` (default 8791), `--bind` (default 0.0.0.0; `127.0.0.1` keeps it on this PC),
`--packs-dir`, `--pack-path`, `--pack <id>`, `--state-dir`, `--no-qr`, `--open`, `--no-browser`, `--config <file>`.

### Every game behind one address

One server serves every game on the PC. List them in `~/.config/gameatlas/config.toml` (or pass `--config`):

```toml
port = 8791                      # optional, as are bind, packs_dir, state_dir

[[game]]
pack = "oot-longshot"
collector = "longshot"
socket = "/path/to/Longshot/game"   # the game folder or the socket

[[game]]
pack = "stellar-blade"
collector = "stellar-blade"
telemetry_file = "~/path/to/gameatlas-telemetry.json"
save_dir = "~/path/to/SaveGames/<Steam ID>"
# slot = 1

[[game]]
pack = "my-game"
collector = "telemetry-file"     # or "mock", or leave it out for the map only
telemetry_file = "/path/to/telemetry.json"
```

Every collector runs all the time; one whose game is closed just waits. Each game lives at `/g/<pack>/`.
`/` opens the game being played now (the newest live frame), else the one opened last on that device;
`/?list` shows the list. When another game starts, its page offers "Now playing: X · switch" (it never
jumps by itself). The menu (☰) has **All games** and **Add a phone**: a full-screen QR code of the address,
so a phone already connected (or `http://localhost:8791/` on the PC) can add the next one.

The single-game flags (`--mock`, `--longshot`, `--stellar-blade`, `--telemetry-file`, `--pack`, `--pack-path`)
still work: they make a one-game setup and don't read the config file. With neither, every pack found is
listed without live data.

## Longshot (Ocarina of Time recompilation)

1. Turn on Longshot's control bridge: start the game with `HOS_CONTROL` set to the socket's path. Longshot 4: in Steam's
   launch options, `HOS_CONTROL=/path/to/Longshot/game/longshot.sock %command%` (before any arguments Longshot needs).
   Longshot 3: the line `HOS_CONTROL=longshot.sock` (a name, not a path) in `longshot_env.txt` in the game folder.
   GameAtlas speaks both versions' bridge (Longshot 4 calls the game stream `game`, Longshot 3 `oot`).
2. Build the map pack from your own copy of the game (or use `/setup` in the browser; maps, markers and icons are read from `romfs`, nothing from the game is in this repo):
   ```sh
   gameatlas pack longshot --romfs /path/to/Longshot/game/romfs
   ```
3. Run the server next to the game: `gameatlas --longshot /path/to/Longshot/game` (the game folder or the socket).

The phone shows Link live with the right area, floor and age, every chest, Gold Skulltula, heart piece, exit and shop,
a list per area and an overview of all areas. Chests, Gold Skulltulas and heart pieces tick off by themselves: the
current area's chests and most heart pieces at once, everything (all areas) at each save or autosave, read from the
newest `progress.sav`, also while the game is closed. With `HOS_CONTROL_MEM=ro` set the same way (optional; it lets
local programs of your user read the game's memory) Skulltulas and the other heart pieces tick before the save too.
You can still tick by hand (saved on the server, so every phone and PC sees the same ticks). Longshot rotates its
autosaves through all six slots of one playthrough, so its pins and hand ticks are kept per game, not per slot.

## Stellar Blade

Live position comes from a small UE4SS Lua mod, see `collectors/stellar-blade-ue4ss/`. Run the server next to the game
with `gameatlas --stellar-blade --telemetry-file <the mod's file> --save-dir <SaveGames/<Steam ID>>`; pins and ticks
follow the newest save slot (`--slot N` to pick one).

The save is read (never written) each time the game writes it: opened boxes, records, corpses, cores, items, cans and
used camps show as done, following the pack's `save_rules.toml`. With the game closed, the map shows your last camp.

Build the map pack from your own copy of the game (the files are only read). The type map `Mappings.usmap` is dumped
from the running game by the UE4SS mod; dump it again after a game update:

```sh
gameatlas pack stellar-blade --paks <StellarBlade>/SB/Content/Paks \
  --usmap <StellarBlade>/SB/Binaries/Win64/ue4ss/Mappings.usmap
```

It writes markers for camps, cans, supply and passcode boxes, records, corpses, cores, items and vending machines,
with names in `--lang` (default `en`). The map pictures and most icons are the game's own. The pack holds game data:
don't share it.

## The Wind Waker HD (the recomp port)

The *Phone Map QR* game mod (`collectors/wwhd-phone-map-qr/`, installed through the port's Mod Manager) writes
`live.bin` about once a second: Link's stage, position and heading, and the playing Quest Log's flags as they are in
memory, so chests and sunken treasure tick without saving (the game has no autosave). In the Start menu it shows a QR
code of the map's address. Add the game to `config.toml` with the portable port folder:

```toml
[[game]]
pack = "wwhd"
collector = "wwhd"
port_dir = "~/Games/ZeldaWWHDRecomp"
# or, for an install that isn't portable (AppImage):
# live = "~/.config/wwhd/ModManager/Data/wwhd-phone-map/live.bin"
# save = "~/.local/share/wwhd/save/user/cking.sav"
# slot = 0      # Quest Log 0-2 to show while the game is closed
# qr = false    # don't write the in-game QR
```

At start the server writes the QR picture and `url.txt` into the mod's Data folder (if it exists), so the in-game QR
opens this server. With the game closed, the map shows what `cking.sav` says for the last Quest Log played (else the
one furthest along).

Build the pack from your own copy of the game (only read) and the TWWHD Randomizer's location list
(`logic/data/location_data.yaml` from github.com/SuperDude88/TWWHD-Randomizer, MIT: place names, original items and
which file holds each chest or salvage spot):

```sh
gameatlas pack wwhd --game <port folder> --locations location_data.yaml \
  --art ~/.local/share/wwhd-phone-map
```

It writes the 220 chests, sunken treasures and other salvage spots (with their save bits), `stages.json` (each
stage's save table and sea square, for the collector), the Great Sea (one picture per island laid over a plain sea)
and one map per indoor stage with its floors. The island and floor pictures still come from wwhd-phone-map's Python
builders (`--art`: their output folder), which draw them from the same game files; without `--art` the pack has
markers on a plain sea only. The pack holds game data: don't share it.

## Hollow Knight

The live position comes from a small BepInEx 5 plugin (`collectors/hollow-knight-bepinex/`, no Modding API needed, so
it works on the Unity 6 patches); what is done comes from the save (`userN.dat`).

```toml
[[game]]
pack = "hollow-knight"
collector = "hollow-knight"
telemetry_file = "~/.local/share/gameatlas/telemetry/hollow-knight.json"
save_dir = "<Steam>/steamapps/compatdata/367520/pfx/drive_c/users/steamuser/AppData/LocalLow/Team Cherry/Hollow Knight"
# slot = 4   # else the slot the game plays, else the newest userN.dat
```

Build the pack from your own copy of the game (only read; about 2 s):

```sh
gameatlas pack hollow-knight --data "<Hollow Knight>/hollow_knight_Data"
```

One map, the in-game map composed from its room pictures, with the grubs, mask shards, vessel fragments, charms,
relics, keys, chests, Whispering Roots, cocoons and the map's own bench/stag/tram pins, each placed by the game's
compass formula and ticked from the save. While the game is closed the Knight is shown at the bench the save respawns
at. The pack holds game data: don't share it.

## Hollow Knight: Silksong

The same way: a BepInEx 5 plugin (`collectors/silksong-bepinex/`, native Linux: launch option
`./run_bepinex.sh %command%`) for the live position, the save (`userN.dat`, same format as Hollow Knight's) for what
is done.

```toml
[[game]]
pack = "silksong"
collector = "silksong"
telemetry_file = "~/.local/share/gameatlas/telemetry/silksong.json"
save_dir = "~/.config/unity3d/Team Cherry/Hollow Knight Silksong/<Steam ID>"
```

Build the pack from your own copy of the game (only read; about 10 s, it reads all 590 scene bundles):

```sh
gameatlas pack silksong --game "<Steam>/steamapps/common/Hollow Knight Silksong"
```

One map, Pharloom, composed from the in-game map's room pictures, with the mask shards, spool fragments, memory
lockets, tools, relics, mementos, craftmetal, keys, maps, quest items, shell shard pouches and rosaries found in the
scenes, the 29 fleas from the map's own flea tracker, and its bench, bellway, ventrica and shop pins. Ticks come from
the save's scene flags and player bools (fleas, maps, mementos). While the game is closed Hornet is shown at the bench
the save respawns at. The pack holds game data: don't share it.

## Pins and waypoint

Long-press the map (right-click on a computer), or tap 📍 and then the map, to drop a pin: pick a symbol, add a label,
**Save pin** or **Go here**. **Go here** on a pin, a dropped point or any marker's popup sets the waypoint: a ring
on the map, a dashed line from the player, and a chip with the distance and direction (tap it to show the waypoint,
✕ to clear it). Pins, the waypoint and hand ticks are saved per game and **save slot** in
`<state-dir>/<game>/<slot>/waypoints.json` (default `~/.local/share/gameatlas/state`; `default` for a game that
reports no slot, such as Longshot); when the game reports another slot the map switches to that slot's file. Two devices can edit at once: each write carries the `rev` it was based on,
and a stale one is refused (409) with the current state, redone on it and sent again.

## Layout

| Path | What |
|---|---|
| `crates/gameatlas-protocol` | JSON contracts: `TelemetryFrame`, `WaypointState`, `PackManifest`, `LayerDef`, `MarkerDef` |
| `crates/gameatlas-core` | State hub (`tokio::sync::watch`), collectors (mock, telemetry file, Longshot, Stellar Blade, Wind Waker HD, Hollow Knight and Silksong), pack loader, waypoint store, Team Cherry save decoder (Hollow Knight, Silksong) |
| `crates/gameatlas-server` | `axum` HTTP + WebSocket server and the `gameatlas` binary; embeds `web/` |
| `web/` | Plain HTML/CSS/JS + Leaflet 1.9.4 (`CRS.Simple`), no build step |
| `crates/gameatlas-pack-oot-longshot` | Builds the Longshot pack from the player's romfs (zstd + dictionaries, SARC, BYML, Switch 2 BNTX/ASTC) |
| `crates/gameatlas-pack-stellar-blade` | Builds the Stellar Blade pack (IoStore + Oodle, zen packages, `.usmap` properties, `.pak`/`.locres` texts) |
| `crates/gameatlas-pack-wwhd` | Builds the Wind Waker HD pack (Yaz0, SARC, BFRES external files, stage/room actor lists) |
| `crates/gameatlas-pack-hollow-knight` | Builds the Hollow Knight pack (in-game map rooms and pins, scene objects, PlayMaker FSM variables) |
| `crates/gameatlas-pack-silksong` | Builds the Silksong pack (Addressables bundles: in-game map rooms and pins, scene pickups and the items they give) |
| `crates/gameatlas-unity` | Reads Unity player files for pack builders (SerializedFile, UnityFS bundles, type trees, transforms, sprites, textures) |
| `collectors/` | Game-side mods: Stellar Blade (UE4SS Lua), Wind Waker HD (*Phone Map QR*, C guest mod), Hollow Knight and Silksong (BepInEx 5 plugins) |
| `packs/demo` | A small pack drawn for this repo (no game assets) |

## Updates

When running as a server, GameAtlas checks GitHub Releases once 10 seconds after startup and then every 24 hours (only contacting `github.com`).

- **Phone UI:** the **Updates** button on `/` and **☰ → Updates** on `/g/<id>/` show a dot when a newer release is available, let you **Check now**, and offer 1-tap **Update** on Linux, macOS, and Windows. Updates are blocked with `409 Conflict` while a game is playing.
- **Verification & rollback:** downloads are checked against `SHA256SUMS` before replacing `gameatlas` / `gameatlas.exe` (and any `gameatlas-pack-*` binaries already in the same folder), keeping `.prev` backups before an atomic swap and automatic restart.
- **CLI:** `gameatlas --check-update` checks for a newer version and exits; `gameatlas --update` downloads, verifies, and installs it.
- **Config (`~/.config/gameatlas/config.toml`):**

```toml
[update]
enabled = true                 # set false to turn off automatic checks and self-updates
# repo = "xenovorx/gameatlas"
# github_token = "..."         # or GAMEATLAS_GITHUB_TOKEN env var for private forks
```

## API

| Route | What |
|---|---|
| `GET /` | Game list (`web/games.html`) |
| `GET /setup` | Browser game auto-detection, Map Pack builder & `config.toml` setup (`web/setup.html`) |
| `GET /api/games` | `{url, now_ms, now_playing, games: [{id, name, game_id, collector, has_pack, live, last_live_ms}]}`, the one played now first |
| `GET /api/setup` | Detected games, current paths, and pack build status |
| `POST /api/setup/build` | Build a Map Pack and save it into `config.toml` (same-origin only) |
| `POST /api/setup/remove` | Remove a game from `config.toml` (same-origin only) |
| `POST /api/setup/restart` | Restart GameAtlas to apply saved setup changes (same-origin only) |
| `GET /qr.svg` | QR code of `url` |
| `GET /api/update` | Current update status (`current_version`, `latest_version`, `has_update`, `can_apply`, `playing`) |
| `POST /api/update/check` | Check GitHub Releases now (same-origin only) |
| `POST /api/update/apply` | Download, verify `SHA256SUMS`, swap binaries, and restart (same-origin, blocked while playing unless `?force=true`) |

Each game's routes, under `/g/<id>/`:

| Route | What |
|---|---|
| `GET /` | The map page |
| `GET /api/pack` | The game's pack: `{manifest, markers}` |
| `GET /api/packs` | Packs found |
| `GET /api/state` | `{frame, waypoints}` |
| `GET /api/packs/{id}/assets/{path}` | Pack images |
| `GET /ws` | WebSocket: `{"type":"hello",…,"now_ms":…}` (the server's clock), then `frame` / `waypoints` / `now_playing` (`{id, name}` of the game played now on this PC, or nulls) messages |
| `POST /api/waypoints` | Replace one slot's `WaypointState` (pins, `active_waypoint`, `found`); `rev` must match the saved one (else 409 with the current state; `?force=true` skips the check). Saved to `<state-dir>/<game>/<slot>/waypoints.json` |

## Telemetry file

A mod or script writes one `TelemetryFrame` as JSON, ideally to a temporary file renamed over the
target (the watcher also copes with in-place writes):

```json
{"game_id": "demo", "location": {"scene_id": "tower", "coords": [-10, 12, 20], "heading_deg": 300},
 "context": {"era": "adult"}, "progress": {"flags_set": ["demo.tower.token"]}}
```

`coords` are the game's world `[x, y, z]` with `y` up; `heading_deg` is clockwise from map-up.

## Map Packs

A pack is a folder with `manifest.json` (scenes, image layers with `world_bounds`
`[[min_x, min_z], [max_x, max_z]]`, optional `floor_id` / `y_range` / `when: {"era": …}` / `overlays`: more
pictures drawn over the layer's own, each with its own `world_bounds`), and
`markers.json`. Optional manifest fields for the UI: `player_name` (default "Player") and `fit_zoom_offset` (zoom
steps added after fitting a new picture, for pictures with wide empty margins). See `packs/demo`. Packs for real games live outside this repo and are built from
the player's own game files: never commit game assets here.

## Licences

- GameAtlas is **GPL-3.0-or-later** (`LICENSE`).
- `crates/gameatlas-protocol` is **MIT** (`crates/gameatlas-protocol/LICENSE-MIT`), so mods, bridges and
  tools under any licence can read and write GameAtlas's JSON formats.
- Leaflet is BSD-2-Clause (`web/vendor/leaflet/LICENSE`).
- Map Packs carry their own licence; packs built from a game's files are made on the player's machine
  and are not distributed.

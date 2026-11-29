# GameAtlas

A local-first live companion map for PC games, ports and recompilations. One Rust binary serves a
mobile-friendly map to any browser on your network: the player's position and heading, the right
floor and era, collectibles ticked off as you get them, and your own pins.

Status: **v0.1 scaffold** (mock player, telemetry-file collector, demo pack). Game packs come next.

## Run

```sh
cargo run -p gameatlas-server -- --mock          # fake player walking around the demo pack
cargo run -p gameatlas-server -- --telemetry-file /path/to/telemetry.json
cargo test
```

It prints the LAN address and a QR code; open it on your phone (same Wi-Fi). Options:
`--port` (default 8791), `--bind` (default 0.0.0.0; `127.0.0.1` keeps it on this PC),
`--packs-dir`, `--pack-path`, `--pack <id>`, `--state-dir`, `--no-qr`.

## Layout

| Path | What |
|---|---|
| `crates/gameatlas-protocol` | JSON contracts: `TelemetryFrame`, `WaypointState`, `PackManifest`, `LayerDef`, `MarkerDef` |
| `crates/gameatlas-core` | State hub (`tokio::sync::watch`), collectors (mock, telemetry file), pack loader, waypoint store |
| `crates/gameatlas-server` | `axum` HTTP + WebSocket server and the `gameatlas` binary; embeds `web/` |
| `web/` | Plain HTML/CSS/JS + Leaflet 1.9.4 (`CRS.Simple`), no build step |
| `packs/demo` | A small pack drawn for this repo (no game assets) |

## API

| Route | What |
|---|---|
| `GET /api/pack` | Active pack: `{manifest, markers}` |
| `GET /api/packs` | Packs found |
| `GET /api/state` | `{frame, waypoints}` |
| `GET /api/packs/{id}/assets/{path}` | Pack images |
| `GET /ws` | WebSocket: `{"type":"hello"}`, then `frame` / `waypoints` messages |
| `POST /api/waypoints` | Replace the pins; saved to `<state-dir>/<game>/<slot>/waypoints.json` |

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
`[[min_x, min_z], [max_x, max_z]]`, optional `floor_id` / `y_range` / `when: {"era": …}`), and
`markers.json`. See `packs/demo`. Packs for real games live outside this repo and are built from
the player's own game files: never commit game assets here.

## Licences

- GameAtlas is **GPL-3.0-or-later** (`LICENSE`).
- `crates/gameatlas-protocol` is **MIT** (`crates/gameatlas-protocol/LICENSE-MIT`), so mods, bridges and
  tools under any licence can read and write GameAtlas's JSON formats.
- Leaflet is BSD-2-Clause (`web/vendor/leaflet/LICENSE`).
- Map Packs carry their own licence; packs built from a game's files are made on the player's machine
  and are not distributed.

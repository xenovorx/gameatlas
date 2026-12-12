// GameAtlas web UI: Leaflet CRS.Simple map + live WebSocket telemetry.
// No build step: plain browser JavaScript. Pack text is shown with textContent only.
"use strict";

const $ = (id) => document.getElementById(id);
const store = {
  get: (k, d) => { try { const v = localStorage.getItem("ga." + k); return v === null ? d : JSON.parse(v); } catch { return d; } },
  set: (k, v) => { try { localStorage.setItem("ga." + k, JSON.stringify(v)); } catch { /* private mode */ } },
  del: (k) => { try { localStorage.removeItem("ga." + k); } catch { /* private mode */ } },
};

/** This page's game: the `<id>` of `/g/<id>/` (null if the page is served elsewhere). */
const GAME = (() => { const m = location.pathname.match(/\/g\/([^/]+)\//); return m ? decodeURIComponent(m[1]) : null; })();
if (GAME) lastGame.set(GAME);

const ui = {
  pack: null,            // {manifest, markers}
  frame: null,           // latest TelemetryFrame
  waypoints: null,       // WaypointState of the game's current save slot (pins, waypoint, hand ticks), from the server
  sceneId: null,         // scene shown
  layerId: null,         // layer shown
  browse: null,          // scene picked in the zones list (null = follow the player's scene)
  floorPick: null,       // null = auto, else floor_id ("" = no floor)
  eraPick: null,         // null = auto, else era string
  follow: true,
  selected: null,        // marker id picked in the list
  spoilerFree: store.get("spoilerFree", false),
  hideDone: store.get("hideDone", false),
  hiddenCats: new Set(),  // categories turned off; per game (set once the pack is loaded)
  sheetOpen: store.get("sheetOpen", true),
  dropMode: false,       // the next tap on the map drops a pin
  lastFrameAt: 0,        // when the shown frame was sampled, on this device's clock
  clockOffset: 0,        // server clock minus this device's clock, ms
};

// ---------------------------------------------------------------- map
const map = L.map("map", {
  crs: L.CRS.Simple, minZoom: -6, maxZoom: 6, zoomSnap: 0.25, zoomDelta: 0.5,
  attributionControl: false, zoomControl: false,
});
/** Markers shrink as the map is zoomed out past its start view (to 40 %), so the picture still shows under them. */
let startZoom = 0;
function scaleMarkers() {
  const s = Math.max(0.4, Math.min(1, Math.pow(0.7, startZoom - map.getZoom())));
  map.getContainer().style.setProperty("--mk", s.toFixed(3));
}
map.on("zoom", scaleMarkers);
// Map pictures go in their own pane under pins and paths; a layer's overlays stack on its picture in order.
map.createPane("maps").style.zIndex = 350;
// Pin button above the zoom buttons: tap it, then the map (long-press works too).
const PinControl = L.Control.extend({
  onAdd() {
    const box = L.DomUtil.create("div", "leaflet-bar");
    const a = L.DomUtil.create("a", "pin-ctl", box);
    a.id = "pin-btn";
    a.href = "#";
    a.role = "button";
    a.title = "Drop a pin: tap here, then on the map (or long-press the map)";
    a.textContent = "📍";
    L.DomEvent.disableClickPropagation(box);
    L.DomEvent.on(a, "click", (e) => { L.DomEvent.preventDefault(e); setDropMode(!ui.dropMode); });
    return box;
  },
});
new PinControl({ position: "bottomright" }).addTo(map);
L.control.zoom({ position: "bottomright" }).addTo(map);
/** Popups pan clear of the header and the bottom list. */
function popupPadding() {
  L.Popup.mergeOptions({
    autoPanPaddingTopLeft: L.point(10, $("top").offsetHeight + 10),
    autoPanPaddingBottomRight: L.point(10, (ui.sheetOpen ? $("sheet").offsetHeight : 0) + 10),
  });
}
let imageLayer = null;
const markerLayer = L.layerGroup().addTo(map);
const pinLayer = L.layerGroup().addTo(map);
const leafletMarkers = new Map(); // marker id -> L.Marker

function northSign() { return ui.pack && ui.pack.manifest.north === "+z" ? 1 : -1; }
/** World [x, y, z] (or [x, z]) to a Leaflet LatLng: lng = x, lat = ±z (map-up is north). */
function toLatLng(x, z) { return L.latLng(northSign() * z, x); }
function layerBounds(layer) {
  const [[x0, z0], [x1, z1]] = layer.world_bounds;
  return L.latLngBounds(toLatLng(x0, z0), toLatLng(x1, z1));
}
/** URL of a file inside the active pack. */
function assetUrl(rel) {
  return `api/packs/${encodeURIComponent(ui.pack.manifest.id)}/assets/${rel.split("/").map(encodeURIComponent).join("/")}`;
}

const playerIcon = L.divIcon({
  className: "player-icon", iconSize: [36, 36], iconAnchor: [18, 18],
  html: '<div class="arrow"><svg viewBox="0 0 36 36" width="36" height="36">' +
    '<circle cx="18" cy="18" r="9" fill="#5cc8ff" stroke="#0d0f14" stroke-width="3"/>' +
    '<path d="M18 1 L25 14 L18 11 L11 14 Z" fill="#ffd34d" stroke="#0d0f14" stroke-width="2" stroke-linejoin="round"/>' +
    "</svg></div>",
});
const player = L.marker([0, 0], { icon: playerIcon, interactive: false, keyboard: false, zIndexOffset: 1000 });

map.on("dragstart", () => setFollow(false));

// ---------------------------------------------------------------- helpers
function contextOf(frame) {
  const ctx = Object.assign({}, (frame && frame.context) || {});
  if (ui.eraPick) ctx.era = ui.eraPick;
  return ctx;
}
function whenMatches(when, ctx) {
  if (!when) return true;
  return Object.entries(when).every(([k, v]) => ctx[k] === undefined || ctx[k] === v);
}
function scene(id) { return ui.pack && ui.pack.manifest.scenes.find((s) => s.id === id); }
function category(id) { return (ui.pack.manifest.categories || []).find((c) => c.id === id) || { id, name: id, color: "#999" }; }
function floorKey(f) { return f == null ? "" : f; }
function playerScene() { const l = ui.frame && ui.frame.location; return l ? l.scene_id : null; }

const isPlace = (m) => m.category === "place" || m.category === "exit" || !!category(m.category).place;
/** Collectibles count toward "found"; places and exits don't. */
const isCollectible = (m) => !isPlace(m);
function gameDone(m) {
  const flags = (ui.frame && ui.frame.progress && ui.frame.progress.flags_set) || [];
  return !!m.flag && flags.includes(m.flag);
}
/** Marker ids ticked by hand, saved on the server per game and save slot (so every phone sees them). */
let foundCache = { w: undefined, set: new Set() };
function handFound() {
  if (foundCache.w !== ui.waypoints) foundCache = { w: ui.waypoints, set: new Set((ui.waypoints && ui.waypoints.found) || []) };
  return foundCache.set;
}
function isDone(m) { return gameDone(m) || handFound().has(m.id); }

/** What the pack calls the player ("Link"). */
function playerName() { return (ui.pack && ui.pack.manifest.player_name) || "Player"; }

/** The picture for a marker (its own, else its category's), or null for a dot. A found marker uses the category's
 *  `icon_done` when it has a different one (e.g. an open chest); otherwise CSS greys the normal icon. */
function iconOf(m, done) {
  const cat = category(m.category);
  if (done && !m.icon && cat.icon_done && cat.icon_done !== cat.icon) return { src: cat.icon_done, own: true };
  const src = m.icon || cat.icon || null;
  return src ? { src, own: false } : null;
}
/** A small element showing the marker's icon (or a coloured dot), for the map, the list and the pills. */
function iconEl(m, done, size) {
  const pic = iconOf(m, done);
  const cat = category(m.category);
  const el = document.createElement("div");
  el.className = "ic" + (done ? " done" : "") + (pic && pic.own ? " own-done" : "") + (pic ? "" : " dot") + (isPlace(m) ? " place" : "");
  el.style.width = el.style.height = size + "px";
  if (pic) {
    const img = document.createElement("img");
    img.src = assetUrl(pic.src);
    img.alt = "";
    if (m.icon_rotate) img.style.transform = `rotate(${m.icon_rotate}deg)`;
    el.append(img);
  } else {
    el.style.background = cat.color || "#999";
  }
  return el;
}

function toggleFound(id) {
  const on = handFound().has(id);
  changeWaypoints((w) => {
    w.found = (w.found || []).filter((x) => x !== id);
    if (!on) w.found.push(id);
  }, on ? "unmark found" : "mark found");
}

/** The layer to draw for a scene, given the frame (era, floor, height) and the user's picks. */
function pickLayer(sc, frame, ignorePick) {
  const ctx = contextOf(frame);
  let layers = sc.layers.filter((l) => whenMatches(l.when, ctx));
  if (!layers.length) layers = sc.layers;
  if (ui.floorPick !== null && !ignorePick) {
    const l = layers.find((l) => floorKey(l.floor_id) === ui.floorPick);
    if (l) return l;
  }
  const loc = frame && frame.location && frame.location.scene_id === sc.id ? frame.location : null;
  if (loc && loc.floor_id != null) {
    const l = layers.find((l) => l.floor_id === loc.floor_id);
    if (l) return l;
  }
  if (loc) {
    const y = loc.coords[1];
    const l = layers.find((l) => l.y_range && y >= l.y_range[0] && y < l.y_range[1]);
    if (l) return l;
  }
  return layers[0];
}

/** Markers of a scene the filters let through (era, category, spoilers), on any floor. */
function sceneMarkers(sc, ctx) {
  return ui.pack.markers.filter((m) =>
    m.scene_id === sc.id && whenMatches(m.when, ctx) && !ui.hiddenCats.has(m.category) && !(ui.spoilerFree && m.spoiler));
}

// ---------------------------------------------------------------- rendering
/** Reset the per-scene picks when another scene is shown. */
function enterScene(sceneId) {
  ui.sceneId = sceneId;
  ui.floorPick = null;
  ui.selected = null;
  listKey = "";
}

function render(force) {
  if (!ui.pack) return;
  const frame = ui.frame;
  const loc = frame && frame.location;
  const live = loc && scene(loc.scene_id) ? loc.scene_id : null;
  const sceneId = ui.browse || live || ui.sceneId || (ui.pack.manifest.scenes[0] || {}).id;
  const sc = scene(sceneId);
  $("back-to-link").hidden = !(ui.browse && live && ui.browse !== live);
  if (!sc || !sc.layers.length) {
    $("scene-name").textContent = loc ? loc.scene_id : ui.pack.manifest.name;
    $("sub").textContent = loc ? "No map for this area in the pack" : "Waiting for the game…";
    return;
  }
  const sceneChanged = sceneId !== ui.sceneId;
  if (sceneChanged) enterScene(sceneId);
  const layer = pickLayer(sc, frame);
  const layerChanged = layer.id !== ui.layerId;

  if (layerChanged || force) {
    const bounds = layerBounds(layer);
    if (imageLayer) map.removeLayer(imageLayer);
    imageLayer = L.layerGroup([layer, ...(layer.overlays || [])].map((p) =>
      L.imageOverlay(assetUrl(p.image), layerBounds(p), { pane: "maps" }))).addTo(map);
    // Big worlds (a whole sea in game units) need to zoom out further than the usual -6.
    map.setMinZoom(-30);
    map.setMaxZoom(30); // getBoundsZoom is clamped to both limits: lift them before measuring
    const fitZoom = map.getBoundsZoom(bounds);
    map.setMinZoom(Math.min(-6, Math.floor(fitZoom) - 1));
    // Small worlds (a map in map units, e.g. Hollow Knight's ~43 units wide at 100 px each) need to zoom in
    // further than the usual 6 to reach the picture's own detail.
    map.setMaxZoom(Math.max(6, Math.ceil(fitZoom) + 6));
    map.setMaxBounds(bounds.pad(0.5));
    if (sceneChanged || !ui.layerId || force) {
      map.fitBounds(bounds, { animate: false });
      // Some packs' pictures have wide empty margins, or a whole world too small on a phone: start that many
      // steps closer (following the player brings them into view).
      const extra = Number(ui.pack.manifest.fit_zoom_offset) || 0;
      if (extra) map.setZoom(map.getZoom() + extra, { animate: false });
      startZoom = map.getZoom();
      scaleMarkers();
    }
    ui.layerId = layer.id;
  }
  const chipsKey = [sc.id, layer.id, ui.eraPick, ui.floorPick, doneSignature(sc)].join("|");
  if (chipsKey !== lastChipsKey || force) { lastChipsKey = chipsKey; renderChips(sc, layer); }
  renderMarkers(sc, layer);
  renderPins(sc, layer);
  renderPlayer(sc, layer);
  renderWaypoint(sc, layer);
  renderHeader(sc, layer);
  renderList(sc, layer);
}

/** Changes whenever something in the scene is found or the filters change, so counts redraw. */
function doneSignature(sc) {
  return ui.pack.markers.filter((m) => m.scene_id === sc.id && isDone(m)).length + ":" + ui.hiddenCats.size + ":" + ui.spoilerFree;
}

let lastChipsKey = "";
function renderHeader(sc, layer) {
  $("scene-name").textContent = sc.name + (layer.name && sc.layers.length > 1 ? " · " + layer.name : "");
  const f = ui.frame;
  const parts = [];
  if (f) {
    if (f.context && f.context.era) parts.push(f.context.era);
    if (f.context && f.context.hearts) parts.push("♥ " + f.context.hearts);
    const c = f.progress && f.progress.counters;
    if (c) for (const [k, v] of Object.entries(c)) if (k !== "seconds") parts.push(`${k} ${v}`);
    if (f.location && f.location.scene_id !== sc.id) {
      const ps = scene(f.location.scene_id);
      parts.push(ps ? `${playerName()} is in ${ps.name}` : `${playerName()} is in an area this map doesn't have (${f.location.scene_id})`);
    }
  } else parts.push("Waiting for the game…");
  $("sub").textContent = parts.join(" · ");
}

function chip(label, on, onClick, extraClass) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "chip" + (on ? " on" : "") + (extraClass ? " " + extraClass : "");
  b.textContent = label;
  b.addEventListener("click", onClick);
  return b;
}

function renderChips(sc, layer) {
  // Era chips: only when this scene has era-specific layers.
  const eras = [...new Set(sc.layers.map((l) => l.when && l.when.era).filter(Boolean))];
  const eraBox = $("era-chips");
  eraBox.replaceChildren();
  eraBox.hidden = eras.length < 2;
  if (eras.length >= 2) {
    eraBox.append(chip("Auto era", ui.eraPick === null, () => { ui.eraPick = null; render(); }));
    for (const e of eras) eraBox.append(chip(e, ui.eraPick === e, () => { ui.eraPick = e; render(); }));
  }
  // Floor chips: the floors of the layers that match the era, with what's left on each.
  const ctx = contextOf(ui.frame);
  const floors = [...new Map(sc.layers.filter((l) => whenMatches(l.when, ctx)).map((l) => [floorKey(l.floor_id), l])).values()];
  const left = new Map();
  for (const m of sceneMarkers(sc, ctx)) if (isCollectible(m) && !isDone(m)) left.set(floorKey(m.floor_id), (left.get(floorKey(m.floor_id)) || 0) + 1);
  const floorBox = $("floor-chips");
  floorBox.replaceChildren();
  floorBox.hidden = floors.length < 2;
  if (floors.length >= 2) {
    floorBox.append(chip("Auto floor", ui.floorPick === null, () => { ui.floorPick = null; render(); }));
    for (const l of floors) {
      const key = floorKey(l.floor_id);
      const n = left.get(key) || 0;
      floorBox.append(chip((l.name || key || "Floor") + (n ? ` · ${n}` : ""), ui.floorPick === key, () => { ui.floorPick = key; render(); }));
    }
    // Show which floor auto picked.
    if (ui.floorPick === null) {
      const idx = floors.findIndex((l) => l.id === layer.id);
      if (idx >= 0) floorBox.children[idx + 1].classList.add("on");
    }
  }
}

function markerVisible(m, sc, layer, ctx) {
  if (m.scene_id !== sc.id) return false;
  if (m.floor_id != null && m.floor_id !== layer.floor_id) return false;
  if (!whenMatches(m.when, ctx)) return false;
  if (ui.hiddenCats.has(m.category)) return false;
  if (ui.spoilerFree && m.spoiler) return false;
  return true;
}

function popupFor(m) {
  const cat = category(m.category);
  const popup = document.createElement("div");
  const title = document.createElement("strong");
  title.textContent = m.name;
  const sub = document.createElement("div");
  sub.className = "cat";
  sub.textContent = cat.name + (gameDone(m) ? " · found (from the game)" : handFound().has(m.id) ? " · marked found" : "");
  popup.append(title, sub);
  if (m.note && !ui.spoilerFree) {
    const note = document.createElement("div");
    note.textContent = m.note;
    popup.append(note);
  }
  if (isCollectible(m) && !gameDone(m)) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "popup-btn";
    b.textContent = handFound().has(m.id) ? "Not found yet" : "Mark found";
    b.addEventListener("click", () => { map.closePopup(); toggleFound(m.id); });
    popup.append(b);
  }
  const wp = ui.waypoints && ui.waypoints.active_waypoint;
  if (wp && wp.marker_id === m.id) popup.append(popupButton("Clear waypoint", () => setWaypoint(null)));
  else popup.append(popupButton("Go here", () => setWaypoint(markerWaypoint(m))));
  return popup;
}

const ICON_SIZE = { exit: 28, place: 32 };
/** A coloured dot is smaller than a picture: a few hundred of them must not hide the map. */
const DOT_SIZE = 26;
let markerKey = "";
function renderMarkers(sc, layer) {
  const ctx = contextOf(ui.frame);
  const shown = ui.pack.markers.filter((m) => markerVisible(m, sc, layer, ctx) && !(ui.hideDone && isDone(m)));
  const key = layer.id + "|" + shown.map((m) => m.id + (isDone(m) ? "+" : "")).join(",") + "|" + ui.selected;
  if (key === markerKey) return;
  markerKey = key;
  markerLayer.clearLayers();
  leafletMarkers.clear();
  for (const m of shown) {
    const done = isDone(m);
    const size = iconOf(m, done) ? ICON_SIZE[m.category] || 38 : Math.min(DOT_SIZE, ICON_SIZE[m.category] || DOT_SIZE);
    const el = iconEl(m, done, size);
    if (m.id === ui.selected) el.classList.add("sel");
    const icon = L.divIcon({ className: "", html: el.outerHTML, iconSize: [size, size], iconAnchor: [size / 2, size / 2] });
    const z = m.id === ui.selected ? 500 : isPlace(m) ? 0 : done ? 50 : 100;
    const lm = L.marker(toLatLng(m.coords[0], m.coords[2]), { icon, title: m.name, zIndexOffset: z })
      .bindPopup(() => popupFor(m))
      .addTo(markerLayer);
    leafletMarkers.set(m.id, lm);
  }
}

// ---------------------------------------------------------------- bottom list
let listKey = "";
function renderList(sc, layer) {
  const ctx = contextOf(ui.frame);
  const all = sceneMarkers(sc, ctx);
  const items = all.filter(isCollectible);
  const found = items.filter(isDone).length;
  const prog = $("progress");
  prog.replaceChildren();
  const b = document.createElement("b");
  b.textContent = items.length ? `${items.length - found} left` : "Nothing to collect";
  prog.append(b, document.createTextNode(items.length ? ` · ${found} of ${items.length} found in ${sc.name}` : ` in ${sc.name}`));

  const w = ui.waypoints;
  const pins = ((w && w.user_pins) || []).filter((p) => p.scene_id === sc.id);
  const wpId = w && w.active_waypoint ? w.active_waypoint.id : "";
  const key = [sc.id, layer.id, ui.selected, ui.hideDone, ui.spoilerFree, all.map((m) => m.id + (isDone(m) ? "+" : "")).join(","),
    JSON.stringify(pins), wpId].join("|");
  if (key === listKey) return;
  listKey = key;
  const box = $("item-list");
  box.replaceChildren();
  const floors = [...new Set(sc.layers.filter((l) => whenMatches(l.when, ctx)).map((l) => floorKey(l.floor_id)))];
  const catOrder = (ui.pack.manifest.categories || []).map((c) => c.id);
  const sortItems = (list) => list.sort((a, c) => (isDone(a) - isDone(c)) || (catOrder.indexOf(a.category) - catOrder.indexOf(c.category)) || a.name.localeCompare(c.name));
  const group = (title, list) => {
    list = list.filter((m) => !(ui.hideDone && isDone(m)));
    if (!list.length) return;
    const t = document.createElement("div");
    t.className = "group-title";
    t.textContent = title;
    box.append(t);
    for (const m of sortItems(list)) box.append(itemRow(m));
  };
  if (floors.length > 1) {
    const names = new Map(sc.layers.map((l) => [floorKey(l.floor_id), l.name || l.floor_id]));
    for (const f of floors) {
      const shown = floorKey(layer.floor_id) === f ? " (shown)" : "";
      group(`Floor ${names.get(f) || f}${shown}`, items.filter((m) => floorKey(m.floor_id) === f));
    }
    group("Other", items.filter((m) => !floors.includes(floorKey(m.floor_id))));
  } else {
    group("On this map", items);
  }
  if (pins.length) {
    const t = document.createElement("div");
    t.className = "group-title";
    t.textContent = "Your pins";
    box.append(t);
    for (const p of pins) box.append(pinRow(p, p.id === wpId));
  }
  group("Exits and places", all.filter(isPlace));
  if (!box.children.length) {
    const e = document.createElement("div");
    e.className = "empty";
    e.textContent = ui.hideDone && items.length ? "Everything here is found." : "Nothing listed for this area.";
    box.append(e);
  }
}

/** "north-west", "centre"…: where a marker sits on its floor's picture, to tell same-named rows apart. */
function whereOnMap(m) {
  const sc = scene(m.scene_id);
  const l = sc && (sc.layers.find((x) => floorKey(x.floor_id) === floorKey(m.floor_id)) || sc.layers[0]);
  if (!l) return "";
  const [[x0, z0], [x1, z1]] = l.world_bounds;
  const fx = (m.coords[0] - x0) / (x1 - x0);
  let fz = (m.coords[2] - z0) / (z1 - z0);
  if (ui.pack.manifest.north === "+z") fz = 1 - fz;
  const ns = fz < 0.4 ? "north" : fz > 0.6 ? "south" : "";
  const ew = fx < 0.4 ? "west" : fx > 0.6 ? "east" : "";
  return ns && ew ? `${ns}-${ew}` : ns || ew || "centre";
}

function itemRow(m) {
  const row = document.createElement("button");
  row.type = "button";
  row.className = "item" + (isDone(m) ? " done" : "") + (ui.selected === m.id ? " sel" : "");
  const what = document.createElement("span");
  what.className = "what";
  what.textContent = m.name;
  const s = document.createElement("small");
  s.textContent = [whereOnMap(m), m.note && !ui.spoilerFree ? m.note : ""].filter(Boolean).join(" · ");
  what.append(s);
  row.append(iconEl(m, isDone(m), 32), what);
  if (gameDone(m)) {
    const state = document.createElement("span");
    state.className = "state";
    state.textContent = "✓ found";
    row.append(state);
  } else if (isCollectible(m)) {
    // Tick it here without opening the map popup.
    const tick = document.createElement("span");
    tick.className = "tick" + (handFound().has(m.id) ? " on" : "");
    tick.setAttribute("role", "button");
    tick.title = handFound().has(m.id) ? "Not found yet" : "Mark found";
    tick.textContent = "✓";
    tick.addEventListener("click", (e) => { e.stopPropagation(); toggleFound(m.id); });
    row.append(tick);
  }
  row.addEventListener("click", () => showMarker(m));
  return row;
}

function pinRow(p, isWaypoint) {
  const row = document.createElement("button");
  row.type = "button";
  row.className = "item";
  const ic = document.createElement("div");
  ic.className = "ic";
  ic.style.width = ic.style.height = "32px";
  const g = document.createElement("span");
  g.className = "pin";
  g.textContent = pinGlyph[p.kind] || "★";
  ic.append(g);
  const what = document.createElement("span");
  what.className = "what";
  what.textContent = p.label || "Pin";
  const s = document.createElement("small");
  const sc = scene(p.scene_id);
  const l = sc && p.floor_id != null && sc.layers.find((x) => x.floor_id === p.floor_id);
  s.textContent = [l ? (l.name || l.floor_id) : "", whereOnMap(p)].filter(Boolean).join(" · ");
  what.append(s);
  row.append(ic, what);
  if (isWaypoint) {
    const st = document.createElement("span");
    st.className = "state wp";
    st.textContent = "◎ waypoint";
    row.append(st);
  }
  row.addEventListener("click", () => {
    ui.selected = null;
    ui.follow = false;
    $("follow").classList.remove("on");
    $("follow").setAttribute("aria-pressed", "false");
    if (p.floor_id != null) ui.floorPick = p.floor_id;
    render();
    centreAboveSheet(p.coords);
    const lm = pinMarkers.get(p.id);
    if (lm) lm.openPopup();
  });
  return row;
}

function centreAboveSheet(coords) {
  // Centre the point in the part of the map the bottom list leaves visible.
  const zoom = Math.max(map.getZoom(), 1);
  const below = ui.sheetOpen ? $("sheet").offsetHeight : 0;
  const pt = map.project(toLatLng(coords[0], coords[2]), zoom).add([0, below / 2]);
  map.setView(map.unproject(pt, zoom), zoom, { animate: true });
}

/** Jump to a marker: its floor, centred, popup open. */
function showMarker(m) {
  ui.selected = m.id;
  ui.follow = false;
  $("follow").classList.remove("on");
  $("follow").setAttribute("aria-pressed", "false");
  if (m.floor_id != null) ui.floorPick = m.floor_id;
  render();
  centreAboveSheet(m.coords);
  const lm = leafletMarkers.get(m.id);
  if (lm) lm.openPopup();
}

// ---------------------------------------------------------------- zones panel
function openZones() {
  renderZones();
  $("zones").hidden = false;
  history.pushState({ zones: true }, "");
}
function closeZones(fromHistory) {
  if ($("zones").hidden) return;
  $("zones").hidden = true;
  if (!fromHistory && history.state && history.state.zones) history.back();
}
window.addEventListener("popstate", () => closeZones(true));

function renderZones() {
  const box = $("zones-list");
  box.replaceChildren();
  const ctx = {}; // every era: a zone lists what both ages can find
  const here = playerScene();
  let totalLeft = 0, total = 0;
  const groups = [["Overworld", []], ["Dungeons", []]];
  for (const sc of ui.pack.manifest.scenes) {
    if (!sc.layers.length) continue;
    groups[sc.layers.some((l) => l.floor_id != null) ? 1 : 0][1].push(sc);
  }
  const cats = (ui.pack.manifest.categories || []).filter((c) => !isPlace({ category: c.id }));
  for (const [title, list] of groups) {
    if (!list.length) continue;
    const t = document.createElement("div");
    t.className = "group-title";
    t.textContent = title;
    box.append(t);
    for (const sc of list) {
      const items = sceneMarkers(sc, ctx).filter(isCollectible);
      const left = items.filter((m) => !isDone(m));
      totalLeft += left.length;
      total += items.length;
      const row = document.createElement("button");
      row.type = "button";
      row.className = "zone" + (sc.id === here ? " here" : "");
      const what = document.createElement("span");
      what.className = "what";
      what.textContent = sc.name;
      const counts = document.createElement("span");
      counts.className = "counts";
      if (sc.id === here) counts.append(document.createTextNode(`${playerName()} is here `));
      for (const c of cats) {
        const all = items.filter((m) => m.category === c.id);
        if (!all.length) continue;
        const n = document.createElement("span");
        n.className = "count";
        n.append(iconEl({ category: c.id }, false, 18), document.createTextNode(`${all.filter(isDone).length}/${all.length}`));
        counts.append(n);
      }
      if (!items.length) counts.append(document.createTextNode("nothing to collect"));
      what.append(counts);
      const badge = document.createElement("span");
      badge.className = "left " + (left.length ? "some" : items.length ? "none" : "");
      badge.textContent = left.length ? `${left.length} left` : items.length ? "✓ all" : "–";
      row.append(what, badge);
      row.addEventListener("click", () => {
        closeZones();
        if (sc.id === here) { setFollow(true); return; }
        ui.browse = sc.id;
        ui.floorPick = null;
        ui.eraPick = null;
        ui.follow = false;
        $("follow").classList.remove("on");
        render(true);
      });
      box.append(row);
    }
  }
  $("zones-sub").textContent = `${totalLeft} left of ${total} · found = from the game, or marked by you`;
}

// ---------------------------------------------------------------- pins, waypoint and hand ticks (saved on the server)
const PIN_KINDS = [["star", "★"], ["flag", "⚑"], ["chest", "▣"], ["skull", "☠"], ["heart", "♥"], ["question", "?"]];
const pinGlyph = Object.fromEntries(PIN_KINDS);
const sameSlot = (a, b) => a && b && a.game_id === b.game_id && (a.profile_slot || null) === (b.profile_slot || null);

/** A waypoints message or reply from the server. Older revisions of the shown slot are ignored. */
function acceptWaypoints(w) {
  if (!w) return;
  const prev = ui.waypoints;
  if (sameSlot(prev, w) && (w.rev || 0) < (prev.rev || 0)) return;
  ui.waypoints = w;
  if (!sameSlot(prev, w)) migrateLocalTicks(w);
  render();
}

/** Phase 2 kept hand ticks in this browser only: move them to the server once, then forget them here. */
function migrateLocalTicks(w) {
  const key = `manual.${w.game_id}.${w.profile_slot || "default"}`;
  const old = store.get(key, []);
  if (!Array.isArray(old) || !old.length) return;
  changeWaypoints((x) => { x.found = [...new Set([...(x.found || []), ...old.map(String)])]; }, "ticks from this browser")
    .then((ok) => { if (ok) store.del(key); });
}

let saving = Promise.resolve(true);
/** Apply `change` to the current waypoints and save it. Shown at once; if another device saved first, the server
 *  answers 409 with its state and the change is redone on that. Calls run one after another. */
function changeWaypoints(change, what) {
  saving = saving.then(() => sendChange(change, what), () => sendChange(change, what));
  return saving;
}
async function sendChange(change, what) {
  for (let attempt = 0; attempt < 3; attempt++) {
    const base = ui.waypoints;
    if (!base) { toast(`Not connected: couldn't ${what}`); return false; }
    const next = structuredClone(base);
    change(next);
    ui.waypoints = next;
    render();
    let res = null;
    try {
      res = await fetch("api/waypoints", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(next) });
    } catch { /* offline */ }
    // Drop the optimistic copy (unless a newer broadcast already replaced it), then take the server's answer.
    if (res && (res.ok || res.status === 409)) {
      const answer = await res.json();
      if (ui.waypoints === next) ui.waypoints = base;
      acceptWaypoints(answer);
      if (res.ok) return true;
      continue;
    }
    if (ui.waypoints === next) ui.waypoints = base;
    render();
    toast(`Couldn't ${what}: ${res ? (await res.text()) || res.status : "no connection"}`);
    return false;
  }
  toast(`Couldn't ${what}: too many changes at once, try again`);
  return false;
}

let toastTimer = 0;
function toast(text) {
  const t = $("toast");
  t.textContent = text;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { t.hidden = true; }, 4000);
}

function newId() { return "p" + Date.now().toString(36) + Math.random().toString(36).slice(2, 6); }
function shownLayer() { const sc = scene(ui.sceneId); return sc && sc.layers.find((l) => l.id === ui.layerId); }
/** Map point to world [x, y, z]. The height is the player's when they are on this floor, else the floor's middle. */
function worldAt(latlng, sc, layer) {
  const x = latlng.lng, z = latlng.lat * northSign();
  const loc = ui.frame && ui.frame.location;
  const own = loc && loc.scene_id === sc.id ? pickLayer(sc, ui.frame, true) : null;
  let y = 0;
  if (own && own.id === layer.id) y = loc.coords[1];
  else if (layer.y_range && layer.y_range.every((v) => Math.abs(v) < 1e4)) y = (layer.y_range[0] + layer.y_range[1]) / 2;
  return [Math.round(x * 100) / 100, Math.round(y * 100) / 100, Math.round(z * 100) / 100];
}
function markerWaypoint(m) {
  return { id: "wp-" + m.id, scene_id: m.scene_id, floor_id: m.floor_id ?? null, coords: m.coords, kind: "marker", label: m.name, marker_id: m.id };
}
function setWaypoint(p) {
  map.closePopup();
  changeWaypoints((w) => { w.active_waypoint = p; }, p ? "set the waypoint" : "clear the waypoint");
}
function popupButton(label, onClick, extraClass) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "popup-btn" + (extraClass ? " " + extraClass : "");
  b.textContent = label;
  b.addEventListener("click", onClick);
  return b;
}

/** Popup to make or edit a pin: kind, label, then save / go here / delete. */
function pinEditor(pin, isNew) {
  const box = document.createElement("div");
  box.className = "pin-editor";
  const title = document.createElement("strong");
  title.textContent = isNew ? "New pin" : pin.label || "Your pin";
  const kinds = document.createElement("div");
  kinds.className = "kinds";
  let kind = pin.kind || "star";
  for (const [k, g] of PIN_KINDS) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "kind" + (k === kind ? " on" : "");
    b.textContent = g;
    b.title = k;
    b.addEventListener("click", () => { kind = k; for (const x of kinds.children) x.classList.toggle("on", x === b); });
    kinds.append(b);
  }
  const label = document.createElement("input");
  label.type = "text";
  label.maxLength = 80;
  label.placeholder = "Label (optional)";
  label.value = pin.label || "";
  const done = () => ({ ...pin, kind, label: label.value.trim() || null });
  const row = document.createElement("div");
  row.className = "popup-row";
  row.append(popupButton(isNew ? "Save pin" : "Save", () => {
    map.closePopup();
    const p = done();
    changeWaypoints((w) => {
      const i = w.user_pins.findIndex((x) => x.id === p.id);
      if (i >= 0) w.user_pins[i] = p; else w.user_pins.push(p);
      if (w.active_waypoint && w.active_waypoint.id === p.id) w.active_waypoint = p;
    }, "save the pin");
  }));
  row.append(popupButton("Go here", () => {
    const p = done();
    if (isNew) setWaypoint(p);
    else {
      map.closePopup();
      changeWaypoints((w) => {
        const i = w.user_pins.findIndex((x) => x.id === p.id);
        if (i >= 0) w.user_pins[i] = p;
        w.active_waypoint = p;
      }, "set the waypoint");
    }
  }));
  if (!isNew) {
    row.append(popupButton("Delete", () => {
      map.closePopup();
      changeWaypoints((w) => {
        w.user_pins = w.user_pins.filter((x) => x.id !== pin.id);
        if (w.active_waypoint && w.active_waypoint.id === pin.id) w.active_waypoint = null;
      }, "delete the pin");
    }, "danger"));
  }
  label.addEventListener("keydown", (e) => { if (e.key === "Enter") row.firstChild.click(); });
  box.append(title, kinds, label, row);
  return box;
}

function openDropPopup(latlng) {
  setDropMode(false);
  const sc = scene(ui.sceneId), layer = shownLayer();
  if (!sc || !layer) return;
  const pin = { id: newId(), scene_id: sc.id, floor_id: layer.floor_id ?? null, coords: worldAt(latlng, sc, layer), kind: "star", label: null };
  L.popup({ minWidth: 220 }).setLatLng(latlng).setContent(pinEditor(pin, true)).openOn(map);
}
function setDropMode(on) {
  ui.dropMode = on;
  $("pin-btn").classList.toggle("on", on);
  $("map").classList.toggle("dropping", on);
  if (on) toast("Tap the map where the pin goes (or long-press anywhere)");
}
// Long-press on a phone (right-click on a computer) drops a pin; so does a tap after the Pin button.
map.on("contextmenu", (e) => openDropPopup(e.latlng));
map.on("click", (e) => { if (ui.dropMode) openDropPopup(e.latlng); });

let pinKey = "";
const pinMarkers = new Map(); // pin id -> L.Marker
function renderPins(sc, layer) {
  const w = ui.waypoints;
  const pins = (w && w.user_pins) || [];
  const wp = w && w.active_waypoint;
  // Rebuild only when the pins or the layer change, so open pin popups survive new frames.
  const key = layer.id + "|" + JSON.stringify(pins) + "|" + JSON.stringify(wp);
  if (key === pinKey) return;
  pinKey = key;
  pinLayer.clearLayers();
  pinMarkers.clear();
  const onLayer = (p) => p.scene_id === sc.id && (p.floor_id == null || p.floor_id === layer.floor_id);
  if (wp && onLayer(wp)) {
    // A ring around the target (pin, marker or point); the pin or marker itself stays clickable on top.
    const ring = L.divIcon({ className: "", html: '<div class="wp-ring"></div>', iconSize: [46, 46], iconAnchor: [23, 23] });
    const t = L.marker(toLatLng(wp.coords[0], wp.coords[2]), { icon: ring, title: "Waypoint", zIndexOffset: -100 });
    const pop = document.createElement("div");
    const title = document.createElement("strong");
    title.textContent = "Waypoint" + (wp.label ? ": " + wp.label : "");
    pop.append(title, popupButton("Clear waypoint", () => setWaypoint(null)));
    t.bindPopup(pop).addTo(pinLayer);
  }
  for (const p of pins) {
    if (!onLayer(p)) continue;
    const el = document.createElement("div");
    el.className = "pin";
    el.textContent = pinGlyph[p.kind] || "★";
    const icon = L.divIcon({ className: "", html: el.outerHTML, iconSize: [26, 26], iconAnchor: [13, 13] });
    const lm = L.marker(toLatLng(p.coords[0], p.coords[2]), { icon, title: p.label || p.kind || "pin", zIndexOffset: 600 })
      .bindPopup(() => pinEditor(p, false), { minWidth: 220 })
      .addTo(pinLayer);
    pinMarkers.set(p.id, lm);
  }
}

/** Distance and direction from the player to the waypoint, for the header chip and the dashed line. */
function waypointInfo() {
  const wp = ui.waypoints && ui.waypoints.active_waypoint;
  if (!wp) return null;
  const loc = ui.frame && ui.frame.location;
  if (!loc || loc.scene_id !== wp.scene_id) {
    const s = scene(wp.scene_id);
    return { wp, text: "◎ in " + (s ? s.name : wp.scene_id), sameScene: false };
  }
  const dx = wp.coords[0] - loc.coords[0], dz = wp.coords[2] - loc.coords[2];
  const dist = Math.hypot(dx, dz);
  const bearing = (Math.atan2(dx, northSign() * dz) * 180) / Math.PI; // clockwise from map-up
  const sc = scene(loc.scene_id);
  const own = sc ? pickLayer(sc, ui.frame, true) : null;
  let floor = "";
  if (wp.floor_id != null && own && floorKey(own.floor_id) !== wp.floor_id) {
    const l = sc.layers.find((x) => x.floor_id === wp.floor_id);
    floor = " · " + ((l && l.name) || wp.floor_id);
  }
  const text = dist < 3 ? "◎ here" + floor : `◎ ${dist < 100 ? dist.toFixed(0) : Math.round(dist / 10) * 10} m${floor}`;
  return { wp, text, bearing: dist < 3 ? null : bearing, sameScene: true, otherFloor: !!floor };
}
const wpLine = L.polyline([], { color: "#5cc8ff", weight: 3, dashArray: "6 8", interactive: false });
function renderWaypoint(sc, layer) {
  const info = waypointInfo();
  const chipEl = $("wp-chip");
  $("wp-row").hidden = !info;
  if (info) {
    chipEl.replaceChildren();
    if (info.bearing != null) {
      const a = document.createElement("span");
      a.className = "wp-arrow";
      a.textContent = "↑";
      a.style.transform = `rotate(${Math.round(info.bearing)}deg)`;
      chipEl.append(a);
    }
    chipEl.append(document.createTextNode(info.text));
    chipEl.title = "Waypoint" + (info.wp.label ? ": " + info.wp.label : "") + " (tap to show it)";
  }
  const loc = ui.frame && ui.frame.location;
  const draw = info && info.sameScene && loc && loc.scene_id === sc.id && map.hasLayer(player);
  if (!draw) { if (map.hasLayer(wpLine)) map.removeLayer(wpLine); return; }
  wpLine.setLatLngs([toLatLng(loc.coords[0], loc.coords[2]), toLatLng(info.wp.coords[0], info.wp.coords[2])]);
  wpLine.setStyle({ opacity: info.otherFloor ? 0.45 : 0.9 });
  if (!map.hasLayer(wpLine)) wpLine.addTo(map);
}
/** Show the waypoint: its scene and floor, centred. */
function showWaypoint() {
  const wp = ui.waypoints && ui.waypoints.active_waypoint;
  if (!wp || !scene(wp.scene_id)) return;
  ui.follow = false;
  $("follow").classList.remove("on");
  $("follow").setAttribute("aria-pressed", "false");
  // In the player's own scene, leave any browsed scene; elsewhere, browse to it.
  ui.browse = wp.scene_id === playerScene() ? null : wp.scene_id;
  // Switch scenes here, before picking the floor, so render() sees no scene change
  // and its reset doesn't wipe the floor. render(true) still refits the map.
  if (wp.scene_id !== ui.sceneId) enterScene(wp.scene_id);
  ui.floorPick = wp.floor_id ?? null;
  render(true);
  centreAboveSheet(wp.coords);
}

let lastPan = -Infinity; // the first frame always pans, however soon after the page opened
function renderPlayer(sc, layer) {
  const loc = ui.frame && ui.frame.location;
  // Draw the player only on the floor they are really on, even while another floor is picked by hand.
  const own = loc && loc.scene_id === sc.id ? pickLayer(sc, ui.frame, true) : null;
  const here = own && floorKey(own.floor_id) === floorKey(layer.floor_id);
  if (!here) { if (map.hasLayer(player)) map.removeLayer(player); return; }
  const ll = toLatLng(loc.coords[0], loc.coords[2]);
  player.setLatLng(ll);
  if (!map.hasLayer(player)) player.addTo(map);
  const el = player.getElement();
  if (el && loc.heading_deg != null) el.querySelector(".arrow").style.transform = `rotate(${loc.heading_deg}deg)`;
  const now = performance.now();
  if (ui.follow && now - lastPan > 250) {
    lastPan = now;
    // Keep the player in the part of the map the bottom list leaves visible.
    const below = ui.sheetOpen ? $("sheet").offsetHeight : 0;
    const target = below ? map.unproject(map.project(ll).add([0, below / 2])) : ll;
    map.panTo(target, { animate: true, duration: 0.25, noMoveStart: true });
  }
}

// ---------------------------------------------------------------- controls
function setFollow(on) {
  ui.follow = on;
  $("follow").classList.toggle("on", on);
  $("follow").setAttribute("aria-pressed", String(on));
  if (on) {
    // Following goes back to the player's own scene and floor.
    ui.browse = null;
    ui.floorPick = null;
    ui.selected = null;
    render();
  }
}
$("follow").addEventListener("click", () => setFollow(!ui.follow));
$("back-to-link").addEventListener("click", () => setFollow(true));
$("wp-chip").addEventListener("click", showWaypoint);
$("wp-clear").addEventListener("click", () => setWaypoint(null));
$("scene-btn").addEventListener("click", openZones);
$("zones-btn").addEventListener("click", openZones);
$("zones-close").addEventListener("click", () => closeZones());
$("spoiler-free").checked = ui.spoilerFree;
$("spoiler-free").addEventListener("change", (e) => { ui.spoilerFree = e.target.checked; store.set("spoilerFree", ui.spoilerFree); markerKey = ""; listKey = ""; render(); });
$("hide-done").checked = ui.hideDone;
$("hide-done").addEventListener("change", (e) => { ui.hideDone = e.target.checked; store.set("hideDone", ui.hideDone); markerKey = ""; listKey = ""; render(); });

function hiddenCatsKey() { return "hiddenCats." + ui.pack.manifest.id; }

function renderCategoryPills() {
  const box = $("category-pills");
  box.replaceChildren();
  for (const c of ui.pack.manifest.categories || []) {
    const b = chip("", !ui.hiddenCats.has(c.id), () => {
      if (ui.hiddenCats.has(c.id)) ui.hiddenCats.delete(c.id); else ui.hiddenCats.add(c.id);
      store.set(hiddenCatsKey(), [...ui.hiddenCats]);
      markerKey = "";
      listKey = "";
      renderCategoryPills();
      render();
    }, ui.hiddenCats.has(c.id) ? "off-cat" : "");
    b.append(iconEl({ category: c.id }, false, 20), document.createTextNode(c.name));
    box.append(b);
  }
}

// The bottom sheet: swipe (or tap the handle) down to hide the list, up to show it.
function setSheet(open) {
  ui.sheetOpen = open;
  store.set("sheetOpen", open);
  $("sheet").classList.toggle("min", !open);
}
(function sheetGestures() {
  const head = $("sheet-head");
  let y0 = null;
  head.addEventListener("pointerdown", (e) => { if (e.target.closest("button")) return; y0 = e.clientY; head.setPointerCapture(e.pointerId); });
  head.addEventListener("pointerup", (e) => {
    if (y0 === null) return;
    const dy = e.clientY - y0;
    y0 = null;
    if (dy > 25) setSheet(false); else if (dy < -25) setSheet(true); else setSheet(!ui.sheetOpen);
  });
  head.addEventListener("pointercancel", () => { y0 = null; });
  setSheet(ui.sheetOpen);
  // Keep the zoom buttons above the sheet.
  new ResizeObserver(() => {
    document.documentElement.style.setProperty("--sheet-h", $("sheet").offsetHeight + "px");
    popupPadding();
  }).observe($("sheet"));
  new ResizeObserver(popupPadding).observe($("top"));
})();

// ---------------------------------------------------------------- live connection
function setStatus(state, title) {
  const d = $("status");
  d.className = "dot " + state;
  d.title = title;
}
// "Live" goes by when the frame was sampled (ts_ms), not when it arrived: the server also sends the
// last frame it has, which may be from yesterday's session. A frame without ts_ms counts from arrival.
let connected = false;
function takeFrame(frame) {
  ui.frame = frame;
  if (frame) ui.lastFrameAt = frame.ts_ms ? frame.ts_ms - ui.clockOffset : Date.now();
  updateStatus();
}
function updateStatus() {
  if (!connected) return;
  if (ui.lastFrameAt && Date.now() - ui.lastFrameAt <= 5000) setStatus("on", "Live");
  else setStatus("stale", "Connected, no game data for 5 s");
}

let retry = 1000;
function connect() {
  const ws = new WebSocket((location.protocol === "https:" ? "wss://" : "ws://") + location.host + location.pathname.replace(/[^/]*$/, "") + "ws");
  ws.onopen = () => { retry = 1000; connected = true; updateStatus(); };
  ws.onmessage = (ev) => {
    let msg;
    try { msg = JSON.parse(ev.data); } catch { return; }
    if (msg.type === "hello") {
      if (msg.now_ms) ui.clockOffset = msg.now_ms - Date.now();
    } else if (msg.type === "frame") { takeFrame(msg.frame); render(); }
    else if (msg.type === "now_playing") showNowPlaying(msg);
    else if (msg.type === "waypoints") acceptWaypoints(msg.waypoints);
  };
  ws.onclose = () => {
    connected = false;
    setStatus("off", "Not connected, retrying");
    setTimeout(connect, retry);
    retry = Math.min(retry * 2, 10000);
  };
  ws.onerror = () => ws.close();
}
setInterval(updateStatus, 1000);

// ---------------------------------------------------------------- other games on this PC, "Add a phone"
// When another game starts being played, offer it; never jump by itself (the user may be reading this map).
let nowPlaying = null;
const npDismissed = new Set();
function showNowPlaying(msg) {
  nowPlaying = msg.id ? msg : null;
  const show = nowPlaying && GAME && nowPlaying.id !== GAME && !npDismissed.has(nowPlaying.id);
  $("np-row").hidden = !show;
  if (show) $("np-chip").textContent = `▶ Now playing: ${nowPlaying.name || nowPlaying.id} · switch`;
}
$("np-chip").addEventListener("click", () => {
  if (!nowPlaying) return;
  lastGame.set(nowPlaying.id);
  location.href = `/g/${encodeURIComponent(nowPlaying.id)}/`;
});
$("np-dismiss").addEventListener("click", () => { if (nowPlaying) npDismissed.add(nowPlaying.id); showNowPlaying(nowPlaying || {}); });

function setMenu(open) {
  $("menu").hidden = !open;
  $("menu-btn").setAttribute("aria-expanded", String(open));
}
$("menu-btn").addEventListener("click", (e) => { e.stopPropagation(); setMenu($("menu").hidden); });
$("menu-phone").addEventListener("click", () => { setMenu(false); openAddPhone(); });
$("menu-update").addEventListener("click", () => { setMenu(false); openUpdateModal(); });
document.addEventListener("click", (e) => { if (!$("menu").hidden && !$("menu").contains(e.target)) setMenu(false); });
initUpdateWatch((u) => {
  const has = Boolean(u && u.has_update);
  $("menu-btn").classList.toggle("has-update", has);
  $("menu-update").textContent = has && u.latest_version ? `Update to v${u.latest_version}` : "Updates";
});

async function start() {
  try {
    const res = await fetch("api/pack");
    if (!res.ok) throw new Error(await res.text());
    ui.pack = await res.json();
    // Before 5a the turned-off categories were one list for every game: take it over once.
    ui.hiddenCats = new Set(store.get(hiddenCatsKey(), store.get("hiddenCats", [])));
    document.title = "GameAtlas · " + ui.pack.manifest.name;
    $("back-to-link").textContent = "◀ " + playerName();
    $("follow").title = `Keep ${playerName()} in view`;
    renderCategoryPills();
    const st = await (await fetch("api/state")).json();
    ui.frame = st.frame;
    render(true);
    acceptWaypoints(st.waypoints);
    if (location.hash === "#zones") openZones();
  } catch (e) {
    $("scene-name").textContent = "GameAtlas";
    $("sub").textContent = "No map pack loaded: " + e.message;
  }
  connect();
}
start();

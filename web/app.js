// GameAtlas web UI: Leaflet CRS.Simple map + live WebSocket telemetry.
// No build step: plain browser JavaScript. Pack text is shown with textContent only.
"use strict";

const $ = (id) => document.getElementById(id);
const store = {
  get: (k, d) => { try { const v = localStorage.getItem("ga." + k); return v === null ? d : JSON.parse(v); } catch { return d; } },
  set: (k, v) => { try { localStorage.setItem("ga." + k, JSON.stringify(v)); } catch { /* private mode */ } },
};

const ui = {
  pack: null,            // {manifest, markers}
  frame: null,           // latest TelemetryFrame
  waypoints: null,       // WaypointState
  sceneId: null,         // scene shown
  layerId: null,         // layer shown
  browse: null,          // scene picked in the zones list (null = follow the player's scene)
  floorPick: null,       // null = auto, else floor_id ("" = no floor)
  eraPick: null,         // null = auto, else era string
  follow: true,
  selected: null,        // marker id picked in the list
  spoilerFree: store.get("spoilerFree", false),
  hideDone: store.get("hideDone", false),
  hiddenCats: new Set(store.get("hiddenCats", [])),
  sheetOpen: store.get("sheetOpen", true),
  manual: new Set(),     // marker ids the player ticked by hand (per game and save slot)
  manualKey: null,
  lastFrameAt: 0,
};

// ---------------------------------------------------------------- map
const map = L.map("map", {
  crs: L.CRS.Simple, minZoom: -6, maxZoom: 6, zoomSnap: 0.25, zoomDelta: 0.5,
  attributionControl: false, zoomControl: false,
});
L.control.zoom({ position: "bottomright" }).addTo(map);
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

const isPlace = (m) => m.category === "place" || m.category === "exit";
/** Collectibles count toward "found"; places and exits don't. */
const isCollectible = (m) => !isPlace(m);
function gameDone(m) {
  const flags = (ui.frame && ui.frame.progress && ui.frame.progress.flags_set) || [];
  return !!m.flag && flags.includes(m.flag);
}
function isDone(m) { return gameDone(m) || ui.manual.has(m.id); }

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

/** Hand ticks belong to one game and save slot. */
function syncManual() {
  const game = ui.pack ? ui.pack.manifest.game_id : "none";
  const slot = (ui.frame && ui.frame.session && ui.frame.session.profile_slot) || "default";
  const key = `manual.${game}.${slot}`;
  if (key !== ui.manualKey) {
    ui.manualKey = key;
    ui.manual = new Set(store.get(key, []));
    markerKey = "";
    listKey = "";
  }
}
function toggleManual(id) {
  if (ui.manual.has(id)) ui.manual.delete(id); else ui.manual.add(id);
  store.set(ui.manualKey, [...ui.manual]);
  markerKey = "";
  listKey = "";
  render();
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
function render(force) {
  if (!ui.pack) return;
  syncManual();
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
  if (sceneChanged) { ui.sceneId = sceneId; ui.floorPick = null; ui.selected = null; listKey = ""; }
  const layer = pickLayer(sc, frame);
  const layerChanged = layer.id !== ui.layerId;

  if (layerChanged || force) {
    const bounds = layerBounds(layer);
    if (imageLayer) map.removeLayer(imageLayer);
    imageLayer = L.imageOverlay(assetUrl(layer.image), bounds).addTo(map);
    imageLayer.bringToBack();
    map.setMaxBounds(bounds.pad(0.5));
    if (sceneChanged || !ui.layerId || force) {
      map.fitBounds(bounds, { animate: false });
      // Some packs' pictures have wide empty margins: start that many steps closer.
      const extra = Number(ui.pack.manifest.fit_zoom_offset) || 0;
      if (extra) map.setZoom(map.getZoom() + extra, { animate: false });
    }
    ui.layerId = layer.id;
  }
  const chipsKey = [sc.id, layer.id, ui.eraPick, ui.floorPick, doneSignature(sc)].join("|");
  if (chipsKey !== lastChipsKey || force) { lastChipsKey = chipsKey; renderChips(sc, layer); }
  renderMarkers(sc, layer);
  renderPins(sc, layer);
  renderPlayer(sc, layer);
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
      parts.push(`${playerName()} is in ${ps ? ps.name : f.location.scene_id}`);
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
  sub.textContent = cat.name + (gameDone(m) ? " · found (from the game)" : ui.manual.has(m.id) ? " · marked found" : "");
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
    b.textContent = ui.manual.has(m.id) ? "Not found yet" : "Mark found";
    b.addEventListener("click", () => { map.closePopup(); toggleManual(m.id); });
    popup.append(b);
  }
  return popup;
}

const ICON_SIZE = { exit: 28, place: 32 };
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
    const size = ICON_SIZE[m.category] || 38;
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

  const key = [sc.id, layer.id, ui.selected, ui.hideDone, ui.spoilerFree, all.map((m) => m.id + (isDone(m) ? "+" : "")).join(",")].join("|");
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
    tick.className = "tick" + (ui.manual.has(m.id) ? " on" : "");
    tick.setAttribute("role", "button");
    tick.title = ui.manual.has(m.id) ? "Not found yet" : "Mark found";
    tick.textContent = "✓";
    tick.addEventListener("click", (e) => { e.stopPropagation(); toggleManual(m.id); });
    row.append(tick);
  }
  row.addEventListener("click", () => showMarker(m));
  return row;
}

/** Jump to a marker: its floor, centred, popup open. */
function showMarker(m) {
  ui.selected = m.id;
  ui.follow = false;
  $("follow").classList.remove("on");
  $("follow").setAttribute("aria-pressed", "false");
  if (m.floor_id != null) ui.floorPick = m.floor_id;
  render();
  // Centre the marker in the part of the map the bottom list leaves visible.
  const zoom = Math.max(map.getZoom(), 1);
  const below = ui.sheetOpen ? $("sheet").offsetHeight : 0;
  const pt = map.project(toLatLng(m.coords[0], m.coords[2]), zoom).add([0, below / 2]);
  map.setView(map.unproject(pt, zoom), zoom, { animate: true });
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

// ---------------------------------------------------------------- pins (waypoints)
const pinGlyph = { star: "★", chest: "▣", skull: "☠", heart: "♥" };
let pinKey = "";
function renderPins(sc, layer) {
  const w = ui.waypoints;
  const pins = w ? (w.user_pins || []).concat(w.active_waypoint ? [w.active_waypoint] : []) : [];
  // Rebuild only when the pins or the layer change, so open pin popups survive new frames.
  const key = layer.id + "|" + JSON.stringify(pins);
  if (key === pinKey) return;
  pinKey = key;
  pinLayer.clearLayers();
  for (const p of pins) {
    if (p.scene_id !== sc.id || (p.floor_id != null && p.floor_id !== layer.floor_id)) continue;
    const el = document.createElement("div");
    el.className = "pin";
    el.style.color = p === w.active_waypoint ? "#5cc8ff" : "#ffd34d";
    el.textContent = pinGlyph[p.kind] || "★";
    const icon = L.divIcon({ className: "", html: el.outerHTML, iconSize: [22, 22], iconAnchor: [11, 11] });
    const m = L.marker(toLatLng(p.coords[0], p.coords[2]), { icon, title: p.label || p.kind || "pin" });
    if (p.label) { const t = document.createElement("div"); t.textContent = p.label; m.bindPopup(t); }
    m.addTo(pinLayer);
  }
}

let lastPan = 0;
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
    map.panTo(ll, { animate: true, duration: 0.25, noMoveStart: true });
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
$("scene-btn").addEventListener("click", openZones);
$("zones-btn").addEventListener("click", openZones);
$("zones-close").addEventListener("click", () => closeZones());
$("spoiler-free").checked = ui.spoilerFree;
$("spoiler-free").addEventListener("change", (e) => { ui.spoilerFree = e.target.checked; store.set("spoilerFree", ui.spoilerFree); markerKey = ""; listKey = ""; render(); });
$("hide-done").checked = ui.hideDone;
$("hide-done").addEventListener("change", (e) => { ui.hideDone = e.target.checked; store.set("hideDone", ui.hideDone); markerKey = ""; listKey = ""; render(); });

function renderCategoryPills() {
  const box = $("category-pills");
  box.replaceChildren();
  for (const c of ui.pack.manifest.categories || []) {
    const b = chip("", !ui.hiddenCats.has(c.id), () => {
      if (ui.hiddenCats.has(c.id)) ui.hiddenCats.delete(c.id); else ui.hiddenCats.add(c.id);
      store.set("hiddenCats", [...ui.hiddenCats]);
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
  new ResizeObserver(() => document.documentElement.style.setProperty("--sheet-h", $("sheet").offsetHeight + "px")).observe($("sheet"));
})();

// ---------------------------------------------------------------- live connection
function setStatus(state, title) {
  const d = $("status");
  d.className = "dot " + state;
  d.title = title;
}

let retry = 1000;
function connect() {
  const ws = new WebSocket((location.protocol === "https:" ? "wss://" : "ws://") + location.host + location.pathname.replace(/[^/]*$/, "") + "ws");
  ws.onopen = () => { retry = 1000; setStatus("on", "Live"); };
  ws.onmessage = (ev) => {
    let msg;
    try { msg = JSON.parse(ev.data); } catch { return; }
    if (msg.type === "frame") { ui.frame = msg.frame; ui.lastFrameAt = Date.now(); render(); }
    else if (msg.type === "waypoints") { ui.waypoints = msg.waypoints; render(); }
  };
  ws.onclose = () => {
    setStatus("off", "Not connected, retrying");
    setTimeout(connect, retry);
    retry = Math.min(retry * 2, 10000);
  };
  ws.onerror = () => ws.close();
}
setInterval(() => {
  const d = $("status");
  if (d.classList.contains("on") && ui.lastFrameAt && Date.now() - ui.lastFrameAt > 5000) setStatus("stale", "Connected, no game data for 5 s");
  else if (d.classList.contains("stale") && Date.now() - ui.lastFrameAt <= 5000) setStatus("on", "Live");
}, 1000);

async function start() {
  try {
    const res = await fetch("api/pack");
    if (!res.ok) throw new Error(await res.text());
    ui.pack = await res.json();
    document.title = "GameAtlas · " + ui.pack.manifest.name;
    $("back-to-link").textContent = "◀ " + playerName();
    $("follow").title = `Keep ${playerName()} in view`;
    renderCategoryPills();
    const st = await (await fetch("api/state")).json();
    ui.frame = st.frame;
    ui.waypoints = st.waypoints;
    render(true);
    if (location.hash === "#zones") openZones();
  } catch (e) {
    $("scene-name").textContent = "GameAtlas";
    $("sub").textContent = "No map pack loaded: " + e.message;
  }
  connect();
}
start();

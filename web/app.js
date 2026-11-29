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
  floorPick: null,       // null = auto, else floor_id ("" = no floor)
  eraPick: null,         // null = auto, else era string
  follow: true,
  spoilerFree: store.get("spoilerFree", false),
  hideDone: store.get("hideDone", false),
  hiddenCats: new Set(store.get("hiddenCats", [])),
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

function northSign() { return ui.pack && ui.pack.manifest.north === "+z" ? 1 : -1; }
/** World [x, y, z] (or [x, z]) to a Leaflet LatLng: lng = x, lat = ±z (map-up is north). */
function toLatLng(x, z) { return L.latLng(northSign() * z, x); }
function layerBounds(layer) {
  const [[x0, z0], [x1, z1]] = layer.world_bounds;
  return L.latLngBounds(toLatLng(x0, z0), toLatLng(x1, z1));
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

// ---------------------------------------------------------------- rendering
function render(force) {
  if (!ui.pack) return;
  const frame = ui.frame;
  const loc = frame && frame.location;
  const sceneId = (loc && scene(loc.scene_id) ? loc.scene_id : null) || ui.sceneId || (ui.pack.manifest.scenes[0] || {}).id;
  const sc = scene(sceneId);
  if (!sc || !sc.layers.length) {
    $("scene-name").textContent = loc ? loc.scene_id : ui.pack.manifest.name;
    $("sub").textContent = loc ? "No map for this area in the pack" : "Waiting for the game…";
    return;
  }
  const sceneChanged = sceneId !== ui.sceneId;
  if (sceneChanged) { ui.sceneId = sceneId; ui.floorPick = null; }
  const layer = pickLayer(sc, frame);
  const layerChanged = layer.id !== ui.layerId;

  if (layerChanged || force) {
    const bounds = layerBounds(layer);
    const url = `api/packs/${encodeURIComponent(ui.pack.manifest.id)}/assets/${layer.image.split("/").map(encodeURIComponent).join("/")}`;
    if (imageLayer) map.removeLayer(imageLayer);
    imageLayer = L.imageOverlay(url, bounds).addTo(map);
    imageLayer.bringToBack();
    map.setMaxBounds(bounds.pad(0.5));
    if (sceneChanged || !ui.layerId || force) map.fitBounds(bounds, { animate: false });
    ui.layerId = layer.id;
  }
  const chipsKey = [sc.id, layer.id, ui.eraPick, ui.floorPick].join("|");
  if (chipsKey !== lastChipsKey || force) { lastChipsKey = chipsKey; renderChips(sc, layer); }
  renderMarkers(sc, layer);
  renderPins(sc, layer);
  renderPlayer(sc, layer);
  renderHeader(sc, layer);
}

let lastChipsKey = "";
function renderHeader(sc, layer) {
  $("scene-name").textContent = sc.name + (layer.name && sc.layers.length > 1 ? " · " + layer.name : "");
  const f = ui.frame;
  const parts = [];
  if (f) {
    if (f.context && f.context.era) parts.push(f.context.era);
    const c = f.progress && f.progress.counters;
    if (c) for (const [k, v] of Object.entries(c)) if (k !== "seconds") parts.push(`${k} ${v}`);
    if (f.location && f.location.scene_id !== sc.id) parts.push(`player in ${f.location.scene_id}`);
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
  // Floor chips: the floors of the layers that match the era.
  const ctx = contextOf(ui.frame);
  const floors = [...new Map(sc.layers.filter((l) => whenMatches(l.when, ctx)).map((l) => [floorKey(l.floor_id), l])).values()];
  const floorBox = $("floor-chips");
  floorBox.replaceChildren();
  floorBox.hidden = floors.length < 2;
  if (floors.length >= 2) {
    floorBox.append(chip("Auto floor", ui.floorPick === null, () => { ui.floorPick = null; render(); }));
    for (const l of floors) {
      const key = floorKey(l.floor_id);
      floorBox.append(chip(l.name || key || "Floor", ui.floorPick === key, () => { ui.floorPick = key; render(); }));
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

let markerKey = "";
function renderMarkers(sc, layer) {
  const done = new Set((ui.frame && ui.frame.progress && ui.frame.progress.flags_set) || []);
  const ctx = contextOf(ui.frame);
  const shown = ui.pack.markers.filter((m) => markerVisible(m, sc, layer, ctx) && !(ui.hideDone && m.flag && done.has(m.flag)));
  const key = layer.id + "|" + shown.map((m) => m.id + (m.flag && done.has(m.flag) ? "+" : "")).join(",");
  // Progress over this scene's flagged markers (spoilers included in the count only when shown).
  const flagged = ui.pack.markers.filter((m) => m.scene_id === sc.id && m.flag && !(ui.spoilerFree && m.spoiler));
  const got = flagged.filter((m) => done.has(m.flag)).length;
  $("progress").textContent = flagged.length ? `${got}/${flagged.length} collected here` : "";
  if (key === markerKey) return;
  markerKey = key;
  markerLayer.clearLayers();
  for (const m of shown) {
    const cat = category(m.category);
    const el = document.createElement("div");
    el.className = "mk" + (m.flag && done.has(m.flag) ? " done" : "") + (m.flag ? "" : " place");
    el.style.background = cat.color || "#999";
    const icon = L.divIcon({ className: "", html: el.outerHTML, iconSize: [18, 18], iconAnchor: [9, 9] });
    const popup = document.createElement("div");
    const title = document.createElement("strong");
    title.textContent = m.name;
    const sub = document.createElement("div");
    sub.className = "cat";
    sub.textContent = cat.name + (m.flag && done.has(m.flag) ? " · collected" : "");
    popup.append(title, sub);
    if (m.note && !ui.spoilerFree) {
      const note = document.createElement("div");
      note.textContent = m.note;
      popup.append(note);
    }
    L.marker(toLatLng(m.coords[0], m.coords[2]), { icon, title: m.name }).bindPopup(popup).addTo(markerLayer);
  }
}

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
  if (on) render();
}
$("follow").addEventListener("click", () => setFollow(!ui.follow));
$("spoiler-free").checked = ui.spoilerFree;
$("spoiler-free").addEventListener("change", (e) => { ui.spoilerFree = e.target.checked; store.set("spoilerFree", ui.spoilerFree); markerKey = ""; render(); });
$("hide-done").checked = ui.hideDone;
$("hide-done").addEventListener("change", (e) => { ui.hideDone = e.target.checked; store.set("hideDone", ui.hideDone); markerKey = ""; render(); });

function renderCategoryPills() {
  const box = $("category-pills");
  box.replaceChildren();
  for (const c of ui.pack.manifest.categories || []) {
    const b = chip("", !ui.hiddenCats.has(c.id), () => {
      if (ui.hiddenCats.has(c.id)) ui.hiddenCats.delete(c.id); else ui.hiddenCats.add(c.id);
      store.set("hiddenCats", [...ui.hiddenCats]);
      markerKey = "";
      renderCategoryPills();
      render();
    }, ui.hiddenCats.has(c.id) ? "off-cat" : "");
    const sw = document.createElement("span");
    sw.className = "swatch";
    sw.style.background = c.color || "#999";
    b.append(sw, document.createTextNode(c.name));
    box.append(b);
  }
}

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
    renderCategoryPills();
    const st = await (await fetch("api/state")).json();
    ui.frame = st.frame;
    ui.waypoints = st.waypoints;
    render(true);
  } catch (e) {
    $("scene-name").textContent = "GameAtlas";
    $("sub").textContent = "No map pack loaded: " + e.message;
  }
  connect();
}
start();

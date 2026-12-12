// The game list at /: every game this PC serves, the one played now first.
// Opening / goes straight to the game played now, else the one picked last; /?list always shows the list.
"use strict";

const gameUrl = (id) => `/g/${encodeURIComponent(id)}/`;

function openGame(id) {
  lastGame.set(id);
  location.replace(gameUrl(id));
}

function ago(ms) {
  const s = Math.round(ms / 1000);
  if (s < 60) return "just now";
  const m = Math.round(s / 60);
  if (m < 60) return `${m} min ago`;
  const h = Math.round(m / 60);
  if (h < 48) return `${h} h ago`;
  return `${Math.round(h / 24)} days ago`;
}

function render(info) {
  const box = document.getElementById("games-list");
  box.replaceChildren();
  const sub = document.getElementById("games-sub");
  sub.textContent = info.games.length ? "Pick a game" : "No games set up on this PC yet";
  if (!info.games.length) {
    const card = document.createElement("div");
    card.className = "setup-card";
    const title = document.createElement("div");
    title.className = "setup-title";
    title.textContent = "Welcome to GameAtlas";
    const msg = document.createElement("p");
    msg.className = "muted";
    msg.textContent = "Set up your games right in your browser — GameAtlas scans this PC, builds Map Packs from your game files, and saves your config with no terminal needed.";
    const go = document.createElement("a");
    go.className = "chip on";
    go.href = "/setup";
    go.textContent = "Set up games";
    card.append(title, msg, go);
    box.append(card);
    return;
  }
  const last = lastGame.get();
  for (const g of info.games) {
    const row = document.createElement("a");
    row.className = "zone game" + (g.live ? " here" : "");
    row.href = gameUrl(g.id);
    row.addEventListener("click", () => lastGame.set(g.id));
    const what = document.createElement("div");
    what.className = "what";
    what.textContent = g.name;
    const small = document.createElement("div");
    small.className = "counts";
    const bits = [];
    if (g.id === info.now_playing) bits.push("Playing now");
    else if (g.last_live_ms) bits.push("Played " + ago(info.now_ms - g.last_live_ms));
    if (g.id === last) bits.push("last opened here");
    if (!g.has_pack) bits.push("no map pack yet");
    small.textContent = bits.join(" · ");
    what.append(small);
    const go = document.createElement("span");
    go.className = "left";
    go.textContent = g.live ? "▶" : "›";
    row.append(what, go);
    box.append(row);
  }
}

async function start() {
  document.getElementById("add-phone-btn").addEventListener("click", openAddPhone);
  const updateBtn = document.getElementById("update-btn");
  if (updateBtn) {
    updateBtn.addEventListener("click", openUpdateModal);
    initUpdateWatch((u) => {
      if (u && u.has_update && u.latest_version) {
        updateBtn.textContent = `Update v${u.latest_version}`;
        updateBtn.classList.add("on");
      } else {
        updateBtn.textContent = "Updates";
        updateBtn.classList.remove("on");
      }
    });
  }
  let info;
  try {
    info = await (await fetch("/api/games")).json();
  } catch (e) {
    document.getElementById("games-sub").textContent = "Can't reach GameAtlas: " + e.message;
    return;
  }
  if (!new URLSearchParams(location.search).has("list")) {
    const ids = info.games.map((g) => g.id);
    const last = lastGame.get();
    if (info.now_playing) return openGame(info.now_playing);
    if (ids.length === 1) return openGame(ids[0]);
    if (last && ids.includes(last)) return openGame(last);
  }
  render(info);
  // Keep "playing now" fresh while the list is open.
  setInterval(async () => {
    try { render(await (await fetch("/api/games")).json()); } catch { /* offline for a moment */ }
  }, 5000);
}
start();

// Browser-driven Setup page at /setup: auto-detects installed games, builds Map Packs, and saves config.toml.
"use strict";

let pollTimer = null;
const dirtyDrafts = new Map();

function el(tag, cls, text) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
}

function getDraft(g) {
  if (!dirtyDrafts.has(g.id)) {
    dirtyDrafts.set(g.id, {
      game_path: g.game_path || "",
      save_dir: g.save_dir || "",
      telemetry_file: g.telemetry_file || "",
      extra_path: g.extra_path || "",
      art_path: g.art_path || "",
      lang: g.lang || "en",
    });
  }
  return dirtyDrafts.get(g.id);
}

function makeField(labelText, value, hint, onChange) {
  const wrap = el("label", "setup-field");
  wrap.append(el("span", "setup-label", labelText));
  const input = document.createElement("input");
  input.type = "text";
  input.value = value || "";
  input.spellcheck = false;
  input.addEventListener("input", () => onChange(input.value));
  wrap.append(input);
  if (hint) wrap.append(el("small", "muted", hint));
  return wrap;
}

function renderStatusPill(g) {
  if (g.configured && g.has_pack) return el("span", "pill ok", "Ready");
  if (g.detected) return el("span", "pill found", "Found on this PC");
  return el("span", "pill", "Manual path");
}

function renderJobBanner(data) {
  const job = data.job || {};
  const banner = document.getElementById("job-banner");
  const restart = document.getElementById("restart-banner");
  const restartBtn = document.getElementById("restart-btn");
  const restartNote = document.getElementById("restart-note");

  restart.hidden = !job.needs_restart;
  if (data.playing) {
    restartNote.textContent = `${data.playing_name || "A game"} is currently playing — finish playing before restarting.`;
    restartBtn.disabled = true;
  } else {
    restartNote.textContent = "Restart GameAtlas to load your updated games.";
    restartBtn.disabled = job.state === "building";
  }

  if (!job.state || job.state === "idle") {
    banner.hidden = true;
    return;
  }
  banner.hidden = false;
  banner.className = "setup-job " + job.state;
  banner.replaceChildren();
  if (job.state === "building") {
    banner.append(el("strong", "", job.summary || "Building Map Pack…"));
    banner.append(el("div", "muted", "Reading your game files locally — this can take 5–30 seconds."));
  } else if (job.state === "done") {
    banner.append(el("strong", "", job.summary || "Done"));
    if (job.warnings && job.warnings.length) {
      banner.append(el("div", "muted", `Warnings (${job.warnings.length}): ${job.warnings.slice(0, 3).join("; ")}`));
    }
  } else if (job.state === "error") {
    banner.append(el("strong", "", "Setup failed"));
    banner.append(el("div", "setup-err", job.error || "Unknown error"));
  }
}

function renderGames(data) {
  const box = document.getElementById("setup-list");
  const building = data.job && data.job.state === "building";
  const sub = document.getElementById("setup-sub");
  sub.textContent = `Saves config to ${data.config_path}`;
  renderJobBanner(data);

  box.replaceChildren();
  for (const g of data.games) {
    const draft = getDraft(g);
    const card = el("section", "setup-card");
    const head = el("div", "row setup-card-head");
    head.append(el("div", "setup-title", g.name), renderStatusPill(g));
    card.append(head);

    const fields = el("div", "setup-fields");
    fields.append(makeField(g.game_path_label, draft.game_path, g.game_path_hint, (v) => { draft.game_path = v; }));
    if (g.extra_label) {
      fields.append(makeField(g.extra_label, draft.extra_path, g.extra_hint, (v) => { draft.extra_path = v; }));
    }
    if (g.art_label) {
      fields.append(makeField(g.art_label, draft.art_path, "Optional: leave empty for markers on a plain sea.", (v) => { draft.art_path = v; }));
    }
    if (g.save_dir_label) {
      fields.append(makeField(g.save_dir_label, draft.save_dir, "", (v) => { draft.save_dir = v; }));
    }
    if (g.id === "stellar-blade") {
      fields.append(makeField("Marker text language (en, es-MX, ja…)", draft.lang, "", (v) => { draft.lang = v; }));
    }
    card.append(fields);

    const actions = el("div", "popup-row setup-actions");
    const buildBtn = el("button", "chip on", g.has_pack ? "Rebuild Map Pack & Save" : "Build Map Pack & Add");
    buildBtn.type = "button";
    buildBtn.disabled = building;
    buildBtn.addEventListener("click", () => submitBuild(g.id, draft, false));
    actions.append(buildBtn);

    if (g.has_pack) {
      const saveBtn = el("button", "chip", "Save Paths");
      saveBtn.type = "button";
      saveBtn.disabled = building;
      saveBtn.addEventListener("click", () => submitBuild(g.id, draft, true));
      actions.append(saveBtn);
    }
    if (g.configured) {
      const rmBtn = el("button", "chip danger", "Remove");
      rmBtn.type = "button";
      rmBtn.disabled = building;
      rmBtn.addEventListener("click", () => removeGame(g.id));
      actions.append(rmBtn);
    }
    card.append(actions);

    const details = el("details", "setup-details");
    details.append(el("summary", "", "Live position & mod notes"));
    details.append(el("p", "muted", g.mod_note));
    if (g.launch_option) {
      const row = el("div", "setup-copy-row");
      const code = el("code", "setup-code", g.launch_option);
      const copy = el("button", "chip", "Copy");
      copy.type = "button";
      copy.addEventListener("click", async () => {
        try {
          await navigator.clipboard.writeText(g.launch_option);
          copy.textContent = "Copied";
          setTimeout(() => { copy.textContent = "Copy"; }, 1500);
        } catch {
          copy.textContent = "Select & copy";
        }
      });
      row.append(code, copy);
      details.append(row);
    }
    card.append(details);
    box.append(card);
  }
}

async function fetchSetup() {
  const res = await fetch("/api/setup", { cache: "no-store" });
  if (!res.ok) throw new Error(await res.text() || `HTTP ${res.status}`);
  return res.json();
}

async function refresh(resetDrafts) {
  const data = await fetchSetup();
  if (resetDrafts) dirtyDrafts.clear();
  renderGames(data);
  const building = data.job && data.job.state === "building";
  if (building && !pollTimer) {
    pollTimer = setInterval(async () => {
      try {
        const next = await fetchSetup();
        renderGames(next);
        if (!next.job || next.job.state !== "building") {
          clearInterval(pollTimer);
          pollTimer = null;
        }
      } catch {
        // transient
      }
    }, 1500);
  } else if (!building && pollTimer) {
    clearInterval(pollTimer);
    pollTimer = null;
  }
}

async function submitBuild(gameId, draft, saveOnly) {
  try {
    const res = await fetch("/api/setup/build", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        game: gameId,
        game_path: draft.game_path,
        save_dir: draft.save_dir,
        telemetry_file: draft.telemetry_file,
        extra_path: draft.extra_path,
        art_path: draft.art_path,
        lang: draft.lang,
        save_only: saveOnly,
      }),
    });
    if (!res.ok) {
      alert(await res.text() || `HTTP ${res.status}`);
      return;
    }
    await refresh(false);
  } catch (e) {
    alert("Could not start build: " + e.message);
  }
}

async function removeGame(gameId) {
  try {
    const res = await fetch("/api/setup/remove", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ game: gameId }),
    });
    if (!res.ok) {
      alert(await res.text() || `HTTP ${res.status}`);
      return;
    }
    await refresh(true);
  } catch (e) {
    alert("Could not remove game: " + e.message);
  }
}

async function restartServer() {
  const btn = document.getElementById("restart-btn");
  const note = document.getElementById("restart-note");
  btn.disabled = true;
  note.textContent = "Restarting GameAtlas…";
  try {
    const res = await fetch("/api/setup/restart", { method: "POST" });
    if (!res.ok) {
      note.textContent = await res.text() || `HTTP ${res.status}`;
      btn.disabled = false;
      return;
    }
    const deadline = Date.now() + 25000;
    while (Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 800));
      try {
        const g = await fetch("/api/games", { cache: "no-store" });
        if (g.ok) {
          location.href = "/?list";
          return;
        }
      } catch {
        // still restarting
      }
    }
    note.textContent = "Restart timed out — reload this page.";
    btn.disabled = false;
  } catch (e) {
    note.textContent = "Restart failed: " + e.message;
    btn.disabled = false;
  }
}

document.getElementById("add-phone-btn").addEventListener("click", openAddPhone);
document.getElementById("restart-btn").addEventListener("click", restartServer);
refresh(true).catch((e) => {
  document.getElementById("setup-sub").textContent = "Could not load setup: " + e.message;
});

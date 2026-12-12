// "Add a phone": a full-screen QR code of this PC's address, for a phone on the same Wi-Fi.
// Shared by the game list (/) and every game's page (/g/<id>/). No build step: plain browser JavaScript.
"use strict";

/** The game picked last on this device (localStorage, shared by every page of this server). */
const lastGame = {
  get() { try { return JSON.parse(localStorage.getItem("ga.lastGame")); } catch { return null; } },
  set(id) { try { localStorage.setItem("ga.lastGame", JSON.stringify(id)); } catch { /* private mode */ } },
};

async function openAddPhone() {
  let box = document.getElementById("add-phone");
  if (!box) {
    box = document.createElement("section");
    box.id = "add-phone";
    box.setAttribute("aria-label", "Add a phone");
    const title = document.createElement("div");
    title.className = "ap-title";
    title.textContent = "Add a phone";
    const img = document.createElement("img");
    img.alt = "QR code of this PC's address";
    const url = document.createElement("div");
    url.className = "ap-url";
    const hint = document.createElement("p");
    hint.className = "ap-hint";
    hint.textContent = "Scan with the phone's camera. The phone must be on the same Wi-Fi as this PC. "
      + "Then use \"Add to Home Screen\" in the browser's menu to keep it like an app.";
    const close = document.createElement("button");
    close.type = "button";
    close.className = "chip on";
    close.textContent = "Close";
    close.addEventListener("click", closeAddPhone);
    box.append(title, img, url, hint, close);
    document.body.append(box);
    document.addEventListener("keydown", (e) => { if (e.key === "Escape") closeAddPhone(); });
  }
  box.querySelector("img").src = "/qr.svg?" + Date.now();
  box.querySelector(".ap-url").textContent = "…";
  box.hidden = false;
  try {
    const info = await (await fetch("/api/games")).json();
    box.querySelector(".ap-url").textContent = info.url;
  } catch {
    box.querySelector(".ap-url").textContent = location.origin + "/";
  }
}

function closeAddPhone() {
  const box = document.getElementById("add-phone");
  if (box) box.hidden = true;
}

// ---------------------------------------------------------------- updates
let updateCache = null;
const updateListeners = [];

function notifyUpdateListeners(info) {
  updateCache = info;
  for (const fn of updateListeners) {
    try { fn(info); } catch { /* ignore */ }
  }
}

async function fetchUpdateStatus() {
  const res = await fetch("/api/update", { cache: "no-store" });
  if (!res.ok) throw new Error(await res.text() || `HTTP ${res.status}`);
  const info = await res.json();
  notifyUpdateListeners(info);
  return info;
}

let updateRetryScheduled = false;

function initUpdateWatch(onChange) {
  if (typeof onChange === "function") updateListeners.push(onChange);
  if (updateCache) {
    try { onChange(updateCache); } catch { /* ignore */ }
  }
  fetchUpdateStatus().then((info) => {
    if (info && !info.checked_ok && info.enabled && !updateRetryScheduled) {
      updateRetryScheduled = true;
      setTimeout(() => { fetchUpdateStatus().catch(() => { /* offline */ }); }, 15000);
    }
  }).catch(() => { /* offline */ });
}

function renderUpdateModal(box, overrideMsg) {
  const info = updateCache;
  const statusEl = box.querySelector(".up-status");
  const linkEl = box.querySelector(".up-link");
  const warnEl = box.querySelector(".up-warn");
  const applyBtn = box.querySelector(".up-apply");
  const checkBtn = box.querySelector(".up-check");

  linkEl.hidden = true;
  warnEl.hidden = true;
  applyBtn.hidden = true;

  if (!info) {
    statusEl.textContent = overrideMsg || "Checking update status…";
    return;
  }
  const cur = info.current_version ? `v${info.current_version}` : "current";
  if (overrideMsg) {
    statusEl.textContent = overrideMsg;
  } else if (!info.enabled) {
    statusEl.textContent = `Installed ${cur} · auto-update is disabled in config.toml.`;
  } else if (!info.checked_ok) {
    statusEl.textContent = info.error
      ? `Installed ${cur} · ${info.error}`
      : `Installed ${cur} · not checked yet.`;
  } else if (!info.has_update) {
    statusEl.textContent = `Installed ${cur} · up to date.`;
  } else {
    statusEl.textContent = `Update available: v${info.latest_version} (installed ${cur}).`;
  }

  if (info.release_url && info.has_update) {
    linkEl.href = info.release_url;
    linkEl.hidden = false;
  }

  if (info.has_update && info.can_apply) {
    applyBtn.hidden = false;
    applyBtn.textContent = `Update to v${info.latest_version}`;
    if (info.playing) {
      warnEl.textContent = `${info.playing_name || "A game"} is currently playing — finish playing before updating.`;
      warnEl.hidden = false;
      applyBtn.disabled = true;
    } else {
      applyBtn.disabled = false;
    }
  } else if (info.has_update && !info.can_apply) {
    warnEl.textContent = "Self-update is not available for this build; download the release manually.";
    warnEl.hidden = false;
  }
  checkBtn.disabled = !info.enabled;
}

async function openUpdateModal() {
  let box = document.getElementById("update-modal");
  if (!box) {
    box = document.createElement("section");
    box.id = "update-modal";
    box.setAttribute("aria-label", "GameAtlas Updates");
    const card = document.createElement("div");
    card.className = "up-card";
    const title = document.createElement("div");
    title.className = "zones-title";
    title.textContent = "GameAtlas Updates";
    const statusEl = document.createElement("p");
    statusEl.className = "up-status muted";
    const linkEl = document.createElement("a");
    linkEl.className = "up-link";
    linkEl.target = "_blank";
    linkEl.rel = "noopener";
    linkEl.textContent = "Release notes";
    linkEl.hidden = true;
    const warnEl = document.createElement("p");
    warnEl.className = "up-warn";
    warnEl.hidden = true;
    const row = document.createElement("div");
    row.className = "popup-row";
    const checkBtn = document.createElement("button");
    checkBtn.type = "button";
    checkBtn.className = "chip up-check";
    checkBtn.textContent = "Check now";
    const applyBtn = document.createElement("button");
    applyBtn.type = "button";
    applyBtn.className = "chip on up-apply";
    applyBtn.hidden = true;
    const closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "chip";
    closeBtn.textContent = "Close";
    closeBtn.addEventListener("click", closeUpdateModal);

    checkBtn.addEventListener("click", async () => {
      checkBtn.disabled = true;
      applyBtn.disabled = true;
      renderUpdateModal(box, "Checking GitHub Releases…");
      try {
        const res = await fetch("/api/update/check", { method: "POST" });
        if (!res.ok) throw new Error(await res.text() || `HTTP ${res.status}`);
        notifyUpdateListeners(await res.json());
        renderUpdateModal(box);
      } catch (e) {
        renderUpdateModal(box, "Check failed: " + e.message);
      } finally {
        renderUpdateModal(box);
      }
    });

    applyBtn.addEventListener("click", async () => {
      checkBtn.disabled = true;
      applyBtn.disabled = true;
      closeBtn.disabled = true;
      renderUpdateModal(box, "Downloading & verifying update…");
      try {
        const res = await fetch("/api/update/apply", { method: "POST" });
        if (!res.ok) throw new Error(await res.text() || `HTTP ${res.status}`);
        const target = (await res.json()).version;
        renderUpdateModal(box, "Restarting GameAtlas…");
        const deadline = Date.now() + 30000;
        while (Date.now() < deadline) {
          await new Promise((r) => setTimeout(r, 1000));
          try {
            const st = await fetchUpdateStatus();
            if (target ? st.current_version === target : st.state === "idle") {
              location.reload();
              return;
            }
          } catch {
            // Still restarting
          }
        }
        renderUpdateModal(box, "Restart timed out — reload the page in a moment.");
      } catch (e) {
        renderUpdateModal(box, "Update failed: " + e.message);
      } finally {
        checkBtn.disabled = false;
        closeBtn.disabled = false;
      }
    });

    row.append(applyBtn, checkBtn, closeBtn);
    card.append(title, statusEl, linkEl, warnEl, row);
    box.append(card);
    document.body.append(box);
    box.addEventListener("click", (e) => { if (e.target === box) closeUpdateModal(); });
    document.addEventListener("keydown", (e) => { if (e.key === "Escape") closeUpdateModal(); });
  }
  box.hidden = false;
  renderUpdateModal(box);
  fetchUpdateStatus().then(() => renderUpdateModal(box)).catch((e) => renderUpdateModal(box, "Can't load status: " + e.message));
}

function closeUpdateModal() {
  const box = document.getElementById("update-modal");
  if (box) box.hidden = true;
}

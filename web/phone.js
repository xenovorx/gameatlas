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

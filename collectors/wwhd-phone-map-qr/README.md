# Phone Map QR (The Wind Waker HD)

A guest mod for the Wind Waker HD recomp port (mod id `wwhd-phone-map`, so it replaces an installed v0.2.0 in place).

- **Live snapshot:** about once a second it writes `Data/wwhd-phone-map/live.bin` in the port's Mod Manager folder
  (Link's stage, room, x/y/z, yaw, the active Quest Log, the save data as it is in memory, the current stage's live
  chest bits; layout at the top of `src/mod.c`). GameAtlas's `WwhdCollector` reads it.
- **QR in the Start menu:** it draws the picture `url.txt` names (bottom-right, "Phone map"), reading `url.txt` every
  ~5 s. GameAtlas writes both at start (a `wwhd` game in `config.toml`), so the QR opens GameAtlas (port 8791). Option "Show the QR
  code in the Start menu".

Build (needs `clang` + `ld.lld` and the port's `sdk/`): `make validate`; install into a portable port: `make install`
(`WWHD_DIR=<port folder>` if it isn't `~/Games/Ports/TheLegendOfZeldaTheWindWakerHD-ZeldaWWHDRecomp`).

v0.3.0 (GameAtlas) changes no code from v0.2.0 (wwhd-phone-map): only the server that writes `url.txt`.

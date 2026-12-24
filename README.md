# ⚡ TurboRAM Cache

**Use your extra RAM as a cache so your hard-drive files open faster.**
A free, open-source, PrimoCache-inspired file-level RAM cache for Windows,
built with **Rust + Tauri 2**. Small (~5 MB installer), fast, and pretty —
deep-orange modern UI with a 3D icon.

![Platform](https://img.shields.io/badge/platform-Windows-blue)
![Rust](https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%202-orange)
![License](https://img.shields.io/badge/license-MIT-green)

## ✨ Features

- **Smart RAM cache** — pick HDD folders (games, software, projects); the app
  scores files by frequency + recency and keeps the best ones warm in RAM,
  refreshing automatically so they open much faster next time.
- **Adaptive size** — cache budget shrinks when RAM is under pressure and
  grows when there is spare memory. Your other apps always come first.
- **🚀 RAM Boost** — one click asks other apps to release RAM they are not
  actively using (working-set trim). System processes are never touched.
- **🤖 Auto RAM Boost** — boost automatically when RAM usage crosses your
  threshold, or on a timer.
- **🎮 Game Mode** — detects popular games (GTA V, Valorant, CS2, PUBG, Dota 2,
  Fortnite, Minecraft, …) and auto-boosts + caches when they start.
- **✨ One-click Optimize** — RAM Boost + temp cleanup + cache refresh together.
- **Live dashboard** — RAM graph, Windows cached (standby) RAM, top cached
  files, cache speed, and a built-in benchmark.
- **Profiles** — Balanced / Game / Study / Office presets.
- **Drag & drop folders**, system tray, autostart, Bangla/English toggle.
- **Proper installers** — `.msi` and NSIS `.exe`, built by GitHub Actions.

## 📥 Download

Grab the latest installer from the
[Releases page](https://github.com/thisishpprinter-ux/turboram-cache/releases),
or download the `TurboRAMCache-installers` artifact from the latest
[Actions build](https://github.com/thisishpprinter-ux/turboram-cache/actions).

> The installer is not code-signed yet, so Windows SmartScreen may show a
> warning. Click **More info → Run anyway**.

## 🧠 How it works

TurboRAM Cache reads your most-used files sequentially (HDD-friendly) so
Windows keeps them in its standby cache in RAM. Next time you open them,
they come from RAM instead of the spinning disk. Because it uses the
standby cache, Task Manager's "In use" number does not grow — check the
**Cached** value under Performance → Memory, or the app's own
*Windows Cached RAM* card.

### Honest limitations

- This is a **file-level** cache, not a kernel/driver-level block cache like
  PrimoCache. It cannot cache a whole drive transparently or do defer-write.
- First opens are not accelerated; repeat opens are.
- It will not fix a failing SSD/HDD.

## 🛠️ Build from source

Windows is required for the MSI (WiX). CI builds it for you on every push.
Locally on Windows:

```powershell
npm install -g @tauri-apps/cli@^2
cd src-tauri
tauri build
```

Run the engine tests anywhere:

```powershell
cargo test --manifest-path crates/cache-engine/Cargo.toml
```

## 📁 Project structure

- `crates/cache-engine` — pure Rust engine (scoring, selection, warming,
  benchmark) with unit tests. No GUI dependencies.
- `src-tauri` — Tauri 2 app: commands, tray, settings, autostart, monitor.
- `ui` — dashboard frontend (HTML/CSS/JS, no build step).
- `tools/make_icons.py` — generates the 3D icon set (pure stdlib Python).

## 📄 License

[MIT](LICENSE) — free to use, modify, and share.

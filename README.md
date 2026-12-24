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

## 🧠 How it works (in simple words)

Think of your hard disk (HDD) as a big, slow store room, and your RAM as a
small, super-fast table next to you.

1. **You choose folders** — for example your game folder or your study files.
2. **The app learns** — it checks which files you open again and again.
   Files you use often get a higher score. Old, unused files get a low score.
3. **It keeps the best files on the table (RAM)** — the app reads those files
   once, in a smooth order that is gentle on your hard disk. Windows then
   keeps them in RAM, ready to use.
4. **Next time is fast** — when you open the same file or game again, Windows
   gives it from RAM, not from the slow disk. So it opens much faster.
5. **It refreshes by itself** — every few minutes the app re-checks and keeps
   the cache fresh. If your RAM gets busy with other apps, the cache
   automatically becomes smaller. Your other apps always come first.
6. **RAM Boost cleans up** — when you press the boost button, the app asks
   other programs to let go of RAM they are not really using. Nothing is
   closed or deleted; Windows can give the RAM back any time.

> **Why does Task Manager not show more RAM usage?**
> Because the cached files live in Windows' *standby cache*. That memory is
> counted as "Available", not "In use" — Windows can free it instantly if
> another app needs it. To see it, open Task Manager → Performance → Memory
> and look at the **Cached** number, or check the *Windows Cached RAM* card
> inside TurboRAM Cache.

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

## 👤 Author

Made by **Antim Rudra Ame** 🇧🇩
Built together with **Muse** (Meta's personal AI agent) — idea, design,
Rust/Tauri code, and releases were created in pair-programming sessions.

## 📄 License

[MIT](LICENSE) — free to use, modify, and share.

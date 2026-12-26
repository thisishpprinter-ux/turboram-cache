# ⚡ TurboRAM Cache

**Use your extra RAM as a cache so your hard-drive files open faster.**
TurboRAM Cache is free, open-source **RAM cache software for Windows 10/11** —
a simple **free PrimoCache alternative** that can **cache files in RAM** to
**make an HDD faster with RAM**: games, software and project folders on a slow
hard drive open much faster on repeat opens. Built with **Rust + Tauri 2** by
**Antim Rudra Ame** (Bangladesh). Small MSI installer, clean Windows 11 style
interface, honest measured numbers.

🌐 **Website:** https://thisishpprinter-ux.github.io/turboram-cache/
⬇️ **Download:** https://github.com/thisishpprinter-ux/turboram-cache/releases/latest

![Platform](https://img.shields.io/badge/platform-Windows-blue)
![Rust](https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%202-orange)
![License](https://img.shields.io/badge/license-MIT-green)

## Features (v0.7.1)

- **Smart Drive** — add a whole HDD (for example H:). The app indexes
  file names and sizes only (it never reads the whole drive), learns
  which files you really open, and keeps those in RAM. A whole drive
  does not fit in RAM, and a file that is not in RAM yet still opens
  at HDD speed — the app says so plainly.
- **Smart | Manual** — Smart chooses files, loads when the PC is idle,
  pauses loading while the HDD is busy, and skips SSD drives by
  default. Manual lets you choose drives/folders and press Start.
  One status line always says what it is doing and why.
- **Learning (ETW)** — with administrator rights, the app listens to
  Windows file-open events (Microsoft-Windows-Kernel-File) and saves
  usage history locally, forgetting files not opened for 90 days.
  Without admin it shows "Learning off (needs admin)" and offers
  "Restart as administrator" — it never fails silently and never
  elevates itself. At boot, learning needs admin again.
- **Always keep / Never cache** — files, folders, or types like
  `.pdf` / `.mkv`. Never-cache always wins.
- **Most used** — Monitor lists files with the reason each is in RAM:
  always-keep, opened N times, or manual choice.
- **Pause** — releases RAM and file handles at once; Resume reloads.
  **Release all** before updating an app whose files are in RAM.
- **Pinned RAM cache** — files are memory-mapped read-only, faulted
  into RAM, and VirtualLock-ed when Windows allows it; otherwise the
  app falls back to standby warming and says so. No fake numbers.
- **Safe budget** — never exceeds your RAM slider (suggested value:
  25% of RAM), always leaves free RAM for Windows, releases pins
  under memory pressure, and RAM Boost never trims visible apps or
  their child processes.
- **Three simple pages** — Home (Smart|Manual, round RAM meter,
  drive cards), Monitor (live CPU/RAM/disk graphs incl. disk active %,
  most used, skipped, activity), Settings (RAM slider, rules, glass
  effect, learning status, Copy report, update check).
- **Tray panel** — RAM, pinned size, ON/OFF, Pause, RAM Boost, Open.
- **Honest speed test** — unbuffered disk read vs RAM read, measured.
- **MSI installer only** — one `.msi`, built by GitHub Actions.
- **Logo** — the owner's chosen mark: a hard drive with a golden lightning
  bolt on deep red/orange. The app theme follows it in deeper,
  eye-friendly burgundy and gold shades.
- **Liquid glass UI (v0.7.1)** — frosted translucent panels over an
  aurora background, specular edges, springy hover, and a slider for
  glass intensity. Smart and Manual now look and behave differently:
  Smart shows learning chips and Smart insights (files learned, opens
  remembered); Manual shows a RAM slider and explicit Start/Stop.
  Monitor graphs (CPU, RAM, disk read/write, disk active %) are back
  and fixed. Settings gained an About & Help section.

## 📥 Download

Grab the latest `.msi` installer from the
[Releases page](https://github.com/thisishpprinter-ux/turboram-cache/releases),
or download the `TurboRAMCache-installers` artifact from the latest
[Actions build](https://github.com/thisishpprinter-ux/turboram-cache/actions).

> The installer is not code-signed yet, so Windows SmartScreen may show a
> warning. Click **More info → Run anyway**.

## 🧠 How it works (in simple words)

Think of your hard disk (HDD) as a big, slow store room, and your RAM as a
small, super-fast table next to you.

1. **You add a drive or folder** — for example your HDD `H:` with
   200-400 GB of files.
2. **The app indexes names and sizes only** — it does not read the
   whole drive. System folders (Windows, Program Files,
   System Volume Information, $Recycle.Bin, pagefile) are skipped.
3. **It learns** — as administrator it sees which files you open
   (ETW). Frequently and recently opened small HDD files score best.
4. **It keeps the best files on the table (RAM)** within your limit,
   loading gently when the PC is idle and pausing while the HDD is busy.
5. **Next time is fast** — files in RAM open from RAM. Files not in
   RAM still open at HDD speed until they are learned and loaded.
6. **It refreshes by itself** — it re-checks and keeps
   the cache fresh. If your RAM gets busy with other apps, the cache
   automatically becomes smaller. Your other apps always come first.
6. **You stay in control** — Stop or Release all frees the RAM at once,
   even while files are still loading.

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
- **VirtualLock is limited by Windows.** Locked pages are limited to about
  the process minimum working set; raising it needs the
  "Increase a process working set" privilege (SeIncreaseWorkingSetPrivilege).
  Without it,
  only part of the cache can be locked — the UI shows the real locked size
  and the fallback mode.
- **Pinned (mapped) files can block updates.** While a file is mapped,
  some updaters cannot truncate or replace it. Press **Release all**
  before updating a game/software, then start the cache again. Folder
  watching also reloads changed files automatically.
- The benchmark's disk number uses `FILE_FLAG_NO_BUFFERING`; on an SSD or
  with files already in standby it may still look fast.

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

# TurboRAM Cache

PrimoCache-style file-level RAM cache for Windows, built with Rust + Tauri 2.
Select HDD folders; the app learns which files you use most, keeps them warm
in RAM, and refreshes them automatically so they open faster next time.

## Structure
- `crates/cache-engine` — pure Rust engine (scoring, selection, warming,
  benchmark) with unit tests. No GUI dependencies.
- `src-tauri` — Tauri 2 app: commands, tray, settings, autostart.
- `ui` — dashboard frontend (HTML/CSS/JS, no build step).

## Build
Windows only for the MSI (WiX). CI does it for you:
push to `main` and download the `TurboRAMCache-installers` artifact
from the GitHub Actions run. Locally on Windows:

```powershell
npm install -g @tauri-apps/cli@^2
cd src-tauri
tauri build
```

## Test
```powershell
cargo test --manifest-path crates/cache-engine/Cargo.toml
```

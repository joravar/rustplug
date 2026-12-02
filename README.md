# RustPlug

A 100% pure-Rust codeplug studio for the **Radtel RT-950 Pro** running open-source **Ferrite** firmware, built with `egui` / `eframe` for both **desktop browsers (WebAssembly)** and **native desktop**.

## Features

- **Zero JS / TS / Node / Tauri:** Single Cargo workspace compiling to native desktop (`cargo run -p rustplug`) and Chrome/Edge WebAssembly (`trunk serve`).
- **Real Hardware Transports (`crates/link-io`):**
  - Browser **Web Serial** (`navigator.serial`) & **Web Bluetooth** (`navigator.bluetooth`, FFE0/FFE1 + FF31 unlock) via pure-Rust `wasm-bindgen`.
  - Native USB-serial (`serialport`, zero `libudev` needed) & optional native Bluetooth (`btleplug`, `--features native-ble`).
  - Built-in **Demo Radio** running Ferrite's real radio-side store & validator offline.
  - **Safety-first writes:** Mandatory fresh pre-write backup, dry-run review through Ferrite's real radio validator, batched `WRITE_MANY` inside `BEGIN`..`END` (always sending `END`), readback verification, and one-click Rollback.
- **4,000-Channel Codeplug Studio (`crates/app`):**
  - O(1) virtualized `egui_extras::TableBuilder` channel table with collapsible empty-slot gap rows, multi-row Shift+Click selection, bulk editing, `core::arrange` reordering/renumbering, full channel inspector, and 100-step Undo/Redo (`Ctrl+Z` / `Ctrl+Shift+Z`).
  - Dedicated **Zones** (256-ch cap progress, reorder, priority slots), **Range Presets** (with skip lists), and **Radio Settings** (3-way-merged writes) editors.
  - **CHIRP CSV** import (New Zone / Merge / Replace) & export via `rfd`, plus auto-saved local drafts via `eframe::Storage`.
- **Regional RF Codeplug Linter (`crates/lint`):**
  - ITU Region 1 / 2 / 3 band-plan checks, Airband/NOAA/FM-Broadcast TX guardrails, Airband AM mode check, repeater missing-tone & unusual-offset warnings, exact RF duplicates, name normalization, zone capacity, and orphan priority/home checks—with inline channel badges and one-click undoable fixes (*Fix All Safe* & per-issue *Fix*).
- **`.ferrite` v2 Archives, Diff/Merge & Modular Zone Packs (`crates/codeplug`):**
  - Full `.ferrite` v2 zip read/write 100% compatible with upstream Ferrite Console (preserving extra parts losslessly).
  - Side-by-side **Diff & Selective Merge** supporting both **Slot #** and **Semantic RF** matching (*Keep* / *Take* / *Append to free slots*).
  - Reusable **Modular Zone Packs** persisted locally and shareable as `.rustplug-pack.json`.

## Quick Start

```bash
# 1. Clone pinned upstream Ferrite crates
git clone https://github.com/FerriteFW/console.git upstream/console && git -C upstream/console checkout 2b563d74b82698a1101b8b0e8395a1ef3d7e0d4d
git clone https://github.com/FerriteFW/ferrite.git upstream/ferrite && git -C upstream/ferrite checkout dbc9bf3fec558ae063e39d1d20d9a20b2167efce

# 2. Run all unit tests
cargo test

# 3. Run native desktop app (Cable + Demo; add --features native-ble for native Bluetooth)
cargo run -p rustplug

# 4. Or on Windows (MinGW / native GPU + COM + BLE helper)
run-windows.cmd --build

# 5. Run in Chrome / Edge (Web Serial + Web Bluetooth + Demo)
trunk serve
```

## Licence & Attribution

Licensed under **PolyForm Noncommercial 1.0.0** ([LICENSE.md](LICENSE.md)).
Reuses unmodified protocol and radio-side validation crates from [FerriteFW](https://github.com/FerriteFW/ferrite) (copyright 2026 Alex Harvey). RustPlug is an independent noncommercial project and is not affiliated with or endorsed by FerriteFW.

<p align="center">
  <img src="docs/app_icon.png" width="96" alt="key_bat icon" />
</p>

<h1 align="center">key_bat</h1>

<p align="center">
  Ultra-lightweight native <strong>Windows 11</strong> taskbar battery &amp; mouse profile monitor written in <strong>Rust</strong>.<br/>
  Zero Electron · Zero WebView · Zero Python · Safe to run continuously while gaming.<br/>
  <sub>Personal vibe-coded project built around my own desk setup — shared as-is in case it's useful.</sub>
</p>

<p align="center">
  <img src="docs/taskbar_preview.png" alt="key_bat taskbar strip preview" />
</p>

---

## Features

- **Keychron G6 HE** (`2.4 GHz` · `USB` · `Bluetooth LE`)
  - Live battery %, charging/full detection (`CHG` / `FULL` emerald pill instead of misleading charging %), and link status
  - **Instant event-driven** active mouse profile icon (zero polling) rendered directly next to the mouse silhouette with no circle background (`Profile 1`–`4` by default; customizable names & hex colors via optional `config.ini`):
    - **Index `0x00`** (`#984DFF` aperture) · **Index `0x01`** (`#F54242` pistol) · **Index `0x02`** (`#FFD12E` pistol) · **Index `0x03`** (`#0D99FF` sword)
  - Seamlessly switches across **USB (`3434:D09D`) → 2.4 GHz (`3434:D05A`) → Bluetooth LE** with zero duplicate icons
- **Keychron K8 Max** (`USB` · `2.4 GHz` · `Bluetooth LE`)
  - Live battery %, voltage (`mV`), transport, and charging state (`CHG` / `FULL` pill) via custom QMK `KC_GET_BATTERY` (`0xA4`) over `3434:0A80` / `3434:D030` (with fallback discovery for other patched Keychron `0x3434` `0xFF60` boards) and automatic Bluetooth LE fallback
- **Connected Bluetooth Devices** (audio, controllers, keyboards, mice)
  - Unified Windows SetupAPI PnP reader grouped by `ContainerId`, gated on `{83da6326-97a6-4088-9453-a1923f573b29}[15] == true` so offline paired devices never show stale cached percentages
  - Distinct vector silhouettes for **Earbuds**, **Headphones**, **Gamepad**, **Keyboard**, **Mouse**, and generic Bluetooth
- **Native Windows 11 Taskbar Widget**
  - Parented inside `Shell_TrayWnd` (`WS_CHILD` + `UpdateLayeredWindow`) with anti-aliased `tiny-skia` vectors and Windows' native `Segoe UI Semibold` font (drops the 974 KB TTF buffer right after caching digits)
  - Shows **only connected devices** and auto-hides when none are connected or during D3D fullscreen games / presentation mode
  - Stays visible when opening the Start Menu or taskbar flyouts
  - Right-click or left-click menu (opens above the taskbar, updates open profile row live via `ModifyMenuW`): status summary, **Refresh Now**, **Battery History…**, **Open Keychron Launcher**, **Check for Updates**, **Show Taskbar Widget**, **Start with Windows** (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, zero UAC), **Exit**
  - **Low-battery Windows notifications** (default `20%`, once per discharge cycle, configurable or disabled via `config.ini`, suppressed during fullscreen games)
- **Battery History**
  - Append-only CSV at `%LOCALAPPDATA%\KeyBatMonitor\history.csv` (10-minute batched flush, `±1%` / 5-min deadband, 30-min awake heartbeat, 3-sample median smoothing for K8 Max RGB-load sag, auto-pruned at `> 64 KB` to last 30 days / 2000 rows)
  - On-demand native chart window (**`24 Hours` / `7 Days` / `30 Days`**, red-tinted **`Clear Log` → `Undo Clear`**, **`Open CSV`** on far right, `Esc` to close; no background window or rendering while closed)
  - Clearing saves a temporary disk backup (`history.backup.csv`) tagged with the current Windows boot session — **`Undo Clear`** restores and merges any new rows until reboot/restart, then auto-deletes it (0 extra RAM)
  - **Per-profile colored curve segments** on G6 HE, **`2.4G` / `BT` / `USB` span pills**, **shutdown/sleep gap breaks** with `"Asleep / Off"` label, **`Full <age> ago`** header stat, **accurate session drain rates** (`%/h` and estimated hours left), and **hover crosshair tooltips** (exact `%` / `CHG` / `FULL`, transport, `mV`, profile, **local clock timestamp**, and relative age)

<p align="center">
  <img src="docs/history_preview.png" alt="key_bat Battery History window preview" />
</p>

---

## Measured Footprint (Windows 11, 125% DPI)

| Metric | Measured Value |
|---|---|
| Release binary (w/ embedded multi-res `.ico`) | `~1.02 MB` (`1,066,496 B`, `v0.2.0`) |
| Private RAM (cold / after opening History) | `3.70 MB` / `6.51 MB` (plateaued, `0.00 MB` drift) |
| Idle CPU (11 s sample across 10 s poll) | `0.00%` (`CpuDelta = 0.0000 s`) |
| Handle leak check (21 s, 2 poll cycles) | `227 → 227` (`0` leaked) |
| Warm strip render (`tiny-skia`) | `~0.70 ms` |
| HID enumeration (`SetupDi`, skipped when healthy) | `~5.27 ms` |
| Bluetooth PnP scan (event-driven or 30 s) | `~3.25 ms` |

---

## Verified Protocols

Full notes and live capture history are in [`docs/PROJECT_LOG.md`](docs/PROJECT_LOG.md).

| Device | Interface | Protocol |
|---|---|---|
| **Keychron G6 HE** (`3434:D05A` `MI_01` / `3434:D09D` `MI_02`) | `0xFFC1:0x0001` (64 B numbered) | `0xB5 0x03 → B6 03` (`[7]` = link `1`/`0`) · `0xB3 0x06 → B4 06` (`[2]` = profile, `[20]&0x7F` = %, `[20]&0x80` = USB/charging) · unsolicited `0xB6 0xE5` (`[2]` = profile index `0x00`–`0x03`) |
| **Keychron K8 Max** (`3434:0A80` `MI_01` / `3434:D030` `MI_03`) | `0xFF60:0x0061` (33 B: `0x00` + 32 B) | `0x00 0xA4 → 00 A4 pct mV_lo mV_hi charging transport model_id` (`charging`: `0` none, `1` charging, `2` full; `transport`: `1` USB, `2` BT, `4` 2.4 GHz) |
| **Bluetooth (Classic + BLE)** | Win32 SetupAPI PnP | Grouped by `DEVPKEY_Device_ContainerId`, connected check `{83da6326-97a6-4088-9453-a1923f573b29}[15]`, battery `{104ea319-6ee2-4701-bd47-8ddbf425bbe5}[2]` |

---

## K8 Max QMK Firmware Patch (Optional — Required for 2.4 GHz / USB Battery)

Stock K8 Max firmware responds with `00 FF` (unhandled) to `0xA4`. This repo includes [`k8_max_battery.patch`](k8_max_battery.patch) (from [`krisgfx9/Wireless-Device-Battery-Monitor`](https://github.com/krisgfx9/Wireless-Device-Battery-Monitor)), targeting **`Keychron/qmk_firmware` branch `2025q3`**.

1. **Back up** your K8 Max keymap `.json` in Keychron Launcher first (and download Keychron's official ANSI RGB `.bin` for rollback).
2. In **QMK MSYS**:
   ```bash
   git clone --depth 1 -b 2025q3 https://github.com/Keychron/qmk_firmware.git ~/qmk_keychron
   cd ~/qmk_keychron
   git submodule update --init --recursive
   git apply --check /path/to/k8_max_battery.patch
   git apply /path/to/k8_max_battery.patch
   qmk compile -kb keychron/k8_max/ansi/rgb -km keychron
   ```
   *(Use keymap **`keychron`**, which has `VIA_ENABLE = yes` to keep Keychron Launcher working. Confirm the output file matches your exact layout — e.g. `keychron_k8_max_ansi_rgb_keychron.bin`.)*
3. **Flash via QMK Toolbox:** switch to **Cable**, unplug USB, remove the **Spacebar** keycap, hold the physical **Reset button** while plugging USB back in (`0483:DF11` STM32 DFU), open the `.bin` (ignore the AVR-only MCU dropdown), and click **Flash**.
4. **Official updates:** Keychron Launcher updates still work, and will overwrite custom firmware until re-patched and re-flashed.

> **Note on `VIA_INSECURE` compiler notice:** This comes from Keychron's own `keyboards/keychron/common/keychron_common.mk` (enables the live Key Test matrix in Launcher), not from `k8_max_battery.patch`.

---

## Download or Build, Test & Diagnostics

### Prebuilt Binary (No Toolchain Needed)
Download `key_bat.exe` (and `key_bat.exe.sha256`) from [GitHub Releases](https://github.com/DrDoooooom/key_bat/releases/latest) — built automatically via [`.github/workflows/build.yml`](.github/workflows/build.yml) on `windows-latest`.

### Build From Source
Requires Rust (`stable-x86_64-pc-windows-msvc`) and Visual Studio 2022 Build Tools (C++ workload + Windows SDK for `link.exe` / `rc.exe`).

```powershell
# Build stripped release executable (embeds assets/key_bat.ico via build.rs)
cargo build --release

# Run unit tests (Keychron parsers, config.ini, median3, deadband, hover hit-testing, backup merge)
cargo test
```

### CLI Utility Flags
- `key_bat.exe --dump <out.txt>` — query live devices once and write snapshot
- `key_bat.exe --bench <out.txt>` — micro-benchmark HID enum, BT scan, cold/warm render, and CSV size
- `key_bat.exe --preview-all <out.png>` — render demo taskbar strip (normal + `CHG` / `FULL`)
- `key_bat.exe --preview-history <out.png>` — render demo Battery History chart
- `key_bat.exe --gen-ico <out.ico>` — regenerate multi-resolution `assets/key_bat.ico`
- `key_bat.exe --gen-ico-png <out.png>` — render 256×256 PNG of the app icon

### Read-Only Hardware Probe (`probe/`)
```powershell
cargo run --manifest-path probe\Cargo.toml --release -- --all
```

---

## Configuration (`config.ini` — Optional)

No config file is required. To customize G6 HE profile names/colors or override Keychron Launcher detection (zero extra dependencies), copy [`config.example.ini`](config.example.ini) to `%LOCALAPPDATA%\KeyBatMonitor\config.ini`:

```ini
# Override Start Menu shortcut auto-detection (path to .lnk/.exe or URL)
# launcher = https://launcher.keychron.com/

# Low-battery balloon alert threshold (1-50, or 0/off to disable; default: 20)
# low_battery_warn = 20

# Hide specific Bluetooth devices by case-insensitive substring (comma-separated)
# ignore_bt = Xbox Controller, Soundbar

# Reorder taskbar strip slots (kb, mouse, bt)
# order = kb, mouse, bt

# Customize G6 HE profile names and hex colors (raw HID index -> Name|#RRGGBB)
profile_0 = DDM|#984DFF
profile_1 = Hero Shooters|#F54242
profile_2 = Tac Shooters|#FFD12E
profile_3 = Melee/Souls Like|#0D99FF
```

Keychron Launcher is auto-detected from any Start Menu `*Keychron*Launcher*.lnk` shortcut (falling back to `https://launcher.keychron.com/`).

---

## Known Limitations

- **Charging `%`:** K8 Max has no fuel-gauge IC (`FULL_VOLTAGE_VALUE = 4100 mV`), so USB charging voltage immediately reads `100%`. `key_bat` intentionally displays **`CHG`** / **`FULL`** instead while charging and avoids logging inflated charging spikes.
- **G6 HE Swappable Battery USB charging:** Wired mode sets firmware bit `0x80` (`CHG`), though Keychron's public docs do not explicitly confirm whether USB-C charges an installed cell in the swappable variant (the TurboLink 8K dock charges spare cells).
- **Generic QMK keyboard fallback:** Non-K8 Max `0x3434` keyboards on `0xFF60:0x0061` are discovered automatically, provided their firmware responds to `KC_GET_BATTERY` (`0xA4`).
- **Software profile switching:** Not implemented yet (read/event-driven only; set-profile write opcode not captured).

---

## Credits

- [`krisgfx9/Wireless-Device-Battery-Monitor`](https://github.com/krisgfx9/Wireless-Device-Battery-Monitor) — `k8_max_battery.patch` (`KC_GET_BATTERY` `0xA4` protocol)
- [Keychron QMK Firmware](https://github.com/Keychron/qmk_firmware) (`2025q3`)
- [`windows-sys`](https://crates.io/crates/windows-sys), [`tiny-skia`](https://crates.io/crates/tiny-skia), [`fontdue`](https://crates.io/crates/fontdue)

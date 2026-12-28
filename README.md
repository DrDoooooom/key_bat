# key_bat

Ultra-lightweight native Windows 11 taskbar battery & mouse profile monitor written in **Rust** (`windows-sys`, `tiny-skia`, `fontdue`).

No Electron, WebView, Python, or background browser runtime — measured at **~4.4 MB private RAM** (`~12.5 MB` working set) and **0% idle CPU**.

## Features
- **Keychron G6 HE** (`3434:D05A` 2.4 GHz · `3434:D09D` USB · BLE fallback)
  - Live battery % & charging state (`0xB3 0x06` → `0xB4 0x06`, `data[20] & 0x7F` / `0x80`)
  - Receiver link detection (`0xB5 0x03` → `0xB6 0x03`, `data[7]`)
  - **Event-driven** mouse profile updates via unsolicited `0xB6 0xE5` (`data[2]`):
    - `0x00` → **DDM** (`#984DFF` aperture)
    - `0x02` → **Tac Shooters** (`#FFD12E` pistol)
    - `0x01` → **Hero Shooters** (`#F54242` pistol)
    - `0x03` → **Melee/Souls Like** (`#0D99FF` sword)
- **Keychron K8 Max** (`3434:0A80` USB · `3434:D030` 2.4 GHz · BLE fallback)
  - Live battery %, voltage (`mV`), charging state, and transport via `KC_GET_BATTERY` (`0xA4`) with `k8_max_battery.patch` applied to Keychron QMK (`2025q3`, target `keychron/k8_max/ansi/rgb`, keymap `keychron`)
- **Connected Bluetooth Devices** (audio, controllers, keyboards, mice)
  - Unified SetupAPI PnP reader grouped by `ContainerId`, gated on `{83da6326-97a6-4088-9453-a1923f573b29}[15] == true`, reading `{104ea319-6ee2-4701-bd47-8ddbf425bbe5}[2]`
  - Distinct anti-aliased vector silhouettes for **Earbuds**, **Headphones**, **Gamepad**, **Keyboard**, **Mouse**, and generic Bluetooth
- **Taskbar Widget**
  - Parented inside `Shell_TrayWnd` (`WS_CHILD`) with per-pixel alpha (`UpdateLayeredWindow`) and Windows' native `Segoe UI Semibold` font (drops font buffer after caching digits to keep RAM low)
  - Auto-hides for D3D fullscreen games / presentation mode; stays visible on Start Menu & taskbar flyouts
  - Right-click or left-click menu: live status summary, **Refresh Now**, **Battery History…**, **Open Keychron Launcher**, **Show Taskbar Widget**, **Start with Windows** (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), **Exit**
- **Battery History**
  - Append-only CSV at `%LOCALAPPDATA%\KeyBatMonitor\history.csv` (written only when `%`, charging, transport, or profile changes)
  - On-demand native chart window (`24 Hours` / `7 Days`, **Open CSV**, **Clear History**) with **per-profile colored segments** on the G6 HE graph

## Build
```powershell
cargo build --release
```
Executable: `target\release\key_bat.exe`

### Utility Flags
- `key_bat.exe --dump <file.txt>` — query live devices once and write snapshot
- `key_bat.exe --preview-all <file.png>` — render demo taskbar strip
- `key_bat.exe --preview-history <file.png>` — render demo Battery History chart

## Hardware Probe (`probe/`)
Minimal read-only Win32 HID + Bluetooth PnP diagnostic tool used to verify report IDs and byte offsets:
```powershell
cargo run --manifest-path probe\Cargo.toml --release -- --all
```

## Firmware Patch
`k8_max_battery.patch` (from [krisgfx9/Wireless-Device-Battery-Monitor](https://github.com/krisgfx9/Wireless-Device-Battery-Monitor)) adds `KC_GET_BATTERY` (`0xA4`) to Keychron's QMK `2025q3` branch for 2.4 GHz & USB battery reporting. Official Keychron Launcher firmware updates remain possible and will overwrite custom firmware until re-patched.

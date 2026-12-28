# key_bat — Project & Verification Log

Chronological summary of verified hardware findings, firmware patching, and architecture decisions from Phase 0 through current `main`.

## Phase 0 — Scope & Discovery
- **Goal:** Ultra-lightweight native Windows 11 taskbar battery & mouse profile monitor in Rust (target ~2–5 MB private RAM, ~0% idle CPU, safe while gaming; no Electron, WebView, or Python).
- **Devices in scope:**
  1. **Keychron G6 HE** (2.4 GHz TurboLink 8K `3434:D05A`, USB `3434:D09D`, BLE `VID&023434_PID&d09d`)
  2. **Keychron K8 Max** (ANSI RGB, USB `3434:0A80`, 2.4 GHz Link `3434:D030`, BLE `<redacted>`)
  3. **All connected Bluetooth devices** (audio earbuds/headphones, controllers, keyboards, mice)
- **Installed toolchain:** `rustc 1.101.0`, `cargo 1.101.0` (`stable-x86_64-pc-windows-msvc`), VS 2022 Build Tools `17.14.47`, `C:\QMK_MSYS`, QMK Toolbox.
- **Confirmed Keychron Launcher app:** `C:\Program Files\Google\Chrome\Application\chrome_proxy.exe --profile-directory="<profile>" --app-id=<app-id>`.

## Phase 1 — Live Hardware Protocol Verification (`probe/`)
### Keychron G6 HE (`0xFFC1:0x0001`, 64 B numbered reports; leading `0x00` fails with Win32 `87`)
- **2.4 GHz receiver:** `3434:D05A` `MI_01` (`rev=0129`)
- **Wired USB mode:** switches PID to `3434:D09D` `MI_02` (`rev=010B`)
- **Link state (`0xB5 0x03` → `0xB6 0x03`):**
  - Connected 2.4 GHz: `B6 03 01 34 34 9D D0 01 ...` (`byte[7] == 0x01`)
  - Away / on Bluetooth: `B6 03 01 34 34 9D D0 00 ...` (`byte[7] == 0x00`) and `0xB3 0x06` times out
- **Battery & profile (`0xB3 0x06` → `0xB4 0x06`):**
  - `data[2]` = active profile index
  - `data[20] & 0x7F` = battery % (`0x5D` = `93%`, verified live against Launcher)
  - `data[20] & 0x80 != 0` = charging bit (`0x5D` discharging → `0xDD` charging when plugged into USB)
  - Note: bytes `[27..]` carry stale unzeroed TX buffer data and are ignored.
- **Event-driven puck profile switch (unsolicited `0xB6 0xE5`, zero polling):**
  - `0x00` → **DDM** (`#984DFF`, aperture)
  - `0x02` → **Tac Shooters** (`#FFD12E`, yellow pistol)
  - `0x01` → **Hero Shooters** (`#F54242`, red pistol)
  - `0x03` → **Melee/Souls Like** (`#0D99FF`, blue sword; confirmed via `B4 06 03`)

### Keychron K8 Max (`0xFF60:0x0061`, 33 B: `0x00` report ID + 32 B payload, `feat=0`)
- **Pre-flash (stock):** `VIA 0x01` returned protocol v12; `KC_GET_BATTERY` (`0xA4`) returned `00 FF` (unhandled).
- **Firmware patch:** Backed up Launcher keymap JSON, applied `k8_max_battery.patch` (from `krisgfx9/Wireless-Device-Battery-Monitor`) to `Keychron/qmk_firmware` branch `2025q3`, compiled `keychron/k8_max/ansi/rgb` keymap **`keychron`** (`VIA_ENABLE = yes`), flashed `keychron_k8_max_ansi_rgb_keychron.bin` (`107,108 B`) via physical Reset button under Spacebar → STM32 DFU (`0483:DF11:2200`) in QMK Toolbox.
- **Note on `VIA_INSECURE` warning:** Comes from stock `keyboards/keychron/common/keychron_common.mk` line 1 (enables live Key Test matrix state in Launcher), not from `k8_max_battery.patch`.
- **Post-flash verified responses (`0x00 0xA4`):**
  - Wired USB (`3434:0A80`): `00 A4 64 37 10 02 01 00 ...` → `100%`, `4151 mV`, `BAT_FULL_CHARGED` (`2`), `TRANSPORT_USB` (`1`)
  - 2.4 GHz (`3434:D030`, `rev=D301`): `00 A4 62 FA 0F 00 04 00 ...` → `98%`, `4090 mV`, `BAT_NOT_CHARGING` (`0`), `TRANSPORT_P2P4` (`4`)

### Bluetooth PnP (Windows 11 SetupAPI)
- Group all `BTHENUM\` and `BTHLE*` nodes by `DEVPKEY_Device_ContainerId`.
- Gate connection state on `{83da6326-97a6-4088-9453-a1923f573b29}[15] == TRUE` on the parent `BTHENUM\DEV_` / `BTHLE\DEV_` node (prevents showing stale cached percentages for offline paired devices).
- Read `{104ea319-6ee2-4701-bd47-8ddbf425bbe5}[2]` (`DEVPROP_TYPE_BYTE`) from **any** node in that container (for Classic BT audio like `OnePlus Buds Pro 3`, it lives on the sibling Hands-Free AG `System` node, not the parent node).
- Verified live on `OnePlus Buds Pro 3` (`100%`), `Keychron G6 HE 8K` BLE (`93%`), and `Keychron K8 Max` BLE (`97%`).

## Phase 2 — Native Win32 Rust App
- **Initial tray build:** `198 KB` exe, `1.91 MB` private RAM, square `Shell_NotifyIconW` icons (replaced because `16–20 px` squares looked pixelated with combined icon + profile + pill).
- **Approach B taskbar widget (`tiny-skia` + `fontdue` + `UpdateLayeredWindow`):**
  - Vector silhouettes + bare colored profile glyphs (no circle background) + native `Segoe UI Semibold` digits.
  - Optimized memory from `22.8 MB` → **`~3.5–4.4 MB` private RAM** by dropping `fontdue::Font` immediately after caching rasterized glyphs.
  - Fixed re-entrant `std::sync::Mutex` deadlock in `wnd_proc` (`TASKBAR_CREATED_MSG` → `AtomicU32`, release locks before all Win32 UI calls).
  - Fixed `alpha=0` click-through via invisible `rgba(0, 0, 0, 1)` background fill.
  - Fixed disappearing on taskbar clicks via `SetParent` (`WS_CHILD` of `Shell_TrayWnd`) and ignoring shell flyouts (`StartMenu`, `CoreWindow`, `ControlCenterWindow`) instead of hiding on `QUNS_BUSY`.
  - Shortened 2.4 GHz → BT failover timeouts (K8 Max worst-case `~6.6 s` → `~1.05 s`).
  - Added distinct **Earbuds** vs. **Headphones** silhouettes (e.g., `OnePlus Buds Pro 3` vs. `Sony WH-CH520`).
  - Added zero-bloat **Battery History** logger (`%LOCALAPPDATA%\KeyBatMonitor\history.csv`) and on-demand chart viewer with **per-profile colored segments** on the G6 HE graph.
  - Added custom-rendered dark/light pill buttons in Battery History, live `ModifyMenuW` updates inside an open context menu, faster BT disconnect debounce (`400 ms`), and embedded multi-res `assets/key_bat.ico`.

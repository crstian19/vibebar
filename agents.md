# vibebar-p4 - Agents Documentation

Rust/GTK4 status bar for Wayland compositors (niri, Hyprland, sway). Personal-use only; many paths and commands are intentionally hard-coded (see README). This doc is for agents/contributors working on the code.

## Quick Start

```bash
cargo run --release
```

After completing changes, run `cargo build --release` and relaunch
`target/release/vibebar-p4` in the active desktop session. The GTK application's
single-instance replacement handles the old process. The sway startup script
uses this release binary on the next boot; keep it current.

Useful checks:

```bash
cargo check
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

## Architecture

### Core Loop

- `src/main.rs` owns the GTK application lifecycle.
- `create_window()` creates one `gtk4::ApplicationWindow` per monitor.
- Each window is converted to a layer-shell surface via `gtk4-layer-shell`.
- Modules are appended directly into left, center, and right GTK boxes.
- Each window binds to shared `modules::Sources` created once during activation. `ui::bind` paints the current `tokio::sync::watch` value, then observes changes on GTK's main context and aborts the task when the widget dies.
- `ui::publish` suppresses identical snapshots. User actions use ordered queues or asynchronous service calls.
- `SIGUSR2` is caught via `sigwait(2)` (blocking in a dedicated thread, inherited signal mask) and re-dispatches the restart to the GTK main-loop thread via `glib::idle_add_once()`. The signal is blocked before GTK or Tokio starts any threads; the idle callback runs the restart on the GTK main loop.

### Runtime

`src/runtime.rs` owns a single shared Tokio multi-thread runtime, created lazily via `runtime::init()` (a `OnceLock<Runtime>`) and used for the lifetime of the process. `runtime::handle()` returns a clonable `Handle` that any module can `spawn` onto.

- Two Tokio workers run the tray client, compositor IPC, network monitoring, inotify, AQI and child processes.
- The GLib main context handles GTK and GIO D-Bus notifications. The audio observer and sensor sampler each have one blocking thread for all outputs.
- GTK chooses its normal renderer. The Cairo region in `main.rs` sets the surface input area.

### Layer-Shell Window

- Layer: `Top`
- Namespace: `vibebar-p4`
- Anchors: bottom, left, right
- Default size: full monitor width × `BAR_HEIGHT` (24px)
- Exclusive zone: `24px` (`BAR_HEIGHT`)
- Input region: a single rectangle spanning `INPUT_REGION_WIDTH` (10_000) × `BAR_HEIGHT`, positioned at the bottom of whatever height the compositor allocated (`allocated_height - BAR_HEIGHT`, clamped at 0). This keeps the bar clickable and lets any popover overflow above it remain click-through.

### Layout

```text
left:   disk /  disk /mnt/storage  ram  gpu  cpu
center: workspaces
right:  (hexpand spacer)  mpris  scripts  network  aqi  battery  brightness  power_profile  mic  volume  clock  tray
```

`gtk4::SizeGroup` keeps left and right boxes the same width for the ultrawide-centered layout. The right box starts with an `hexpand` spacer that pushes modules to the right edge. GDK reads each output’s geometry from the compositor and updates the `.ultrawide` class when it changes. CSS adds `padding: 0 1280px` only to `#main-container.ultrawide` on 32:9 monitors (1% tolerance for rounding); other aspect ratios have no side padding.

## Modules

Modules typically expose `start()` to create a shared producer and `init()` to attach a GTK view. The sensor helpers feed the sampler in `stats.rs`. It reads CPU and GPU data on one two-second deadline, handles slower samples on the same thread, skips missed ticks and pauses while all bar windows are unmapped.

### System

#### `cpu`

- Displays max CPU frequency, temperature, and per-core unicode load bars.
- Click opens `footclient -e btop`.
- Initial update on startup, then every 2 seconds.
- `find_temperature()` looks for `temp1_input` under `k10temp`, `coretemp`, `zenpower`, `k8temp` or `fam15h_power`. The sampler reads per-core `scaling_cur_freq` files through reusable handles and falls back to sysinfo if any are missing.

#### `ram`

- Displays used memory percentage.
- Updates every 30 seconds.

#### `disk`

- Displays available space for a mount path using `statvfs`.
- Registered: `/` and `/mnt/storage`.
- Updates every 300 seconds.

#### `gpu`

- Displays AMD GPU busy %, frequency, power draw, and **VRAM %**.
- Click opens `lact`.
- Initial update on startup, then every 2 seconds.
- `Gpu::discover()` opens `gpu_busy_percent` on a DRM card. `find_hwmon()` locates frequency and power readings. The sampler caches VRAM capacity and reads usage through `mem_info_vram_used`. Failed sensor handles are dropped and rediscovered on the 30-second tick.

### Network

#### `network`

- The button shows the type, IPv4 address and optional SSID. Click opens `footclient nmtui`.
- `network/link.rs` listens for link, IPv4 address and route changes over netlink. On change it picks the lowest-metric up, non-virtual default from `/proc/net/route` and uses `getifaddrs` for the address and prefix. It retries every 30 seconds if blocked.
- `network/wifi.rs` follows NetworkManager's active access point, SSID, signal and frequency. If the service is unavailable, `iwgetid` runs on a wireless link change or a new hover.
- `network/rates.rs` reads `/proc/net/dev` only while at least one network popover is mapped. It measures bits per second from byte deltas over actual elapsed time after 350 ms and then once per second.

### Workspaces

#### `workspaces`

- The shared runtime tries these backends in order.
  1. **niri** — `src/modules/workspaces/niri.rs`, raw JSON IPC over `NIRI_SOCKET`.
  2. **Hyprland** — `src/modules/workspaces/hyprland.rs`, raw Unix sockets (`.socket.sock` for commands, `.socket2.sock` for events; falls back to polling if no event socket).
  3. **sway** — `src/modules/workspaces/sway.rs`, `swayipc-async`.
- `src/modules/workspaces.rs` reuses buttons keyed by the `WorkspaceTarget` enum (`HyprlandId(i64)`, `NiriId(u64)`, `SwayName(String)`) for clicks.
- niri: subscribes to `EventStream`, handles `WorkspacesChanged` and `WorkspaceActivated`; clicks send `Action::FocusWorkspace` by id.
- Hyprland: coalesces related events before querying `j/workspaces` and `j/activeworkspace`. Clicks focus by ID.
- sway: subscribes to workspace events, queries `get_workspaces()`, focuses by name with `workspace "<name>"`.
- Workspace icons are fixed mappings for names `"1"` through `"7"`, otherwise a dot icon (``).

### Media

#### `mpris`

- Subscribes to player ownership and property changes on the GIO session bus. Discovers players concurrently, keeps the latest metadata and prefers playing over paused players.
- Displays up to 60 characters. Click calls `PlayPause` on the displayed player's D-Bus owner.

### Audio

`audio.rs` shares one libpulse connection, coalesces requests for the current default devices and reconnects with backoff.

#### `volume`

- PulseAudio/libpulse subscription for sink/server changes (reactive display updates via `pipewire-pulse` compatibility).
- Scroll adjusts default sink volume by 5% per accumulated scroll notch via `wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+`/`5%-`.
- Click toggles default sink mute via `wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle`.
- Control commands go through WirePlumber (`wpctl`) rather than the PulseAudio compat shim (`pactl`).

#### `mic`

- PulseAudio/libpulse subscription for source/server changes (reactive display updates via `pipewire-pulse` compatibility).
- Hidden unless the default source is muted.
- Click toggles default source mute via `wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle`.

### Laptop

#### `battery`

- Scans `/sys/class/power_supply` for `BAT0`/`BAT1` of type `Battery`; aggregates capacity and rolls up status (Charging → Discharging → Full → Unknown).
- Auto-hides when no battery is found.
- Updates every 30 seconds.

#### `brightness`

- Reads backlight % directly from sysfs (`/sys/class/backlight/<dev>/brightness` and `max_brightness`); no `brightnessctl` call for reads.
- Scroll adjusts ±5% via `brightnessctl set 5%+`/`5%-` (brightnessctl handles the polkit/udev permissions that direct sysfs writes would lack).
- Auto-hides when no backlight device exists.
- The shared runtime watches the sysfs `brightness` file with `nix::sys::inotify` (`IN_MODIFY`) and refreshes the label only when the value actually changes (covers hardware keys, brightnessctl, and direct sysfs writes). Falls back to a 5s poll if the kernel/driver does not support inotify on the attribute.

#### `power_profile`

- Observes `ActiveProfile` and `Profiles` on the UPower or legacy power-profiles-daemon bus name. Click asynchronously sets the next available profile. The button hides when no service is available.

### Utilities

#### `clock`

- Shows local time as `%a %d %b %H:%M` (e.g. `Wed 19 Jun 14:30`).
- Hover builds a calendar for the current year. Its markup is reused until the date changes.
- The clock updates at each minute boundary.

#### `scripts`

- Runs simple commands directly; falls back to `sh -c` only when shell metacharacters (`| & ; < > $ \` " ' ( )`) are present.
- `checkupdates | wc -l` is special-cased to run `checkupdates` directly and count stdout lines in-process.
- Optional click command follows the same direct-or-shell path.
- Initial update on startup.
- If stdout parses as JSON, `json["text"]` is used when present.
- Current registration: `checkupdates | wc -l` every 3600 seconds; click opens `footclient -e paru` and refreshes the count when the terminal exits.

#### `aqi`

- Fetches WAQI data every 30 minutes.
- Token and city are hard-coded in `src/modules/aqi.rs` (`Murcia`). A Mozilla geolocation fallback exists only when `CITY` is empty.
- One shared task reuses a single `reqwest::Client`.

### System Tray

#### `tray`

- One `system-tray` client hosts StatusNotifierItem icons. Legacy XEmbed support has been removed.
- Left-click activates the item. Right-click reads the current menu from the client and opens a GTK popover. Closing a menu unparents it to release the backing surface.
- Icon data is shared across outputs. Status updates change visibility independently of icon changes.

## Styling

### CSS Classes

| Class | Description |
| --- | --- |
| `*` (reset) | Font family (`Terminess Nerd Font` + Font Awesome fallbacks), 12px size, no shadows |
| `#main-container` | Bar background `rgba(0,0,0,0.9)`, no padding by default; `.ultrawide` adds `0 1280px` |
| `.btn` | Base class for module buttons (`all: unset`, `padding: 0 10px`, `min-height: 24px`) |
| `.btn label` | Inner label padding |
| `.btn:hover` | Hover background |
| `.btn.focused` | Active workspace background |
| `popover.standard-popover contents` / `arrow` | Popover body and arrow |
| `.popover-title` / `.popover-info` / `.popover-stats` | Popover text styles |
| `.menu-btn` (incl. `:hover`/`:active`/`:disabled`/`label`) | SNI menu items |
| `separator` | Thin divider in menus |

### Bar Settings

- Visible height: 24px
- Layer surface height: 24px
- Background: `rgba(0, 0, 0, 0.9)`
- Main-container padding: `0` by default, `0 1280px` on 32:9 monitors
- Exclusive zone: 24px
- Input region: bottom 24px (clipped dynamically to allocated height)

### Font

- Primary: `Terminess Nerd Font`
- Fallback: `Font Awesome 6 Free Solid`, `Font Awesome 6 Brands`
- Size: 12px

## Adding New Modules

1. Add a module file under `src/modules/`.
2. Export it from `src/modules/mod.rs`.
3. Register it in `create_window()` in `src/main.rs`.
4. Add machine-wide state to `modules::Sources` and use `ui::bind` for each output's widgets. Keep GTK access on the main context.
5. Use `crate::runtime::handle().spawn(...)` for asynchronous work and the existing sampler for compatible periodic sensor reads.
6. Add CSS classes using the existing `.btn`/popover/menu system.

## Dependencies

Runtime/library highlights (see `Cargo.toml`):

- GTK/layer shell: `gtk4`, `gdk4`, `glib`, `gtk4-layer-shell`, `cairo-rs`
- Async/system dependencies include `tokio`, `futures-util`, `async-io` and `nix`.
- Compositor IPC uses `swayipc-async` and raw Unix sockets.
- Tray and audio use `system-tray` and `libpulse-binding`. GIO handles media controls.
- System/network/data: `sysinfo`, `reqwest`, `serde`, `serde_json`, `chrono`

External commands used by modules:

- `footclient`, `btop`, `lact`, `nmtui` (clicks)
- `wpctl` (volume/mic control)
- `brightnessctl` (backlight)
- `iwgetid` (optional Wi-Fi fallback)
- `checkupdates`, `paru` (scripts)

Note: `volume` and `mic` control commands go through `wpctl` (WirePlumber), while reactive display updates use libpulse's subscription API (which talks to PipeWire via the `pipewire-pulse` compat server).

## Troubleshooting

### Bar Not Visible

- Confirm layer-shell support in the compositor.
- Check the 24px exclusive zone.

### Modules Not Updating

- Check the module's timer/thread pattern.
- Verify the GTK main loop is running.
- For PulseAudio modules, confirm libpulse can connect to the current PipeWire/Pulse server.

### Workspaces Missing

- niri: confirm `NIRI_SOCKET` is set and points to a live niri IPC socket.
- Hyprland: confirm `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock` and `.socket2.sock` exist.
- sway: confirm `swaymsg -t get_workspaces` works in the same environment.
- Backends are tried niri → Hyprland → sway; the first that connects wins.

### Tray Missing

- SNI requires the `system-tray` crate client to connect successfully (the tray runtime is created lazily on `activate`).
- Applications must provide a StatusNotifierItem on the session bus. XEmbed-only icons are unsupported.

### SIGUSR2 Restart Fails

- Restart preparation and `execv` failures are logged with `[restart]`; the bar keeps running and can retry on the next signal. Verify `current_exe()` points to a valid executable path.

## Known Code Review Notes

- `aqi.rs` has a hard-coded WAQI token and city.
- Several modules hard-code machine-specific mounts/commands (`/mnt/storage`, `footclient`, `checkupdates`, `BAT0`/`BAT1`).
- Full-repo `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` are expected to pass.
- `workspaces.rs` keeps separate niri/Hyprland/sway IPC paths; changes should preserve all three unless explicitly scoped down.

## License

WTFPL (Do What The Fuck You Want To Public License)

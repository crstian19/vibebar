# vibebar

Personal Wayland status bar (Rust, GTK4, layer-shell) for Hyprland. Fork of
[p4block/vibebar-p4](https://github.com/p4block/vibebar-p4), reworked to replace
my Waybar config: same layout, same modules, same crstian.me look.

## Layout

```text
left:   disk  ram-gauge  memory  cpu  temps (CPU, GPU, NVMe)  paru
center: hyprland workspaces (per monitor, only those with windows, scroll, urgent)
right:  spotifast  aqi  weather  ping  claude  audio  vpn  network  clock  tray
```

Everything that Waybar ran as a script every few seconds is native now
(memory gauge, ping and public IP, weather, VPN egress, Claude usage read
from the Claude Code status line cache, NaN credits (in the Claude hover card) from
api.nan.builders with the key in `~/.omp/agent/models.yml`, as a share of the
herdr usage-limits budget or `VIBEBAR_NAN_BUDGET` when set). Only `paru -Qu` still runs as a
command. `pkill -RTMIN+N vibebar` refreshes the modules that had a Waybar
`signal` (8 paru, 9 vpn).

The bar renders on the GPU (GTK picks GL or Vulkan): the animations run there
instead of on the CPU. `GSK_RENDERER=cairo` still forces software rendering.

## Panels

The dashboard (rest the pointer on the workspaces: clock, weather, month,
machine load, music), calendar, mixer, battery and usage panels are one surface per output
(`src/modules/surface.rs`) that grows out of the bar and changes shape from one
module to the next. The bar's rail climbs around it as its outline. The surface
is mapped only while a panel is open and draws only while something moves.

Hyprland fades layers in by itself, which shows the window behind the panel
while it opens. Turn that off for this one:

```lua
hl.layer_rule({ match = { namespace = "vibebar-panel" }, no_anim = true })
```

Measured on a Framework 13 Pro (Intel Core Ultra 5 325, 2880x1920 at 120 Hz,
scale 1.6), share of one core: about 0.3 % at rest, the same as without panels. A panel
frame takes about 1 ms. Keep `gsk` paths and `push_opacity` out of
`surface.rs`: two small curves drawn as paths took it to 9 ms, over the 8.3 ms
that 120 Hz allows. The
drifting rail took 2.8 %, so it stays still on a laptop
(`VIBEBAR_RAIL=live|static` decides).

### Key binds

The bar shows volume, microphone and brightness changes itself and has a power
menu (log out, restart and shut down ask for a second press). Bind the keys to its
actions; `gapplication` fails when the bar is not running, so a fallback can follow:

```lua
hl.bind("XF86AudioRaiseVolume", hl.dsp.exec_cmd("gapplication action me.crstian.vibebar volume-up"), { locked = true, repeating = true })
```

Actions: `volume-up`, `volume-down`, `volume-mute`, `mic-mute`, `brightness-up`,
`brightness-down` (only with a backlight), `power-menu`, `launcher`,
`connections` and `notifications`. They act on the
focused output.

### Launcher

`launcher` opens it with the keyboard on it: type, arrows or Tab, Enter, Escape.
Order is by match first and by use second (`~/.local/state/vibebar/launches.json`).
Console applications open in `$TERMINAL`, or the first of ghostty, foot, kitty and
alacritty that is installed.

### Wi-Fi and Bluetooth

Click the network module, or call `connections`. The two big buttons turn each
radio on and off; a click on a network or device joins or leaves it, and a new
network asks for its password there. It talks to NetworkManager and BlueZ over
D-Bus, only while it is open. Networks that need a user or a certificate open
`nm-connection-editor`. Devices that ask for a PIN cannot be paired from here: use
`bluetoothctl`.

### Notifications

`VIBEBAR_NOTIFICATIONS=1` makes the bar the notification server
(`org.freedesktop.Notifications`) and adds a bell: click for the list, right click
for do not disturb (critical ones still show). Do not start swaync or dunst as
well, but leave one installed: while the bar is not running D-Bus starts it for the
next notification, and the bar stops it and takes over when it comes back. The list
lives in memory and is lost when the bar restarts.

Over a full screen window all of these show on the edge of the output.

## Running

```bash
cargo run --release
```

`SIGUSR2` restarts the bar in place.

---

Upstream README follows.

## vibebar-p4 (upstream)

⚠️ **Purely vibe-coded. Personal status bar for my own machine. Not intended for anyone else.** ⚠️

A custom Wayland status bar built with Rust and GTK4. It runs on my machine, against my compositors, my monitors, my mounts, and my external tools. The `flake.nix` and `PKGBUILD` exist for my own installs; they are not a promise of portability. Anything listed under [Hard-coded](#hard-coded--machine-specific) below is intentional and will not be made configurable.

## Stack

- Rust 2024 edition, GTK4 + `gtk4-layer-shell` (Wayland layer-shell protocol)
- Compositor IPC uses `swayipc-async` for sway and Unix sockets for niri and Hyprland.
- A single `libpulse-binding` subscription tracks the default sink and source.
- GIO handles MPRIS, NetworkManager and power-profile D-Bus notifications.
- The tray uses `system-tray` for StatusNotifierItem (SNI) icons and D-Bus menus. Legacy XEmbed-only icons no longer appear.
- System data comes from `sysinfo`, `nix`, sysfs and procfs.
- Each output has a GTK view. All outputs share the same data sources, including one sensor sampler and a two-worker Tokio runtime. GTK chooses its renderer as usual.
- Full list in [`Cargo.toml`](Cargo.toml)

See [resource measurements](docs/resource-usage.md) for CPU, memory and read counts on one and two displays, plus the test method.

## Modules

```text
left:   disk /  disk /mnt/storage  ram  gpu  cpu
center: workspaces
right:  mpris  scripts  network  aqi  battery  brightness  power_profile  mic  volume  clock  tray
```

| Module | What it does |
| --- | --- |
| `cpu` | Max frequency, temperature, per-core unicode load bars (▂▃▄▅▆▇█). Temperature hwmon is auto-discovered (`k10temp`/`coretemp`/`zenpower`/`k8temp`/`fam15h_power`). Click → `footclient -e btop`. 2s. |
| `ram` | Used memory %. 30s. |
| `disk` | Available space for a mount via `statvfs`. Registered for `/` and `/mnt/storage`. 300s. |
| `gpu` | AMD GPU busy %, frequency, power draw, and VRAM %. DRM card and hwmon are auto-discovered. Click → `lact`. 2s. |
| `network` | Watches the default IPv4 route, address and optional SSID. Hover for connection details and upload/download rates. Click opens `footclient nmtui`. |
| `workspaces` | Auto-detects **niri → Hyprland → sway**. Clickable workspace buttons with fixed icon mapping for names `1`–`7`. |
| `mpris` | Active player artist/title + playback-state icon. Click → `playerctl play-pause`. Truncates to ~60 chars. 1s. |
| `volume` | Default sink volume %, scroll adjusts ±5% via `wpctl`, click opens the mixer card (output devices, output and mic levels, per-app volume and mute). Reactive via libpulse subscription. |
| `mic` | Default source; hidden unless muted. Click toggles mute via `wpctl`. Reactive via libpulse subscription. |
| `battery` | Charge of the laptop's packs (peripherals are ignored), from sysfs. Tooltip with time left and watts. Pink flash at 10 % or less on battery. 5s. |
| `brightness` | Backlight %. Scroll adjusts ±5% via `brightnessctl`, never below 1%. Follows the keyboard keys through inotify. Hidden without a backlight. |
| `power_profile` | Active profile over D-Bus (`power-profiles-daemon`). Click switches to the next one the service offers. Hidden without the service. |
| `clock` | Local time `Wed 19 Jun HH:MM` updates on the minute. Hover builds a full-year calendar, cached for the day. |
| `scripts` | Runs a command at an interval with an optional prefix and click command. Simple commands run directly; shell metacharacters fall back to `sh -c`. JSON stdout supporting `{"text": ...}`. `checkupdates \| wc -l` special-cased. |
| `aqi` | WAQI air-quality fetch for a hard-coded city/token. 30 min. |
| `tray` | Left-click an SNI icon to activate it. Right-click for its GTK menu. |

`battery`, `brightness` and `power_profile` share a pill that exists only on a machine with a battery. To try them on a desktop, point `VIBEBAR_SYS` at a fake `/sys` tree.

Outputs narrower than 1900 logical px (a laptop panel at scale 2) get a compact bar: no disk, GPU, NVMe, air quality or ping, and shorter memory, CPU, media, Claude and network modules.

### Network throughput

Linux exposes cumulative receive and transmit byte counters. The interface's `speed` attribute gives the negotiated link rate. Vibebar reads both counters from `/proc/net/dev` only while a network popover is visible. The first reading appears after about 350 ms, then once per second. It uses actual elapsed time and resets the baseline when the link changes, counters reset or the machine resumes after a long gap.

Route and address changes arrive through netlink. On Wi-Fi, NetworkManager provides SSID, signal strength and frequency. Systems without NetworkManager can use `iwgetid` on connection changes or hover.

## Layer Shell

- Layer `Top`, namespace `vibebar-p4`, anchored bottom/left/right
- Surface height and exclusive zone: `24px`
- Input region is clipped to the bar height so any popover overflow above the bar stays click-through

## Running

```bash
cargo run --release
```

Send `SIGUSR2` to the running process to restart in-place via `execv`.

## NixOS

`flake.nix` exposes `packages.default` and `nixosModules.default`. The module (`programs.vibebar-p4.enable`) wraps `brightnessctl` and `power-profiles-daemon` into `PATH`, installs the `brightnessctl` udev rules, enables `services.power-profiles-daemon` (toggle with `enablePowerProfilesDaemon`), and ships a `systemd.user.services.vibebar-p4` unit.

```nix
inputs.vibebar-p4.url = "github:p4block/vibebar-p4";
# ...
modules = [
  vibebar-p4.nixosModules.default
  { programs.vibebar-p4.enable = true; }
];
```

An Arch `PKGBUILD` (`vibebar-p4-git`) is also included.

## Hard-coded / machine-specific

Intentional, not bugs:

- `aqi.rs`: WAQI token + city `Murcia`
- `disk.rs`: disk mounts `/` and `/mnt/storage`
- `style.css`: `#main-container` `padding: 0 1280px` on 32:9 monitors
- External commands assumed on `PATH`: `footclient`, `btop`, `lact`, `nmtui`, `wpctl`, `checkupdates`, `paru`, `brightnessctl` and optional `iwgetid`

CPU temperature hwmon and GPU DRM/hwmon paths are **auto-discovered**, not hard-coded.

## License

WTFPL (Do What The Fuck You Want To Public License) — see [LICENSE](LICENSE).

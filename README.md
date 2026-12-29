<p align="center">
  <img src="packaging/linux/openg15.svg" width="72" alt="OpenG15 logo">
</p>

<h1 align="center">OpenG15</h1>

<p align="center">Fan control, power settings and hardware monitoring for Dell G15 laptops on Linux and Windows.</p>

<p align="center">
  <a href="https://github.com/Berkayr/OpenG15/actions/workflows/ci.yml"><img src="https://github.com/Berkayr/OpenG15/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license">
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20Windows-informational" alt="Linux and Windows">
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/home-dark.png">
    <img src="docs/img/home-light.png" width="860" alt="OpenG15 home screen with demo data">
  </picture>
</p>

## Install (Linux)

Download `openg15-v<version>-linux-x86_64.tar.gz` from [Releases](https://github.com/Berkayr/OpenG15/releases).

Before upgrading, choose **Quit** in the OpenG15 tray menu so the new UI starts
the next time you open it. Closing the window can leave the old UI running.

<!-- x-release-please-start-version -->
```sh
version=0.1.0   # the version you downloaded
dir=openg15-v$version-linux-x86_64
tar xzf "$dir.tar.gz" && cd "$dir" && sudo ./install.sh
```
<!-- x-release-please-end -->

The installer puts the binaries in `/usr/local/bin`, adds a desktop entry and starts the
`openg15d` systemd service. Stop conflicting services (`power-profiles-daemon`, `tuned-ppd`,
`tuned`) before installing. `--force` bypasses failed hardware detection and possible conflicts
with other services whose names contain "fan", but the three known thermal-profile conflicts
always block installation.

From source (Rust 1.95 or newer):

```sh
# Debian/Ubuntu
sudo apt install libfontconfig1-dev libxkbcommon-dev libxcb-shape0-dev libxcb-xfixes0-dev libwayland-dev
cargo build --release --workspace --locked
sudo sh packaging/linux/install.sh
```

To use less memory, build the UI with the software renderer only by replacing the build line
with `cargo build --release --locked -p openg15d` and
`cargo build --release --locked -p openg15 --no-default-features`. On a G15 5530 with Intel
graphics (headless Weston, demo data), this reduced the UI's proportional memory (PSS) after
its window had been opened from about 84 MB to 21 MB. CPU use during drawing was not measured.

Uninstall from the extracted archive with `sudo ./uninstall.sh` (or
`sudo sh packaging/linux/uninstall.sh` from source). Add `--purge` to remove system-wide
settings, custom modes, rules and history.

## Install (Windows 10/11)

Download `openg15-v<version>-windows-x86_64.zip` from [Releases](https://github.com/Berkayr/OpenG15/releases),
extract it and open PowerShell **as administrator** in the extracted folder.

```powershell
Set-ExecutionPolicy -Scope Process Bypass
.\install.ps1
```

The installer copies the binaries to `%ProgramFiles%\OpenG15`, creates a Start Menu shortcut and
starts the `OpenG15` service. Stop Alienware Command Center (AWCC) and tcc-g15 first.
`-Force` bypasses the conflict and hardware checks.

From source, use Rust 1.95 or newer with the MSVC C++ build tools and Windows SDK, run
`cargo build --release --workspace --locked` in the repository and then
`.\packaging\windows\install.ps1` from an elevated PowerShell.

To uninstall, run the included `.\uninstall.ps1` as administrator (also installed in
`%ProgramFiles%\OpenG15`). Add `-Purge` to remove the system-wide data in
`C:\ProgramData\OpenG15`. Uninstall restores the original CPU frequency caps.

Uninstall stops the installed UI and removes its startup entry for the invoking user (Linux: `$XDG_CONFIG_HOME`, default `~/.config`), preserves their preferences unless purged, and restores their owned refresh-rate change in that user's interactive desktop (Windows, or a Linux desktop supported for that setting).

## Features

| Feature | Linux | Windows |
|---|---|---|
| Five fan modes (Silent, Balanced, Gaming, Render / 3D, Battery), estimated noise ceilings and eight custom modes with name, emoji and editable curves | Yes | Yes |
| Smooth fan control, optional Steady and Predictive holds, G-Mode (firmware mode or full fans), G key | Yes (supported evdev devices) | Yes (UI or tray running; Predictive has no CPU power readings) |
| Smart switching by running app, power source or low battery charge, editable rules, conflict warnings and first-run help | Yes | Yes |
| Export and import modes, rules and fan options as a text file (command line) | Yes | Yes |
| Select a mode or toggle Smart from the command line | Yes | Yes |
| Tray mode switching, Smart/G-Mode toggle, start at login, system/light/dark theme | Yes | Yes |
| Battery health, cycles, charge limits (50–60%, 75–80%, custom or full) | Firmware-dependent | Firmware-dependent |
| Battery power draw and time left at the current rate | Firmware-dependent | — |
| Charge to 100% once, then return to the charge limit when unplugged | Firmware-dependent | — |
| Keyboard brightness (off/low/high), separate AC/battery backlight timeouts and Fn Lock | Firmware-dependent | Firmware-dependent |
| Turn the keyboard light off on battery and back on when plugged in | Firmware-dependent | — |
| Notification when the G key or Smart changes the mode | Yes (`notify-send`) | — |
| CPU power presets (Silent, Balanced, Max) | Per-CPU frequency cap: up to 3000 MHz, original caps, hardware maximum | Frequency cap (AC/DC): 3000 MHz, original caps, unlimited |
| Silent CPU preset on battery, back to your preset when plugged in | Yes, with writable cpufreq policies | — |
| NVIDIA GPU activity, power, clock, VRAM, utilisation, app names and power-limit warning | NVML, while GPU is awake | — |
| Apps that used the awake NVIDIA GPU in the last 24 hours | Yes | — |
| Dynamic Boost on AC | When `nvidia-powerd.service` is available | — |
| Turn G-Mode off when unplugged | Yes | Yes |
| Lower internal-display refresh rate on battery | Optional (KDE Plasma, GNOME, Sway, Hyprland) | Optional |
| Live temperatures, fan speeds, 10-minute chart and 30-day local history | Yes | Yes (no CPU package power or confirmed GPU sleep state) |
| Passive cooling trend | With CPU package power readings | — |

The app has English plus 14 translations (Turkish, German, Spanish, Polish, French, Italian,
Brazilian Portuguese, Russian, Ukrainian, Japanese, Simplified Chinese, Korean, Dutch and Czech).
On Linux, install suitable system fonts for Japanese, Chinese and Korean.

**Fan control.** The curves use estimated noise levels ([fan-noise.md](docs/fan-noise.md)).
Fans rise quickly and slow down gradually. Steady ignores small temperature drops; Predictive
holds speed under sustained CPU power and slows the descent (further on Linux when the NVIDIA
GPU is awake). At 95 °C, or when a working CPU sensor misses three readings in a row, the
controller requests full speed. Home then says that the CPU temperature is unavailable. In
firmware G-Mode the firmware keeps control of the fans instead. The controller reapplies the
active thermal settings if firmware resets them and restores firmware defaults on orderly
service shutdown.
In **Fans**, duplicate a built-in mode or edit a custom one. Select a curve point on the graph
or use the previous/next arrows, then adjust its temperature in 1 °C steps and fan power in
1 percentage-point steps with the −/+ buttons. The controls respect the neighboring points
and are keyboard-accessible. Select **Save** to store the edited mode.

**Power and firmware.** Windows CPU presets apply to both processor efficiency classes when
supported. BIOS controls need the corresponding Dell attributes and unset Admin and System BIOS
passwords. Windows keyboard timeout and Fn Lock changes show a restart-required note until the
service restarts. Windows brightness setting readback has been tested; visible illumination
changes still need device confirmation. On Linux, CPU presets use writable cpufreq policies. Original caps are saved before writes and
restored on Balanced, service shutdown and uninstall. Newly online CPUs receive the active preset.
If another writer changes a cap, OpenG15 relinquishes that policy for the current boot and
`openg15d get` reports affected policies (`freqconflict`, `freqconflictpolicies`). RAPL supplies read-only
power readings. Dynamic Boost starts the enabled NVIDIA power daemon on AC
and stops it on battery (it can keep the GPU awake).

**On battery.** Auto switch → **On battery** collects what changes when you unplug: the Battery
mode rule (needs Smart), the Silent CPU preset, the keyboard light, G-Mode and the display refresh
rate. The preset, light and refresh rate return when you plug in. G-Mode stays off until you turn
it on again, and stays on if you turn it on while on battery.

**Display.** Auto switch → **Lower refresh rate on battery** selects 60 Hz
when it is below the maximum, or the lowest available rate of at least 48 Hz, and the highest
rate on AC for the internal display at its current resolution. Scale, position, rotation and
variable refresh rate stay as they are. Keep the UI running (the tray is sufficient). A manual
display-mode change pauses automation until you toggle the option off and on.

| Linux desktop | Needs on PATH |
| --- | --- |
| KDE Plasma (X11 or Wayland) | `kscreen-doctor` |
| GNOME | `busctl`, part of systemd |
| Sway | `swaymsg`, part of Sway |
| Hyprland | `wlr-randr`, a separate package |

GNOME, Sway and Hyprland do not save the lower rate: they start with yours at the next login, and
OpenG15 lowers it again if you are on battery. Reloading the Sway or Hyprland configuration while
the rate is lowered counts as a manual change. Other desktops are not yet supported.

**History.** Health shows 24-hour, 7-day and 30-day temperature ranges, the highest recorded
CPU and GPU temperatures, and average CPU package power and fan speed. The peak is the highest
available one-minute sample in the selected range. Each peak also shows the local start time of its
6-, 42- or 180-minute history interval (the most recent interval if peaks are tied). The service
records one sample per minute in a local ring of up to 1,036,800 bytes (about 1 MB). Each chart
interval shows the temperature samples it has; an interval without a valid reading leaves a gap for
that sensor. A GPU interval can still include time when the GPU was asleep or not measured.
The cooling trend compares the first 14 days of retained history with up to 14 recent, non-overlapping days,
using comparable AC loads in the same fan mode. Each window needs at least 60 loaded minutes
(≥35 W in runs of at least three samples) and 15 idle minutes (≤15 W). It estimates the change
in temperature above idle at 35 W and flags a rise of at least 5 °C. Workload, airflow and
ambient temperature affect the estimate. No benchmark or extra GPU query is run for it.
**GPU apps in the last 24 hours** lists the five apps that were on an awake NVIDIA GPU the longest
(Linux). Once a minute the service asks the driver for the app names, only if the GPU has not slept
since the minute before, so the question cannot be what keeps it awake; shorter wake-ups are not
counted. An app on the list used the GPU while it was awake, which does not prove that it woke it.
Names and minutes stay on this computer in `/var/lib/openg15/gpu-apps` for 30 days. Only root can
read the file, but any local program can ask the service for the list.
Linux suppresses the firmware's placeholder GPU temperature when the NVIDIA GPU is
runtime-suspended and skips NVML queries while it sleeps.

## Supported hardware

| Model | Linux | Windows |
|---|---|---|
| Dell G15 5530 | Tested | Tested on Windows 11 |
| Other Dell G15 / G16 with compatible thermal interfaces | Untested | Untested |

Linux needs systemd and the kernel's `alienware-wmi` hwmon (`alienware_wmi`) and platform-profile
interfaces. Windows needs Dell AWCC WMI (`root\WMI:AWCCWmiMethodFunction`) for thermal control and
native BIOS WMI (`root\dcim\sysman\biosattributes` and `root\dcim\sysman\wmisecurity`) for BIOS
controls. No additional kernel driver is installed. Available controls depend on firmware and
hardware. Run `openg15d status` (as administrator on Windows) to check detection.

## Privacy and security

Readings and settings stay on the computer. OpenG15 has no telemetry; documentation and hardware
report links open in your browser when clicked. The service runs as root (Linux) or LocalSystem
(Windows); the UI uses an unprivileged local socket or named pipe. Local users can read
aggregated history and Linux GPU application names and change supported controls. See
[SECURITY.md](SECURITY.md) for permissions, validated commands and persistent settings.

## Screenshots

<p align="center">
  <img src="docs/img/fans.png" width="420" alt="Fan modes and their curves">
  <img src="docs/img/health.png" width="420" alt="History and NVIDIA GPU readings">
  <img src="docs/img/performance.png" width="420" alt="CPU power presets, Dynamic Boost and G-Mode">
</p>

All screenshots use demo data.

## Smart switching and tray

With Smart enabled, the first matching app wins, then the optional battery rule, then the
selected fan mode. Default rules select Render / 3D for Blender, FreeCAD, DaVinci Resolve,
Kdenlive and OBS, and Gaming for Steam games and gamescope. When the automatic reason
disappears, the chosen mode returns after a 15-second hold. Edit rules in **Auto-switch**,
including rules targeting custom modes. Use the up/down arrows next to an app to change its
priority. For example, move `steam-game` above `obs` to use Gaming while streaming a game.
The rule order is saved by the service and applies on both Linux and Windows.
The battery rule can apply whenever the laptop is unplugged, or only once the charge falls to
50%, 30% or 20%.
When adding an app, type part of its process name in **Filter running apps** to narrow the
picker. You can still enter any valid process name directly, including an app that is not running.

To edit rules manually, copy `/etc/openg15/rules.example` to `/etc/openg15/rules` on Linux
and run `sudo systemctl restart openg15d`. On Windows use
`C:\ProgramData\OpenG15\rules.example` and `rules` in the same directory, then run
`Restart-Service OpenG15` in an elevated PowerShell. A custom file replaces the defaults.
Built-in rule lines use `process-name = quiet|balanced|gaming|render|battery`
(`quiet` means Silent), `steam-game` matches Steam games, and `@battery = off` disables the
battery rule. `@battery = 30` applies it only at a charge of 30% or below (1–99).

The tray can reopen the window, select modes, toggle Smart or G-Mode and quit. Closing the
window keeps the UI in the tray by default. Change it in Settings → **Keep running in the
tray**. **Start with the system** launches the UI with `--hidden` at login. Linux needs a
desktop environment or extension supporting StatusNotifierItem. The hardware service runs independently.

**G-Mode shortcut.** Press the Dell G key on supported laptops. Linux listens for `KEY_PERFORMANCE`
in the service. Windows registers F17 in the desktop UI, including while it is in the tray.
If another Windows app owns the key, the Performance page reports the conflict. G-Mode selects
firmware G-Mode on supported Linux G-series/Alienware profiles and through AWCC on Windows;
Linux falls back to full fans when firmware support is unavailable. Turning it off resumes the
previous fan mode. A custom desktop shortcut can also run `openg15 --toggle-gmode`.
On Linux, `openg15d mode silent` or `openg15d smart toggle` can be bound to a shortcut as well.
On a G15 5530, a 60-second all-core load drew the same sustained CPU power and clock speed with
and without firmware G-Mode on both Linux and Windows, and the GPU power limit did not change, so
expect G-Mode to change fan speed rather than performance.

## Command line

```sh
openg15d status                       # hardware detection and current sensors (CPU clock on Linux)
openg15d get                          # status and available GPU details from the service
openg15d mode gaming                  # select a mode: silent, balanced, gaming, render, battery, or a custom mode's name
openg15d smart toggle                 # Smart switching: on, off or toggle
openg15d gmode toggle                 # toggle G-Mode and print its new state
openg15d history 24h                  # history in local date/time (24h, 7d, 30d)
openg15d history 7d --csv > history.csv # export the selected history range
openg15d export openg15.txt           # save modes, rules and fan options to a new file
openg15d import openg15.txt           # apply such a file
sudo openg15d keys --seconds 20       # Linux: Dell/Alienware hotkeys and KEY_PERFORMANCE, read-only
openg15 --demo                        # UI with simulated readings
openg15 --hidden                      # start in the tray
openg15 --lang de                     # language for this run
openg15 --page 4                      # open Health (sidebar pages 0–6)
openg15 --mode 1                      # select Balanced on startup
openg15 --help
```

On Windows, the installer does not add `openg15d` to `PATH`. Run it from an administrator PowerShell:

```powershell
$cli = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'OpenG15\openg15d.exe'
& $cli status
```

For a Linux dry run without hardware writes, use isolated paths:

```sh
demo_dir=$(mktemp -d)
openg15d run --dry-run --seconds 60 --socket "$demo_dir/service.sock" --state "$demo_dir/settings" --modes "$demo_dir/modes" --rules "$demo_dir/rules"
```

The controller also accepts `--mode N` (0–4 built-in modes, 5–12 existing custom modes),
`--steady` and `--predict`. Windows foreground dry runs omit IPC and hardware writes.
The UI, `get`, `history`, `mode`, `smart`, `gmode toggle`, `export` and `import` accept `--socket PATH` to connect to an alternate local service.
History CSV output uses the same aggregated buckets as the Health chart (6, 42 or 180 minutes
for 24h, 7d or 30d). Columns include the bucket start as Unix seconds (UTC), duration,
CPU and GPU min/average/max temperatures, GPU sleep percentage as reported by the service,
average CPU watts and fan RPM. Missing readings are empty cells, empty time buckets are omitted,
and a range with no history returns only the header. The read-only command writes to standard
output. GPU sleep reporting requires a supported Linux GPU. `gpu_asleep_percent` is the share
of recorded samples explicitly marked as asleep, not elapsed time; 0 does not prove the GPU
stayed awake.
`export` writes the selected mode, custom modes, Smart rules, Smart, Steady and Predictive as
plain text; without a file name it prints them. `import` checks the whole file first, then replaces the
rules and options, replaces custom modes with the same name, adds the others and keeps modes
that are not in the file. Charge limit, keyboard, CPU and UI settings are not included.
`openg15 --display-modes` reports internal-display modes on Windows and the supported Linux desktops.
`openg15 --restore-display` restores an owned mode in the same user's desktop session.
Windows also provides the administrator-only `openg15d restore-power` command used by the
uninstaller.

The CLI, settings and custom-mode files, rules and local IPC protocol form the 0.x interface.
System data lives in `/var/lib/openg15` (rules in `/etc/openg15`) or
`C:\ProgramData\OpenG15`; per-user UI preferences live in
`$XDG_CONFIG_HOME/openg15/ui.conf` (default `~/.config`) or `%APPDATA%\OpenG15\ui.conf`.

## Troubleshooting

- **Unsupported hardware:** the installer reports the detection failure. With a forced
  installation, the service stays running to explain the failure with hardware controls
  disabled. Restart it after resolving the detection problem. Please send a
  [hardware report](https://github.com/Berkayr/OpenG15/issues/new?template=hardware_report.yml).
- **Service unavailable:** Home provides first-run help for unsupported, missing, stopped and
  unresponsive services. Start an installed service with `sudo systemctl start openg15d` or
  `Start-Service OpenG15` (administrator PowerShell).
- **Linux power-profile conflict:** `sudo systemctl disable --now power-profiles-daemon`
  removes the desktop's power-mode menu. Restore it after uninstall with
  `sudo systemctl enable --now power-profiles-daemon`.
- **Linux CPU frequency caps changed externally:** `openg15d get` reports `freqconflict` when
  another tool changes a cap. OpenG15 leaves those policies alone for the rest of the boot.
  Avoid using multiple tools to control CPU frequency.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md), including translation and hardware-report instructions,
and the [roadmap](docs/ROADMAP.md).

## License

MIT. The UI uses [Slint](https://slint.dev) under the Slint Royalty-free Desktop license.

<a href="https://slint.dev">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-dark.svg">
    <img alt="Made with Slint" src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg" height="48">
  </picture>
</a>

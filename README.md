<p align="center">
  <img src="packaging/linux/openg15.svg" width="72" alt="OpenG15 logo">
</p>

<h1 align="center">OpenG15</h1>

<p align="center">A light, open control center for Dell G15 laptops on Linux: quiet fan curves, one-click modes and automatic switching.</p>

<p align="center">
  <a href="https://github.com/Berkayr/OpenG15/actions/workflows/ci.yml"><img src="https://github.com/Berkayr/OpenG15/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license">
  <img src="https://img.shields.io/badge/platform-Linux-informational" alt="Linux">
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/home-dark.png">
    <img src="docs/img/home-light.png" width="860" alt="OpenG15 home screen with demo data">
  </picture>
</p>

<p align="center"><img src="docs/img/fans.png" width="640" alt="Fan curves for the five modes"></p>

## Install (Linux)

Download `openg15-<version>-linux-x86_64.tar.gz` from [Releases](https://github.com/Berkayr/OpenG15/releases), then:

```sh
tar xzf openg15-*-linux-x86_64.tar.gz && cd openg15-*-linux-x86_64
sudo ./install.sh
```

The installer stops if another tool already controls the thermal profile (`power-profiles-daemon`,
`tuned`) and lists it. Other active units with "fan" in their name are reported too; stop them, or
run `sudo ./install.sh --force` if you know they do not touch the fans. `sudo ./uninstall.sh`
removes everything again (`--purge` also removes saved settings and custom rules).

From source (Rust 1.95 or newer, plus the fontconfig, xkbcommon, xcb and wayland development
packages):

```sh
cargo build --release --workspace
sudo sh packaging/linux/install.sh
```

## What it does

- **Five modes, one click.** Silent, Balanced, Gaming, Render / 3D and Battery. Each has its own fan
  curve with a noise ceiling: Balanced stays around 39 dB until the laptop really needs more.
- **No fan pumping.** Fans speed up quickly and slow down gently. Two optional holds: *Steady* ignores
  small temperature dips; *Predictive* keeps the speed while the CPU load lasts.
- **Automatic switching.** Blender, FreeCAD, DaVinci Resolve, Kdenlive, OBS → Render / 3D;
  Steam games and gamescope → Gaming; unplugged → Battery. Your choice comes back 15 seconds after
  they close. See [Rules](#rules).
- **Safe by design.** Uses only the kernel's `alienware-wmi` interface. If the service stops or
  crashes, the firmware's own balanced profile is restored. 95 °C always means full speed.
- **Light.** The service uses about 3 MB of RAM; the window opens only when you want it.
- **Your language.** English, Türkçe, Deutsch, Español, Polski, Français, Italiano, Português (Brasil), Русский, Українська, 日本語, 简体中文, 한국어, Nederlands, Čeština. For Japanese, Chinese and Korean on Linux, install system fonts covering those languages (for example Noto Sans CJK).

## Rules

Copy `/etc/openg15/rules.example` to `/etc/openg15/rules`, edit it and run
`sudo systemctl restart openg15d`. Each line is `process-name = quiet|balanced|gaming|render|battery`
(`quiet` is the Silent mode); `steam-game` matches any game started by Steam. The first matching
app wins, then battery, then your own choice. A custom file replaces the built-in rules.

## Supported hardware

| Model | Status |
|---|---|
| Dell G15 5530 | tested |
| Other Dell G15 / G16 with the `alienware-wmi` thermal interface | untested, please send a [hardware report](https://github.com/Berkayr/OpenG15/issues/new?template=hardware_report.yml) |
| Windows | not yet (planned, see [roadmap](docs/ROADMAP.md)) |

Requirements: Linux kernel with `alienware-wmi` thermal support (`ls /sys/class/platform-profile/`
shows a profile and `openg15d status` lists fans), systemd.

## Privacy and security

Nothing leaves your computer; there is no network code. The background service runs as root because
fan control files are root-only; it writes only the thermal profile, the fan boost and its own
settings file. The window runs as you and talks to the service through a local socket. Details in
[SECURITY.md](SECURITY.md).

## System tray

Use the tray icon to reopen OpenG15, select a fan mode, toggle Smart or G-Mode, or quit.
Closing the window keeps the UI in the tray by default. Change this in Settings using
**Keep running in the tray**. **Start with the system** registers a per-user startup entry
that launches OpenG15 with `--hidden`. On Linux the tray requires a desktop environment or
extension supporting StatusNotifierItem. The background hardware service runs independently.

## Command line

```sh
openg15d status                        # sensors, fans, profile (read-only)
openg15d run --dry-run --seconds 60    # decide but do not write to the hardware
openg15 --demo                         # UI with made-up readings
openg15 --hidden                       # start in the system tray
openg15 --lang de                      # language for this run (auto, en, tr, de, es, pl, fr, it, pt_BR, ru, uk, ja, zh_CN, ko, nl, cs)
```

Settings file (`/var/lib/openg15/settings`), rules file format and the socket protocol are the
public interface of 0.x; see [docs/fan-noise.md](docs/fan-noise.md) for how the curves were chosen.

On Linux, CPU power presets are unavailable while thermald manages the limits. If the laptop
firmware reverts a preset, OpenG15 disables power presets and records the result in
`/var/lib/openg15/power-managed`. To allow a new probe, stop the OpenG15 service, delete that file,
and start the service again. G-Mode remains available.

## FAQ

**Will it damage my laptop?** It cannot set anything the firmware does not already offer; it only
chooses between the firmware's profiles and fan boost levels. Emergency full speed is always on.

**Does it work with power-profiles-daemon?** Not at the same time: both write the thermal profile.
Stop it before installing.

**Why Slint and Rust?** A small native binary that starts fast and uses little memory.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Translations are welcome.

## License

MIT. The UI uses [Slint](https://slint.dev) under the Slint Royalty-free Desktop license.

<a href="https://slint.dev">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-dark.svg">
    <img alt="Made with Slint" src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg" height="48">
  </picture>
</a>

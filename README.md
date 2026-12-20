<p align="center">
  <img src="packaging/linux/openg15.svg" width="72" alt="OpenG15 logo">
</p>

<h1 align="center">OpenG15</h1>

<p align="center">A light, open control center for Dell G15 laptops on Linux and Windows: quiet fan curves, one-click modes and automatic switching.</p>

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

<p align="center">
  <img src="docs/img/fans.png" width="420" alt="Fan modes with their curves">
  <img src="docs/img/health.png" width="420" alt="Battery health and charge limit">
</p>

## Install (Linux)

Download `openg15-<version>-linux-x86_64.tar.gz` from [Releases](https://github.com/Berkayr/OpenG15/releases), then:

```sh
tar xzf openg15-*-linux-x86_64.tar.gz && cd openg15-*-linux-x86_64
sudo ./install.sh
```

The installer stops if another tool already controls the thermal profile (`power-profiles-daemon`,
`tuned`) and lists it. Other active units with "fan" in their name are reported too; stop them, or
run `sudo ./install.sh --force` if you know they do not touch the fans. `sudo ./uninstall.sh`
removes everything again (`--purge` also removes saved settings, history and custom rules).

From source (Rust 1.95 or newer, plus the fontconfig, xkbcommon, xcb and wayland development
packages):

```sh
cargo build --release --workspace
sudo sh packaging/linux/install.sh
```

## Install (Windows 10/11)

Download `openg15-<version>-windows-x86_64.zip` from [Releases](https://github.com/Berkayr/OpenG15/releases),
extract it, then in PowerShell **run as administrator** inside the extracted folder:

```powershell
Set-ExecutionPolicy -Scope Process Bypass
.\install.ps1
```

This installs the `OpenG15` service and a Start Menu shortcut. The installer stops if Alienware
Command Center or tcc-g15 is running; close or uninstall them first. `.\uninstall.ps1` removes
everything again (`-Purge` also removes saved settings, history and rules from `C:\ProgramData\OpenG15`).
On Windows, OpenG15 talks to the same Dell firmware interface (AWCC WMI) that Alienware Command
Center uses; no driver is installed. The service also uses Dell's native agentless BIOS WMI interface for charge limits,
keyboard brightness, backlight timeouts and Fn Lock. These controls require the corresponding firmware
attributes and no Admin or System BIOS password. Windows CPU power presets use the active power
plan's maximum processor frequency settings for AC and battery. Uninstall restores the original caps.

## What it does

- **Five modes, one click.** Silent, Balanced, Gaming, Render / 3D and Battery. Each has its own fan
  curve with a noise ceiling: Balanced stays around 39 dB until the laptop really needs more.
- **Your own modes.** Duplicate a mode, give it a name and an emoji, drag the curve points. It
  appears on the home screen and in the tray next to the built-in ones.
- **No fan pumping.** Fans speed up quickly and slow down gently. Two optional holds: *Steady* ignores
  small temperature dips; *Predictive* keeps the speed while the CPU load lasts.
- **Automatic switching.** Blender, FreeCAD, DaVinci Resolve, Kdenlive, OBS → Render / 3D;
  Steam games and gamescope → Gaming; unplugged → Battery. Your choice comes back 15 seconds after
  they close. See [Rules](#rules).
- **Battery care.** Battery health and charge cycles, plus a charge limit (50–60 %,
  75–80 %, a custom range or full charge) on Linux and Windows with supported firmware.
- **Lower refresh rate on battery (Windows).** In Settings, opt in to 60 Hz (or the lowest
  supported rate of at least 48 Hz) on the internal display and its highest rate on AC power.
- **Keyboard light and Fn Lock.** Set separate backlight timeouts on AC and on battery, and Fn Lock
  on Linux and Windows with supported firmware, including off/dim/bright keyboard illumination. Windows
  timeout and Fn Lock changes show a restart-required note until the service restarts. Windows brightness
  changes use the BIOS-reported illumination setting; immediate physical effect is pending device testing.
- **CPU power presets.** On Windows, Silent caps CPU frequency at 3000 MHz on AC and battery,
  including both processor efficiency classes when available. Balanced restores the original caps
  for each class and Max removes the caps. Performance displays the fast-core cap. Linux uses
  sustained CPU power limits.
- **G-Mode.** One click (or the tray) for full fan speed; turn it off to return to your mode.
- **Honest readings.** A sleeping NVIDIA GPU is shown as *asleep*, not as the 30 °C placeholder the
  firmware reports, and OpenG15 never wakes it just to read a number.
- **Health history and cooling trend.** View the last 24 hours, 7 days or 30 days of CPU/GPU
  temperatures, CPU package power (where available) and fan speed. The service records one sample
  per minute in a local binary ring of up to 1,036,800 bytes (about 1 MB), with gaps for missing
  readings and sleeping GPUs. Use `openg15d history 24h` for the text view. Data stays on this
  computer, survives restarts and is removed by uninstall with purge. The passive cooling trend
  compares the first 14 days of retained history with up to the latest 14 non-overlapping days,
  using the same active fan mode (G-Mode is its own class). Each window needs at least 60 loaded
  minutes (AC, CPU package ≥35 W for at least three consecutive minute samples) and 15 idle
  minutes (AC, CPU package ≤15 W). The comparison estimates the temperature above each window's
  idle baseline per additional watt above idle power and reports a warning for a rise of at least
  5 °C at 35 W. The trend
  is an estimate affected by airflow, ambient conditions and workload. It requires CPU power
  readings, currently available on Linux. No benchmark or extra GPU query is run.
- **GPU activity (Linux).** Health shows NVIDIA power, core clock, VRAM, utilisation and the names of
  apps with compute or graphics contexts while the GPU is awake. Sleeping GPUs show *asleep*.
  Readings use the installed NVIDIA driver’s NVML library and are requested only while viewing Health.
  Health also shows the GPU power limit and warns when a low limit or sustained throttling suggests
  a low-power adapter lock.
- **Dynamic Boost (Linux).** Enable higher GPU power on AC in Performance when `nvidia-powerd.service`
  is installed. The service stops the NVIDIA power daemon on battery because it can keep the GPU awake.
- **Stays in charge.** If AWCC, tcc-g15 or NBFC is also running, the home screen says so. If the
  firmware resets the fan profile (after sleep, or when the display turns off), OpenG15 sets it again.
- **Safe by design.** On Linux it uses only the kernel's `alienware-wmi` interface. If the service stops or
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
| Dell G15 5530 on Windows 11 | tested (fan modes, custom modes, rules, tray, battery health, charge limit, keyboard timeouts, Fn Lock, G-Mode, CPU frequency presets, refresh rate on battery, keyboard brightness setting). Visible keyboard brightness change not yet confirmed by eye. |

Requirements: Linux kernel with `alienware-wmi` thermal support (`ls /sys/class/platform-profile/`
shows a profile and `openg15d status` lists fans), systemd. Windows: the Dell AWCC WMI interface
(`openg15d.exe status` in an administrator PowerShell lists fans). BIOS controls also require
`root\dcim\sysman\biosattributes` and a confirmed unset Admin and System password in
`root\dcim\sysman\wmisecurity`.

## Privacy and security

Nothing leaves your computer; there is no network code. The background service runs as root because
fan control files are root-only. On Windows it runs as LocalSystem. In addition to fan controls
and configuration, it writes the supported battery, keyboard and CPU power settings. Windows BIOS
writes are limited to `PrimaryBattChargeCfg`, `CustomChargeStart`, `CustomChargeStop`,
`KeyboardIllumination`, `KbdBacklightTimeoutAc`, `KbdBacklightTimeoutBatt` and `FnLock`.
Windows CPU presets use the native power-management API and store original values per power plan. The window
runs as you and talks to the service through a local socket or named pipe. Details in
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
openg15d get                           # status from the running service (no root)
openg15d history 24h                   # CPU/GPU, power and fan history (24h, 7d, 30d)
sudo openg15d keys --seconds 20       # Linux: Dell/Alienware hotkey events only
openg15d run --dry-run --seconds 60    # decide but do not write to the hardware
openg15 --demo                         # UI with made-up readings
openg15 --hidden                       # start in the system tray
openg15 --lang de                      # language for this run (auto, en, tr, de, es, pl, fr, it, pt_BR, ru, uk, ja, zh_CN, ko, nl, cs)
```

`keys` opens the dedicated Dell WMI hotkeys, Dell Privacy Driver and Alienware input devices read-only.
It prints Linux key codes, names and values for the requested duration (20 seconds by default).

Settings file (`/var/lib/openg15/settings`), rules file format and the socket protocol are the
public interface of 0.x; see [docs/fan-noise.md](docs/fan-noise.md) for how the curves were chosen.

On Linux, CPU power presets are unavailable while thermald manages the limits. If the laptop
firmware reverts a preset, OpenG15 disables power presets and records the result in
`/var/lib/openg15/power-managed`. To allow a new probe, stop the OpenG15 service, delete that file,
and start the service again. G-Mode remains available.

## Troubleshooting

- **Hardware interface unavailable.** Run the bundled `openg15d status` (Windows: `.\openg15d.exe status` in an administrator PowerShell).
  OpenG15 needs the `alienware_wmi` hwmon device under `/sys/class/hwmon` and the
  `alienware-wmi` platform profile under `/sys/class/platform-profile` on Linux, or
  the `root\WMI:AWCCWmiMethodFunction` WMI interface with supported fans on Windows.
  The installer prints the failure reason and stops. If you want to test on a new model,
  [report your hardware](https://github.com/Berkayr/OpenG15/issues/new?template=hardware_report.yml).
  You can install anyway using `--force` (`-Force` on Windows). If detection fails,
  the service stays running to report the reason, with hardware controls disabled.
  Restart the service after resolving the detection problem.
- **Service installed, but not reachable.** Run `sudo systemctl start openg15d` on Linux
  or `Start-Service OpenG15` in an administrator PowerShell on Windows.
- **Service not installed.** Follow the installation instructions for [Linux](#install-linux)
  or [Windows](#install-windows-1011). OpenG15 enables controls once the service is reachable.
- **power-profiles-daemon conflict (Linux).** Both services write the thermal profile.
  To use OpenG15, run `sudo systemctl disable --now power-profiles-daemon` before installing.
  The desktop's own power-mode menu will disappear while OpenG15 is installed.
  Uninstalling OpenG15 does not automatically re-enable power-profiles-daemon.
  To restore it after uninstalling, run `sudo systemctl enable --now power-profiles-daemon`.

## FAQ

**Will it damage my laptop?** It cannot set anything the firmware does not already offer; it only
chooses between the firmware's profiles and fan boost levels. Emergency full speed is always on.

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

# Roadmap

Measurements below are from the reference machine: Dell G15 5530, i9-13900HX, RTX 4060 Laptop.
Nothing here is promised; order may change.

## 0.1 (first public release, Linux and Windows)
- Five one-click modes (Silent, Balanced, Gaming, Render / 3D, Battery), each with its own fan curve
  and a noise ceiling ([fan-noise.md](fan-noise.md)); custom modes with name, emoji and a drag-point
  curve editor.
- Smooth fan control: quick up, slow down, optional "steady" and "predictive" holds; emergency full
  speed at 95 °C.
- Automatic switching by running app (Blender, DaVinci Resolve, Steam games, …) and by power source;
  app rules editable in the app.
- Live sensors and a 10-minute history (a sleeping NVIDIA GPU is shown as asleep, never woken); G-Mode.
- Warning when another fan controller (AWCC, tcc-g15, NBFC, …) is running; settings the firmware resets
  (sleep, display off) are re-applied.
- Linux: NVIDIA GPU power, core clock, VRAM, utilisation and compute/graphics process names in Health,
  queried through NVML only while the GPU is runtime-active. Health also shows enforced and maximum
  power limits and detects the low-power "laptop mode" GPU lock (Dell KB 000215120).
- Linux: NVIDIA Dynamic Boost toggle on AC power, automatically suspending the power daemon on battery.
- Linux: battery health, charge limit, keyboard light and timeouts, Fn Lock, CPU power presets (where
  neither thermald nor the firmware owns the limits).
- Windows 10/11: AWCC WMI backend (no driver), Windows service, battery health; charge limit, keyboard
  timeouts and Fn Lock through Dell's built-in BIOS WMI (no Dell software needed).
- Windows: optional lower internal-display refresh rate on battery, highest rate on AC power.
- Tray icon, start with the system, 15 languages.
- systemd service and PowerShell install/uninstall scripts.

## Next
| Feature | What it does | Linux | Windows |
|---|---|---|---|
| G key | Toggle G-Mode with the laptop's G key | Dell WMI hotkey event | AWCC |
| Plug/unplug actions | Change mode, keyboard light, display refresh rate on AC change (Linux refresh rate only) | sysfs + desktop session | BIOS / service |
| Keyboard brightness on Windows | Off / dim / bright | — | `KeyboardIllumination` BIOS attribute |

## Later: performance (measured on the reference machine)
| Feature | Measurement |
|---|---|
| GPU overclock preset with a stability test first | core +150 / memory +1500 MHz: 30.3 → 32.0 TFLOPS, 227 → 249 GB/s, Blender OptiX 3245 → 3439, no errors |
| CPU long-term power limit (PL1, RAPL) | PL1 85 W: same work, less heat (5.61 → 5.99 GFLOPS/W); 55 W quiet preset |
| Windows CPU frequency cap | `PROCFREQMAX` 4500 MHz: CPU 57 W / 83 °C → 36 W / 71 °C, no difference in games |

## Later: care and health
- Thermal paste health check: same load once a month, °C per W trend, "time to clean / repaste".
- Idle fan on/off fix: steady low speed instead of the fan starting and stopping every few minutes.
- Windows GPU readings and GPU sleep checker, once a reliable non-waking power-state check is verified.
- Local temperature and power history.
- Keyboard light colours and per-app colours.

## Principles
- Only interfaces the vendor or kernel exposes (ACPI/WMI, sysfs, NVML, power plans). No direct EC
  writes, no kernel driver on Windows.
- Temporary fan-control changes are undone when the service stops or crashes. User settings persist.
- No code copied from GPL or unclear-licence projects; behaviour is re-implemented from documentation.

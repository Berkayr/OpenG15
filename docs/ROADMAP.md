# Roadmap

The first release is 0.1.0. See the [README](../README.md#features) for the current
Linux and Windows feature matrix. Future work is exploratory.

## Next

- G key: toggle G-Mode from Dell's hardware hotkey on supported models.
- Configurable plug/unplug actions for the keyboard light and other settings, and
  optional refresh-rate switching on additional Linux desktops.

## Later

- Improve fan behaviour at idle, where firmware may cycle the fans on and off.
- Windows NVIDIA GPU activity and sleep reporting, once a reliable non-waking
  power-state check is verified.
- GPU overclock presets with stability testing, subject to supported vendor interfaces.
- Keyboard light colours and per-app colours on supported hardware.
- Test more Dell G-series models.

## Principles

- Use kernel and vendor interfaces (ACPI/WMI, sysfs, NVML and power plans).
- Restore temporary fan-control changes on orderly service shutdown. User settings persist.
- Reimplement behaviour from documentation and respect third-party licences.

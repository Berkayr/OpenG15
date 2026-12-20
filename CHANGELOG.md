# Changelog

All notable changes are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project uses
[Semantic Versioning](https://semver.org/).

The initial public release, 0.1.0, includes fan modes and custom curves, Smart switching,
tray controls, battery and keyboard settings, CPU power presets, local health history,
Linux NVIDIA telemetry and Dynamic Boost, Windows battery refresh-rate switching, and
14 translations in addition to English. Release Please generates the versioned entry
when the first release PR is prepared.

## 0.1.0 (2026-12-20)


### Added

* 30-day local temperature and power history with a passive cooling-health trend ([452a220](https://github.com/Berkayr/OpenG15/commit/452a220c424de85f4492af19cf338048d866db6b))
* add Windows support through the Dell AWCC WMI interface ([b59d34e](https://github.com/Berkayr/OpenG15/commit/b59d34eaf8f9a706757913f65f6884eefc348452))
* charge limit, keyboard timeouts and Fn Lock on Windows through Dell BIOS WMI ([ca1c621](https://github.com/Berkayr/OpenG15/commit/ca1c62106c64951a61f40776a644ddf9bdf41fa9))
* clear first-run guidance, hardware check in the installers, no crash loop on unsupported hardware ([b2dd1c9](https://github.com/Berkayr/OpenG15/commit/b2dd1c9cc19d39db1d6b7d3e27429913f3a4773e))
* custom fan modes, editable app rules and a visible Manual/Smart switch ([5761b30](https://github.com/Berkayr/OpenG15/commit/5761b3067a5a3f0b5eff9cf43e9a35ab50b2e9ad))
* G key toggles G-Mode, firmware G-Mode, frequency-cap CPU presets on Linux ([12500e9](https://github.com/Berkayr/OpenG15/commit/12500e939335a517db6317036fa7447073de602c))
* initial OpenG15 control center for Dell G15 laptops ([a3f2afb](https://github.com/Berkayr/OpenG15/commit/a3f2afbe44fd3b0c78a69a9816131203a500ed1a))
* **linux:** GPU power limit, low-power lock warning, Dynamic Boost on AC switch ([ed39c8d](https://github.com/Berkayr/OpenG15/commit/ed39c8d5e43990a2e66a15cdfd7278e185232b0d))
* **linux:** GPU power, clock, VRAM, load and the apps keeping it awake, read without waking a sleeping GPU ([929567f](https://github.com/Berkayr/OpenG15/commit/929567ffa344470f1aca8dc15f79f13498aa0fb1))
* Performance, Health and Keyboard lights pages ([caa8d36](https://github.com/Berkayr/OpenG15/commit/caa8d361595319536e4e7893d2ee3cbdcf40e837))
* ten more languages, correct CPU power presets and tray state sync ([4a29d4c](https://github.com/Berkayr/OpenG15/commit/4a29d4c8a6e868fa83220f2c516c5fee258ef84b))
* test every control, warn about other fan controllers, add get and keys commands ([6bf753f](https://github.com/Berkayr/OpenG15/commit/6bf753fa35fcb9a859aa4bb4d48c5b243c29bfeb))
* toggle G-Mode from a keyboard shortcut (desktop action, Start Menu shortcut, CLI) ([1352dde](https://github.com/Berkayr/OpenG15/commit/1352dde369a188b4f8aaeca4b50a7fe37923a727))
* tray icon, start with the system and review fixes ([559e873](https://github.com/Berkayr/OpenG15/commit/559e873da58d733920ecdbaf80a9b9d8887c57c0))
* **ui:** lower the refresh rate on battery on KDE Plasma (kscreen-doctor) ([01929c2](https://github.com/Berkayr/OpenG15/commit/01929c25405f43877d6c8be31b4d58d0ff0fe8ae))
* **windows:** keyboard brightness, G-Mode and CPU frequency presets (both core classes on hybrid CPUs) ([a65f9bb](https://github.com/Berkayr/OpenG15/commit/a65f9bb7a42b609653ca25731faeb702da5d3b3e))
* **windows:** lower the internal panel refresh rate on battery, restore it on AC ([634ab62](https://github.com/Berkayr/OpenG15/commit/634ab620e1a692f87049e1c80d6ec1f294da7c84))


### Fixed

* **ci:** keep LF in Linux packaging files on Windows checkouts ([0732296](https://github.com/Berkayr/OpenG15/commit/0732296ed470830c2e0a8e244cbc71da806c680e))
* **cli:** exit cleanly when get or history output is piped into a closed reader ([6525dc0](https://github.com/Berkayr/OpenG15/commit/6525dc014596ad18053ad7b5368df111e5bce28f))
* detect firmware- and thermald-managed CPU power, accept CRLF requests, fit the window at high DPI, Windows battery health ([4f71b29](https://github.com/Berkayr/OpenG15/commit/4f71b2998e1c6a0e55097dc85c2d9cdc6485e233))
* **fan:** settle under a rippling game load instead of pumping the fan ([f5c0152](https://github.com/Berkayr/OpenG15/commit/f5c0152c7b068755a17511bca96fd0e693193908))
* harden the privileged service, IPC transports and installers against local attackers ([ba1414a](https://github.com/Berkayr/OpenG15/commit/ba1414a0e643c8a929147f559561dbac2dcc8278))
* show a sleeping GPU as asleep and re-apply fan settings the firmware resets ([38fd859](https://github.com/Berkayr/OpenG15/commit/38fd8595eaca3cfe522f58b4309f2d43521dec14))
* **ui:** center sidebar icons and set the Linux app id so the window shows the OpenG15 icon ([57525ac](https://github.com/Berkayr/OpenG15/commit/57525acc5aef434cd2287f5afe57dfa03ea9defd))
* uninstall closes the UI, removes the startup entry and restores a lowered refresh rate ([df82176](https://github.com/Berkayr/OpenG15/commit/df821768d12ebe0d953448bb0cf17abcbbcd477c))

## [Unreleased]

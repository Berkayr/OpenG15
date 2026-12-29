# Changelog

All notable changes are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project uses
[Semantic Versioning](https://semver.org/).

The initial public release, 0.1.0, includes fan modes and custom curves, Smart switching,
tray controls, battery and keyboard settings, CPU power presets, local health history,
Linux NVIDIA telemetry and Dynamic Boost, Windows battery refresh-rate switching, and
14 translations in addition to English. Release Please generates the versioned entry
when the first release PR is prepared.

## [0.2.0](https://github.com/Berkayr/OpenG15/compare/v0.1.0...v0.2.0) (2026-12-29)


### Added

* charge to 100% once and return to the charge limit ([6c32e97](https://github.com/Berkayr/OpenG15/commit/6c32e971ba9ccc192a8a1d18d74dd5d48756c231))
* **cli:** export and import modes, rules and fan options ([a2ec5f1](https://github.com/Berkayr/OpenG15/commit/a2ec5f130849622ee37f6e1a4fc43879d91d19ed))
* **cli:** select a mode and switch Smart from the command line ([15aeafc](https://github.com/Berkayr/OpenG15/commit/15aeafc6da4a2e0a5396a05e68cda589ef668e64))
* **fans:** add precise fan curve point controls ([21231c9](https://github.com/Berkayr/OpenG15/commit/21231c96184c124df310f979d3dd424f7e49b250))
* **health:** show battery power draw and time left on Linux ([6c11b21](https://github.com/Berkayr/OpenG15/commit/6c11b2118b0e3907ebd8291f9a12f1d3700fbf2f))
* **history:** show local time of temperature peaks ([ca13b11](https://github.com/Berkayr/OpenG15/commit/ca13b113a89a0d9a1e6b204ea0a09abd5f33146e))
* **history:** show recorded peaks and export CSV ([52533fb](https://github.com/Berkayr/OpenG15/commit/52533fb62e815c0c34ebf6741daf59d1ed4f5534))
* list the apps that used the GPU in the last 24 hours ([c27f073](https://github.com/Berkayr/OpenG15/commit/c27f073fdbab9530500a92c2f0931c04e10607d5))
* **rules:** allow changing automatic rule priority ([e56e4f8](https://github.com/Berkayr/OpenG15/commit/e56e4f8989f53e450689e5f1ad9d73ace5391ad2))
* **rules:** apply the battery rule only below a chosen charge ([f6df2a0](https://github.com/Berkayr/OpenG15/commit/f6df2a04a3964664e6646e24c88c9bc67eb60591))
* **rules:** filter running apps when adding Smart rules ([c07f710](https://github.com/Berkayr/OpenG15/commit/c07f710e86f346e089dd68f5517e6efb95fcd478))
* run the silent CPU preset on battery ([e6c59f3](https://github.com/Berkayr/OpenG15/commit/e6c59f3910234bba3031385cc3a6593e66d209f0))
* show a notification when the G key or Smart changes the mode ([d5992d4](https://github.com/Berkayr/OpenG15/commit/d5992d4b6dd0e41df10c8349ed5b40fb4940fda9))
* **status:** print the fastest CPU core clock on Linux ([5eec473](https://github.com/Berkayr/OpenG15/commit/5eec47389a08dcea5339f10855efe65e01a12445))
* turn G-Mode off when unplugged ([a3019f1](https://github.com/Berkayr/OpenG15/commit/a3019f11cdab5efbde51530e824da50978c0e28f))
* turn the keyboard light off on battery ([4fc9437](https://github.com/Berkayr/OpenG15/commit/4fc9437f59bc402366cbf24f5cc238dcea538054))
* **ui:** lower the refresh rate on battery on GNOME, Sway and Hyprland ([b09131f](https://github.com/Berkayr/OpenG15/commit/b09131f1eb703d307a15f1d7d600d5d3ed5bd6fa))
* **ui:** say when the CPU sensor is lost ([7d70547](https://github.com/Berkayr/OpenG15/commit/7d705477b52f8c0a10a03c4a01ef7135206cad5d))
* **ui:** show the on-battery changes in one card ([81f34ba](https://github.com/Berkayr/OpenG15/commit/81f34ba39c2545609b880172580d38d6649587a7))


### Fixed

* **battery:** keep a one-time charge request across a service restart ([f87bf0f](https://github.com/Berkayr/OpenG15/commit/f87bf0f685d93a3a30a91433a7c5ba075f102820))
* **ipc:** allow info replies longer than 256 bytes ([12215d0](https://github.com/Berkayr/OpenG15/commit/12215d01b9525d85e88bf9a3833156358c28b005))
* **linux:** stop outdated tray processes during uninstall ([9848ebe](https://github.com/Berkayr/OpenG15/commit/9848ebee425d5792c9653a7826b82abe03ffffdb))
* preserve battery actions and honor notification settings ([8667a8a](https://github.com/Berkayr/OpenG15/commit/8667a8a36ab4b307c23df11ccc63a800865a5a36))
* **service:** run the fans at full speed when the CPU sensor is lost ([1f012f8](https://github.com/Berkayr/OpenG15/commit/1f012f8987dd5621b26856f9ae1040c0d93b33af))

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

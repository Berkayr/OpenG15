# Security policy

OpenG15 is in pre-1.0 development; fixes go to the latest version.

Please report vulnerabilities privately through **Security → Advisories → Report a vulnerability** on
GitHub.

## Privileges and local access

- The Linux service runs as root to access the kernel thermal, battery, keyboard, firmware and
  CPU power interfaces. It writes the `alienware-wmi` platform profile and fan boost, charge
  thresholds/type, CPU frequency caps (`scaling_max_freq`), keyboard brightness, supported keyboard
  timeouts and Fn Lock. System-wide data is stored in `/var/lib/openg15` (including saved
  settings, modes, history and CPU frequency recovery state) and `/etc/openg15/rules`. The systemd unit allows
  atomic replacements in the configuration directories. The service checks ownership and permissions
  of the installed directories and data files before opening them.
- The Windows service runs as LocalSystem. It controls fans through Dell AWCC WMI and stores
  settings, modes, rules, history and the CPU power backup in the administrator/System-protected
  `C:\ProgramData\OpenG15` directory. The installer creates its protected ACL atomically
  and rejects existing untrusted ownership, ACLs and links. The service checks the data ACL itself.
- The unprivileged UI uses `/run/openg15/openg15d.sock` (writable by every local user)
  or the local-only named pipe `\\.\pipe\openg15d` (authenticated users). Any such local
  user can read service status and change supported controls, fan modes, custom curves,
  automatic switching rules and hardware settings, including Dynamic Boost on Linux.
- IPC accepts lines of at most 256 bytes with a two-second read deadline. Names, icons,
  curve points, mode IDs, rule counts, charge ranges, power presets and supported timeout
  values are validated. Requests cannot specify filesystem paths. Four connection workers share
  a serialized request handler and a global budget of twenty requests per second (burst 40).
  Busy or excessive requests receive errors. Windows BIOS write replies have a 30-second
  deadline, with at most one outstanding WMI write transaction. The operating system or firmware
  may continue a timed-out operation.
- The Windows pipe reserves its first instance exclusively, rejects remote clients, and gives
  authenticated users only client access (no create-instance right). The bundled client requests
  identification-only security QoS and verifies the default pipe owner is System or Administrators.
  Third-party Windows clients must request explicit read/write rights excluding
  `FILE_CREATE_PIPE_INSTANCE` (`0x12019b`). Generic write access is denied.
- Local users are trusted to choose machine-wide settings. A hostile local user can still consume
  the shared request budget or all connection slots, spoof process names used by automatic rules,
  or repeatedly change permitted controls. On Windows a squatter can prevent service startup by
  reserving the pipe name while the service is down. The service fails closed in this case.
  Hardware and service availability under sustained local attack are outside the access model.
- Privileged installations and removals require a trusted release and administrator-controlled
  binaries and directories. Alternate paths passed to a privileged foreground daemon must also
  be administrator-controlled. Per-user uninstall cleanup uses the invoking account's privileges
  on Linux and a limited scheduled task on Windows, including display restoration. Windows cleanup
  requires a non-elevated token and rejects reparse points in the profile configuration.

## Hardware changes

- The Linux service runs `systemctl` with fixed arguments to check known fan controllers,
  and the `nvidia-powerd.service` unit. Its only system service changes are enabling,
  disabling, starting or stopping that NVIDIA unit. Enablement is persisted by systemd.
  The service stops the enabled unit on battery. Systemctl calls have bounded execution times.
  No request text reaches a command line.
- Windows BIOS writes use the native Dell `BIOSAttributeInterface.SetAttribute` method for
  `PrimaryBattChargeCfg`, `CustomChargeStart`, `CustomChargeStop`, `KeyboardIllumination`,
  `KbdBacklightTimeoutAc`, `KbdBacklightTimeoutBatt` and `FnLock`. Both Admin and System BIOS
  passwords must be confirmed unset. Writes are validated against a successful BIOS snapshot
  at most 60 seconds old, refreshed after writes and every five minutes. The service never
  requests or stores passwords. Values must match the request vocabulary and firmware
  options or integer bounds. Multi-attribute writes attempt to roll back completed changes
  in reverse order on failure.
- Windows CPU presets write the active scheme's `PROCFREQMAX` and, when available,
  `PROCFREQMAX1` AC/DC indices through the native power API. Original values per changed
  scheme are saved before writing and restored on uninstall.
- On orderly shutdown or a handled controller error the service attempts to restore the
  firmware balanced profile and default fan control, and on Linux the original frequency caps
  when it still owns them. Caps are journaled before writes, including for newly online CPU
  policies. Externally changed caps are left alone. Uninstall retries pending recovery before
  removing the journal. RAPL is read-only except for one-time recovery of an interrupted legacy
  PL1 transition. An abrupt termination or power loss can interrupt cleanup.
  The installed service managers restart failed services. User battery and keyboard
  settings persist.

## Data

- The Linux G key listener opens only evdev devices advertising `KEY_PERFORMANCE`, read-only
  and without grabbing them. It handles only that key's press events and does not log, store
  or forward other keys. The explicit `keys` diagnostic also reads Dell/Alienware dedicated
  hotkey devices; devices advertising `KEY_PERFORMANCE` are filtered to that code.
  The Windows UI registers the single F17 hotkey in the interactive session.

- History stores up to 43,200 minute records (1,036,800 bytes) of wall time, temperatures,
  CPU package power, fan speed, mode and power source. The Linux file has mode 0600; the
  Windows file inherits the administrator/System ACL. Local IPC exposes read-only aggregates
  through `history range=24h|7d|30d`, bounded to 16 KiB including newline. IPC cannot change
  or delete history.
- Smart switching reads process names with bounded scans. Linux additionally reads up to 64 KiB
  of Steam's launcher command line and `/sys/class/power_supply`; Windows checks executable paths to identify Steam games.
  The Linux GPU request uses the installed NVIDIA driver
  only while the GPU is runtime-active. It exposes NVIDIA compute/graphics process names
  (executable basenames or `/proc/*/comm`) to local users. GPU replies are bounded to 16 KiB
  including newline.
- OpenG15 has no telemetry or remote service. Clicking documentation or reporting links
  opens the default browser.

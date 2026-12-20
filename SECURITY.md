# Security policy

OpenG15 is in pre-1.0 development; fixes go to the latest version.

Please report vulnerabilities privately through **Security → Advisories → Report a vulnerability** on
GitHub, not in public issues.

## Security model

- `openg15d` runs as root because thermal profiles and fan boost are root-only sysfs files. It only
  writes `platform_profile`, the `alienware-wmi` fan boost files, battery charge thresholds/type, Intel RAPL package power limits, Dell keyboard brightness and the three supported firmware attributes (keyboard timeouts and Fn Lock), and the configuration files
  `/var/lib/openg15/settings`, `/var/lib/openg15/modes`, `/var/lib/openg15/history` and `/etc/openg15/rules`.
  The installed systemd unit allows atomic replacements in these configuration directories.
- The UI runs as the user and talks to the service through `/run/openg15/openg15d.sock`. The socket is
  writable by every local user, like `power-profiles-daemon`: any local user can change the fan mode
  and fan options, create or delete custom fan modes, edit automatic switching rules, and change supported battery, CPU power and keyboard settings, including Dynamic Boost on Linux.
  Requests have a 256-byte line limit and a two-second read deadline. The service validates
  names, icons, curve points, mode IDs, rule counts, charge threshold ranges, power presets and firmware-supported timeout values before saving. Requests cannot specify
  filesystem paths.
- The history file contains up to 43,200 minute records (1,036,800 bytes) of wall time, temperatures,
  CPU package power, fan speed, mode and power source. On Linux it is created with mode 0600;
  on Windows `C:\ProgramData\OpenG15\history` is protected by the administrator/System ACL.
  Local IPC exposes read-only aggregates through `history range=24h|7d|30d`, bounded to 16 KiB
  including the newline. Requests cannot change or delete history.
- The service reads `/proc/*/comm` (and `cmdline` of Steam's launcher) to switch modes by app, and
  `/sys/class/power_supply` for the power source. On Linux, the read-only `gpu` request uses the installed
  NVIDIA driver only while the GPU is runtime-active. It exposes process names to local users from
  NVIDIA compute/graphics process lists (executable basenames or `/proc/*/comm`), with no full paths
  or command-line arguments. GPU replies are bounded to 16 KiB including the newline. Nothing leaves
  the computer; there is no network code.
- The service never starts a shell. The only program it runs is `systemctl` with fixed arguments
  (`list-units --type=service --state=active` to warn about other fan controllers and
  `is-active thermald.service`). On Linux it also checks the fixed `nvidia-powerd.service` unit
  (`show --property=LoadState --value`, `is-active`, `is-enabled`) and runs `enable --now`,
  `disable --now`, `enable`, `start` or `stop` on that unit only. Enablement is persisted by systemd,
  and the service stops the enabled unit on battery. No request text reaches a command line.
- On stop or error the firmware `balanced` profile, fan boost 0 and initial RAPL limits are restored.
- On Windows, the service runs as LocalSystem and controls fans through the Dell AWCC WMI
  interface. It also writes seven attributes via the native Dell `BIOSAttributeInterface.SetAttribute`
  method: `PrimaryBattChargeCfg`, `CustomChargeStart`, `CustomChargeStop`,
  `KeyboardIllumination`, `KbdBacklightTimeoutAc`, `KbdBacklightTimeoutBatt` and `FnLock`. The service checks that both Admin
  and System BIOS passwords are unset and validates writes against a successful BIOS snapshot at most
  60 seconds old. It refreshes the snapshot after writes and every five minutes, and never requests
  or stores passwords. Values must match the service's bounded request vocabulary and the firmware's
  reported options and integer bounds. Multi-attribute writes attempt to restore completed changes
  in reverse order on failure. The local-only named pipe `\\.\pipe\openg15d` grants authenticated users equivalent
  IPC access, with the same request limit and read deadline. BIOS write replies have a 30-second
  deadline to allow for synchronous WMI operations. CPU presets write only the active scheme's
  `PROCFREQMAX` and, when available, `PROCFREQMAX1` AC/DC indices through the native Windows power API.
  Original values for each setting of each changed scheme are saved before writing and restored on
  uninstall. Settings, custom modes, rules, history and the `power-frequency` backup are stored in the administrator-protected `C:\ProgramData\OpenG15` directory.

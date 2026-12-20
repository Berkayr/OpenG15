# Security policy

OpenG15 is in pre-1.0 development; fixes go to the latest version.

Please report vulnerabilities privately through **Security → Advisories → Report a vulnerability** on
GitHub, not in public issues.

## Security model

- `openg15d` runs as root because thermal profiles and fan boost are root-only sysfs files. It only
  writes `platform_profile` and the `alienware-wmi` fan boost files, and its own state file
  `/var/lib/openg15/settings`.
- The UI runs as the user and talks to the service through `/run/openg15/openg15d.sock`. The socket is
  writable by every local user, like `power-profiles-daemon`: any local user can change the fan mode
  and the two fan options, nothing else. Requests are one short line, strictly parsed; anything else
  gets an error.
- The service reads `/proc/*/comm` (and `cmdline` of Steam's launcher) to switch modes by app, and
  `/sys/class/power_supply` for the power source. Nothing leaves the computer; there is no network code.
- On stop or error the firmware `balanced` profile and fan boost 0 are restored.

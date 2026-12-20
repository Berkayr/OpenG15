#!/bin/sh
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH

force=false
case $# in
    0) ;;
    1) if [ "$1" = --force ]; then
           force=true
       else
           echo "Usage: $0 [--force]" >&2
           exit 2
       fi ;;
    *) echo "Usage: $0 [--force]" >&2; exit 2 ;;
esac
if [ "$(id -u)" != 0 ]; then
    echo "Run this installer as root." >&2
    exit 1
fi

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
bin_dir=$script_dir
if [ ! -x "$bin_dir/openg15d" ] || [ ! -x "$bin_dir/openg15" ]; then
    bin_dir=$script_dir/../../target/release
fi
if [ ! -x "$bin_dir/openg15d" ] || [ ! -x "$bin_dir/openg15" ]; then
    echo "Build both release binaries or place them next to install.sh." >&2
    exit 1
fi

if reason=$("$bin_dir/openg15d" status 2>&1); then
    :
else
    echo "OpenG15 hardware check failed:" >&2
    printf '%s\n' "$reason" >&2
    echo "Report your hardware: https://github.com/Berkayr/OpenG15/issues/new?template=hardware_report.yml" >&2
    if [ "$force" = false ]; then
        echo "Use --force to install anyway." >&2
        exit 1
    fi
fi

active_units=$(systemctl list-units --state=active --no-legend --no-pager --plain)
conflicts=$(printf '%s\n' "$active_units" | awk '$1 ~ /^(power-profiles-daemon|tuned-ppd|tuned)\.service$/ {print $1}')
# ubuntu-fan.service is Ubuntu's FAN overlay network, not a fan controller.
possible=$(printf '%s\n' "$active_units" | awk 'tolower($1) ~ /fan/ && $1 != "ubuntu-fan.service" {print $1}')
if [ -n "$conflicts" ]; then
    echo "Conflicting active services:" >&2
    printf '%s\n' "$conflicts" >&2
fi
if [ -n "$possible" ]; then
    echo "Active units (possible conflict):" >&2
    printf '%s\n' "$possible" >&2
fi
if [ -n "$conflicts" ]; then
    echo "Stop these services before installing OpenG15." >&2
    if printf '%s\n' "$conflicts" | awk '$1 == "power-profiles-daemon.service" { found=1 } END { exit !found }'; then
        echo "sudo systemctl disable --now power-profiles-daemon" >&2
        echo "The desktop's own power-mode menu will disappear while OpenG15 is installed." >&2
        echo "Uninstalling OpenG15 does not automatically re-enable power-profiles-daemon." >&2
    fi
    exit 1
fi
if [ -n "$possible" ] && [ "$force" = false ]; then
    echo "Stop conflicting units or confirm with --force if they are safe." >&2
    exit 1
fi

if [ -L /etc/openg15 ] || { [ -e /etc/openg15 ] &&
    { [ ! -d /etc/openg15 ] || [ "$(stat -c %u /etc/openg15)" != 0 ] ||
      [ "$(find /etc/openg15 -maxdepth 0 -perm /022 -print)" ]; }; }; then
    echo "Unsafe service configuration directory: /etc/openg15" >&2
    exit 1
fi

install -Dm755 "$bin_dir/openg15d" /usr/local/bin/openg15d
install -Dm755 "$bin_dir/openg15" /usr/local/bin/openg15
install -Dm644 "$script_dir/openg15d.service" /etc/systemd/system/openg15d.service
install -Dm644 "$script_dir/openg15.desktop" /usr/local/share/applications/openg15.desktop
if [ -f "$script_dir/openg15.svg" ]; then
    install -Dm644 "$script_dir/openg15.svg" /usr/local/share/icons/hicolor/scalable/apps/openg15.svg
fi
install -Dm644 "$script_dir/rules.example" /etc/openg15/rules.example
# restart, not enable --now: an upgrade must replace the daemon that is already running
systemctl daemon-reload && systemctl enable openg15d && systemctl restart openg15d

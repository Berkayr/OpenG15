#!/bin/sh
set -eu
user_path=$PATH
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH

purge=false
case $# in
    0) ;;
    1) if [ "$1" = --purge ]; then
           purge=true
       else
           echo "Usage: $0 [--purge]" >&2
           exit 2
       fi ;;
    *) echo "Usage: $0 [--purge]" >&2; exit 2 ;;
esac
if [ "$(id -u)" != 0 ]; then
    echo "Run this uninstaller as root." >&2
    exit 1
fi

# Resolve the invoking account from the system database, even under sudo.
user=${SUDO_USER:-$(id -un)}
entry=$(getent passwd "$user")
IFS=: read -r account _ uid _ _ home _ <<EOF
$entry
EOF
if [ "$account" != "$user" ] || [ "${home#/}" = "$home" ] || [ "$home" = / ]; then
    echo "Could not resolve the invoking user's home directory." >&2
    exit 1
fi

if [ -L /etc/openg15 ] || { [ -e /etc/openg15 ] &&
    { [ ! -d /etc/openg15 ] || [ "$(stat -c %u /etc/openg15)" != 0 ] ||
      [ "$(find /etc/openg15 -maxdepth 0 -perm /022 -print)" ]; }; }; then
    echo "Unsafe service configuration directory: /etc/openg15" >&2
    exit 1
fi

# Do user-controlled filesystem operations with the invoking user's privileges.
# shellcheck disable=SC2016
runuser -u "$user" -- sh -eu -c '
    is_installed_ui() {
        # Replacing the executable leaves its running process with a deleted inode.
        case $(readlink "$1" 2>/dev/null || true) in
            "/usr/local/bin/openg15"|"/usr/local/bin/openg15 (deleted)") return 0 ;;
            *) return 1 ;;
        esac
    }

    desktop_env=
    if [ "$4" != 0 ]; then
        PATH=$3
        export PATH
        for exe in /proc/[0-9]*/exe; do
            if is_installed_ui "$exe"; then
                pid=${exe#/proc/}
                pid=${pid%/exe}
                if [ -z "$desktop_env" ]; then
                    desktop_env=$(tr "\000" "\n" < "/proc/$pid/environ" 2>/dev/null | sed -nE "/^(XDG_CURRENT_DESKTOP|XDG_SESSION_TYPE|DISPLAY|WAYLAND_DISPLAY|XAUTHORITY|XDG_CONFIG_HOME|XDG_RUNTIME_DIR|DBUS_SESSION_BUS_ADDRESS|SWAYSOCK|PATH)=/p")
                fi
                kill -TERM "$pid" 2>/dev/null || true
                for _ in 1 2 3 4 5; do
                    is_installed_ui "$exe" || break
                    sleep 1
                done
                if is_installed_ui "$exe"; then
                    kill -KILL "$pid" 2>/dev/null || true
                    sleep 1
                    if is_installed_ui "$exe"; then
                        echo "Could not stop the installed OpenG15 UI." >&2
                        exit 1
                    fi
                fi
            fi
        done
    fi

    # sudo may have dropped the desktop environment. Prefer the running UI session,
    # then the desktop environment imported into the user manager if the UI was stopped.
    if [ "$4" != 0 ] && [ -z "$desktop_env" ] && [ -d "/run/user/$4" ]; then
        XDG_RUNTIME_DIR=/run/user/$4
        DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
        export XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS
        desktop_env=$(/usr/bin/systemd-run --user --quiet --wait --pipe --collect /usr/bin/env 2>/dev/null |
            sed -nE "/^(XDG_CURRENT_DESKTOP|XDG_SESSION_TYPE|DISPLAY|WAYLAND_DISPLAY|XAUTHORITY|XDG_CONFIG_HOME|XDG_RUNTIME_DIR|DBUS_SESSION_BUS_ADDRESS|SWAYSOCK|PATH)=/p")
    fi
    while IFS= read -r assignment; do
        case $assignment in
            XDG_CURRENT_DESKTOP=*|XDG_SESSION_TYPE=*|DISPLAY=*|WAYLAND_DISPLAY=*|XAUTHORITY=*|XDG_CONFIG_HOME=*|XDG_RUNTIME_DIR=*|DBUS_SESSION_BUS_ADDRESS=*|SWAYSOCK=*|PATH=*)
                export "$assignment" ;;
        esac
    done <<EOF
$desktop_env
EOF
    case ${XDG_CONFIG_HOME:-} in
        /*) config=$XDG_CONFIG_HOME ;;
        *) config=$1/.config ;;
    esac
    prefs=$config/openg15/ui.conf
    if [ -f "$prefs" ] && [ ! -r "$prefs" ]; then
        echo "Could not read the display preferences at $prefs." >&2
        exit 1
    fi
    if [ -f "$prefs" ] && grep -q "^[[:space:]]*refresh-change[[:space:]]*=" "$prefs"; then
        if [ ! -x /usr/local/bin/openg15 ] || ! /usr/local/bin/openg15 --restore-display; then
            echo "Could not restore the owned display mode. Run the uninstaller from the same desktop session with the internal panel active." >&2
            exit 1
        fi
        if [ ! -r "$prefs" ] || grep -q "^[[:space:]]*refresh-change[[:space:]]*=" "$prefs"; then
            echo "The display ownership record remains; cannot uninstall yet." >&2
            exit 1
        fi
    fi
    startup=$config/autostart/openg15.desktop
    if [ -L "$config" ] || [ -L "$config/autostart" ]; then
        echo "Skipping symlinked configuration/autostart directory." >&2
    elif [ -f "$startup" ] && [ ! -L "$startup" ] &&
         grep -Fxq "Name=OpenG15" "$startup"; then
        case $(sed -n "/^Exec=/p" "$startup") in
            "Exec=/usr/local/bin/openg15 --hidden") rm -f -- "$startup" ;;
            "Exec=openg15 --hidden")
                case $(command -v openg15 || true) in
                    ""|/usr/local/bin/openg15) rm -f -- "$startup" ;;
                esac ;;
        esac
    fi
    if [ "$2" = true ] && [ ! -L "$config" ]; then
        rm -rf -- "$config/openg15"
    fi
' sh "$home" "$purge" "$user_path" "$uid"

if [ -f /etc/systemd/system/openg15d.service ]; then
    systemctl disable --now openg15d
fi
# Recover caps left by an interrupted daemon before removing its executable or journal.
if [ -f /var/lib/openg15/settings.cpufreq ] || [ -f /var/lib/openg15/settings.rapl-firmware ]; then
    /usr/local/bin/openg15d restore-power
    rm -f /var/lib/openg15/settings.cpufreq
fi
rm -f /usr/local/bin/openg15d /usr/local/bin/openg15 \
    /etc/systemd/system/openg15d.service \
    /usr/local/share/applications/openg15.desktop \
    /usr/local/share/icons/hicolor/scalable/apps/openg15.svg \
    /etc/openg15/rules.example
systemctl daemon-reload
if [ "$purge" = true ]; then
    rm -f /etc/openg15/rules
    # Includes the local history ring, settings and custom modes.
    rm -rf --one-file-system /var/lib/openg15
fi
echo "OpenG15 uninstalled. Per-user cleanup was limited to $user's configuration; other users' homes were not touched."

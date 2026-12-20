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
    if [ "$4" != 0 ]; then
        PATH=$3
        export PATH
        for exe in /proc/[0-9]*/exe; do
            if [ "$(readlink "$exe" 2>/dev/null || true)" = /usr/local/bin/openg15 ]; then
                pid=${exe#/proc/}
                pid=${pid%/exe}
                kill -TERM "$pid" 2>/dev/null || true
                for _ in 1 2 3 4 5; do
                    [ "$(readlink "$exe" 2>/dev/null || true)" = /usr/local/bin/openg15 ] || break
                    sleep 1
                done
                if [ "$(readlink "$exe" 2>/dev/null || true)" = /usr/local/bin/openg15 ]; then
                    kill -KILL "$pid" 2>/dev/null || true
                fi
            fi
        done
    fi

    config=$1/.config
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
echo "OpenG15 uninstalled. Per-user cleanup was limited to $user's ~/.config; other users' homes were not touched."

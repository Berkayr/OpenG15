#!/bin/sh
set -eu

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
    rm -rf /var/lib/openg15
fi

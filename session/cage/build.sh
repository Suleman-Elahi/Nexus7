#!/bin/sh
# Builds dist/cage: Cage with the Nexus-7 changes, for the wlroots version of this system.
#   switch.patch    Super+Escape returns to the desktop
#   touchpad.patch  tap to click and the mouse settings
#   data-control    lets the clipboard be shared with the desktop
#   minimize.patch  keeps Chrome's screen sharing notice off the page (not for Cage 0.1.5)
#
# Debian 13, Ubuntu 25.04+:  apt install gcc meson pkg-config libwlroots-0.18-dev (26.04: libwlroots-0.19-dev)
#                            libinput-dev libxkbcommon-dev wayland-protocols curl patch
# Ubuntu 24.04:              apt install gcc meson pkg-config libwlroots-dev libinput-dev libxkbcommon-dev wayland-protocols curl patch
# Arch:                      pacman -S --needed gcc meson pkgconf wlroots0.20 libinput wayland-protocols libxkbcommon curl patch
set -eu
here=$(cd "$(dirname "$0")" && pwd)
release=https://github.com/cage-kiosk/cage/archive/refs/tags
minimize=1
if pkg-config --exists wlroots-0.18; then
    url=$release/v0.2.0.tar.gz sum=9d3f659e0f19636a958f9e1bf4d22268d7e2705d7e2989888401ec443c1cb6c3
elif pkg-config --exists wlroots-0.19; then
    url=$release/v0.2.1.tar.gz sum=acab0c83175164a788d7b9f89338cbdebdc4f7197aff6fdc267c32f7181234a9
elif pkg-config --exists wlroots-0.20; then
    url=$release/v0.3.1.tar.gz sum=6dc1619665acd367e0174c93b234002549a66f55f1de9197d67f0305415babc8
elif pkg-config --exists 'wlroots >= 0.17' && ! pkg-config --exists 'wlroots >= 0.18'; then
    # Ubuntu 24.04's snapshot of Cage.
    url=http://archive.ubuntu.com/ubuntu/pool/universe/c/cage/cage_0.1.5+20240127.orig.tar.gz
    sum=cc0ac53e2b5827c41084f085f4850d12fdbd58dcea29ee5fb3cc039fd17b860e
    minimize=
else
    echo "build.sh: needs the development files of wlroots 0.17, 0.18, 0.19 or 0.20" >&2
    exit 1
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/cage"
curl -fsSL -o "$work/cage.tar.gz" "$url"
echo "$sum  $work/cage.tar.gz" | sha256sum -c -
tar -xzf "$work/cage.tar.gz" -C "$work/cage" --strip-components=1
cd "$work/cage"
[ -z "$minimize" ] || patch -F0 -p1 <"$here/minimize.patch"
patch -F0 -p1 <"$here/switch.patch"
patch -F0 -p1 <"$here/touchpad.patch"
# Edited by pattern: the neighbouring lines differ between the Cage versions.
sed -i -e '/#include <wlr\/types\/wlr_presentation_time.h>/i #include <wlr/types/wlr_data_control_v1.h>' \
    -e '/\/\* Configure a listener to be notified when new outputs are/i \\twlr_data_control_manager_v1_create(server.wl_display);\n' \
    cage.c
[ "$(grep -c 'wlr_data_control' cage.c)" = 2 ] || { echo "build.sh: could not add data-control to cage.c" >&2; exit 1; }
sed -i "s/^\([[:space:]]*\)xkbcommon,\$/&\n\1dependency('libinput'),/" meson.build
grep -q "dependency('libinput')" meson.build || { echo "build.sh: could not add libinput to meson.build" >&2; exit 1; }
meson setup build --buildtype=release -Dman-pages=disabled
meson compile -C build
install -D build/cage "$here/../../dist/cage"

#!/bin/sh
# Installs Nexus-7 on a Debian, Ubuntu or Arch system.
set -eu

usage() {
    cat <<'U'
Usage: sudo ./install.sh [--user NAME] [--autologin] [--firefox] [--chrome] [--no-packages]
       sudo ./install.sh --uninstall

  --user NAME     who will use the desktop (default: the user running sudo)
  --autologin     log that user in on the first console without a password
  --firefox       also install Firefox
  --chrome        also install Google Chrome from Google's own repository (Debian and Ubuntu)
  --no-packages   only copy the Nexus-7 files
  --uninstall     remove the Nexus-7 files; packages and user settings stay
U
}

user=${SUDO_USER:-} autologin= firefox= chrome= packages=1 uninstall=
while [ $# -gt 0 ]; do
    case $1 in
        --user) user=${2:?--user needs a name}; shift ;;
        --autologin) autologin=1 ;;
        --firefox) firefox=1 ;;
        --chrome) chrome=1 ;;
        --no-packages) packages= ;;
        --uninstall) uninstall=1 ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
    shift
done

here=$(cd "$(dirname "$0")" && pwd)
share=/usr/local/share/nexus7
getty=/etc/systemd/system/getty@tty1.service.d/nexus7-autologin.conf
die() { echo "install.sh: $*" >&2; exit 1; }

# Graphical apps run in Cage, which needs a graphics driver with OpenGL. Without one Nexus-7 falls
# back to drawing them with the processor, which is slow and makes video calls stutter.
check_graphics() {
    found=
    for dev in /sys/class/drm/card[0-9]/device /sys/class/drm/card[0-9][0-9]/device; do
        [ -r "$dev/vendor" ] || continue
        found=1
        vendor=$(cat "$dev/vendor")
        driver=
        [ -e "$dev/driver" ] && driver=$(basename "$(readlink -f "$dev/driver")")
        case $vendor:$driver in
            0x10de:nvidia)
                # Cage needs the driver's kernel modesetting, which older NVIDIA drivers leave off.
                if [ "$(cat /sys/module/nvidia_drm/parameters/modeset 2>/dev/null)" != Y ]; then
                    echo "NOTE: the NVIDIA driver runs without modesetting, so graphical apps may not start."
                    echo "      Add nvidia_drm.modeset=1 to the kernel command line and restart."
                fi
                ;;
            0x10de:*)
                echo "NOTE: the NVIDIA graphics card uses the ${driver:-no} driver. Graphical apps may be drawn"
                echo "      by the processor, which is slow. Install NVIDIA's driver; see Graphics in README.md."
                ;;
            *:)
                echo "NOTE: graphics card $vendor has no driver. Graphical apps may be slow or not start."
                ;;
        esac
    done
    [ -n "$found" ] || echo "NOTE: no graphics card was found. Graphical apps may be slow or not start."
}

# 0.8.4 sends one frame and then stops, so a shared screen shows a still picture.
check_portal() {
    if [ "$family" = debian ]; then
        v=$(dpkg-query -W -f '${Version}' xdg-desktop-portal-wlr 2>/dev/null) || v=
    else
        v=$(pacman -Q xdg-desktop-portal-wlr 2>/dev/null) || v=
        v=${v#* }
    fi
    case ${v#*:} in
        0.8.4 | 0.8.4[-+~]*)
            echo "NOTE: xdg-desktop-portal-wlr $v shows a still picture when you share your screen."
            echo "      Version 0.8.5 fixes it; see Screen sharing in README.md."
            ;;
    esac
}
[ "$(id -u)" = 0 ] || die "run this with sudo"

if [ -n "$uninstall" ]; then
    rm -rf "$share"
    rm -f /usr/local/bin/nexus7 /usr/local/bin/nexus7-session /etc/profile.d/zz-nexus7.sh \
        /etc/xdg/xdg-desktop-portal/nexus7-portals.conf /etc/pam.d/nexus7 "$getty"
    if [ "$(cat "$here/data/portal/xdpw.conf")" = "$(cat /etc/xdg/xdg-desktop-portal-wlr/config 2>/dev/null)" ]; then
        rm -f /etc/xdg/xdg-desktop-portal-wlr/config
    fi
    echo "Nexus-7 was removed."
    exit 0
fi

if [ -n "$user" ]; then
    id "$user" >/dev/null 2>&1 || die "there is no user named $user"
    [ "$(id -u "$user")" != 0 ] || die "the desktop must not run as root; name a normal user with --user"
elif [ -n "$autologin" ]; then
    die "--autologin needs --user NAME"
fi

# Build before changing anything, as the user, so a failure leaves the system alone.
bin=
if [ -x "$here/dist/nexus7" ]; then
    bin=$here/dist/nexus7
elif [ -x "$here/target/release/nexus7" ]; then
    bin=$here/target/release/nexus7
fi

. /etc/os-release
case " $ID ${ID_LIKE:-} " in
    *" debian "*) family=debian ;;
    *" arch "*) family=arch ;;
    *) die "this script knows Debian, Ubuntu and Arch, not $PRETTY_NAME" ;;
esac

if [ -n "$packages" ]; then
    if [ $family = debian ]; then
        export DEBIAN_FRONTEND=noninteractive
        apt-get update
        [ -n "$bin" ] || apt-get install -y gcc pkg-config libinput-dev libudev-dev
        apt-get install -y --no-install-recommends \
            cage xwayland libinput10 libxkbcommon0 xkb-data libgl1-mesa-dri libegl1 mesa-vulkan-drivers \
            systemd-sysv libpam-systemd dbus-user-session polkitd udisks2 udev sudo \
            pipewire pipewire-pulse pipewire-alsa wireplumber libspa-0.2-bluetooth alsa-ucm-conf rtkit bluez \
            xdg-desktop-portal xdg-desktop-portal-wlr xdg-desktop-portal-gtk xdg-utils \
            network-manager wpasupplicant mpv python3 fonts-dejavu-core fonts-noto-color-emoji \
            brightnessctl util-linux nano curl ca-certificates \
            libarchive-tools zstd xz-utils bzip2 gzip
        # Power modes in Settings. Not next to TLP, which the two packages would fight with.
        command -v tlp >/dev/null ||
            apt-get install -y --no-install-recommends power-profiles-daemon python3-gi ||
            echo "Power modes are not available."
        if [ -n "$firefox" ]; then
            # Ubuntu has no firefox-esr package; its firefox is a snap.
            if [ "$ID" = ubuntu ]; then
                apt-get install -y firefox
            else
                apt-get install -y --no-install-recommends firefox-esr
            fi
        fi
        if [ -n "$chrome" ]; then
            [ "$(dpkg --print-architecture)" = amd64 ] || die "Google Chrome is only available for amd64"
            # The package adds Google's repository, so Chrome is updated with the system.
            deb=$(mktemp --suffix=.deb)
            curl -fL -o "$deb" https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb
            chmod 644 "$deb"
            apt-get install -y --no-install-recommends "$deb"
            rm -f "$deb"
        fi
    else
        [ -n "$bin" ] || pacman -S --needed --noconfirm rust gcc pkgconf
        pacman -S --needed --noconfirm \
            cage xorg-xwayland libinput libxkbcommon xkeyboard-config mesa \
            polkit udisks2 sudo \
            pipewire pipewire-pulse pipewire-alsa wireplumber rtkit bluez bluez-utils \
            xdg-desktop-portal xdg-desktop-portal-wlr xdg-desktop-portal-gtk xdg-utils \
            networkmanager mpv python ttf-dejavu noto-fonts-emoji brightnessctl nano \
            libarchive zstd xz bzip2 gzip
        command -v tlp >/dev/null ||
            pacman -S --needed --noconfirm power-profiles-daemon python-gobject ||
            echo "Power modes are not available."
        [ -z "$firefox" ] || pacman -S --needed --noconfirm firefox
        [ -z "$chrome" ] || echo "Arch has no official Chrome package; install google-chrome from the AUR."
    fi
fi

if [ -z "$bin" ]; then
    as() { if [ -n "$user" ]; then sudo -H -u "$user" -- "$@"; else "$@"; fi; }
    as sh -lc 'PATH=$PATH:$HOME/.cargo/bin; command -v cargo' >/dev/null ||
        die "building needs Rust 1.88 or newer; get it from https://rustup.rs (Debian 13 ships 1.85)"
    as sh -lc 'PATH=$PATH:$HOME/.cargo/bin; cd "$0" && cargo build --release --locked' "$here"
    bin=$here/target/release/nexus7
fi

"$bin" --version >/dev/null ||
    die "$bin does not run here; it needs glibc 2.39 or newer (Debian 13, Ubuntu 24.04, current Arch)"

# The patched Cage gives Super+Escape and the shared clipboard. The shipped build only fits
# wlroots 0.18, so other systems compile their own.
cage_works() { [ -x "$here/dist/cage" ] && "$here/dist/cage" -v >/dev/null 2>&1; }
build_cage() {
    if [ -n "$packages" ]; then
        if [ $family = debian ]; then
            dev=
            for p in libwlroots-0.18-dev libwlroots-0.19-dev libwlroots-dev; do
                if apt-cache show "$p" >/dev/null 2>&1; then dev=$p; break; fi
            done
            [ -n "$dev" ] || return 1
            apt-get install -y --no-install-recommends gcc libc6-dev meson ninja-build pkg-config patch curl \
                ca-certificates libwayland-dev wayland-protocols libinput-dev libxkbcommon-dev "$dev" || return 1
        else
            pacman -S --needed --noconfirm gcc meson pkgconf patch curl libinput wayland-protocols libxkbcommon || return 1
        fi
    fi
    "$here/session/cage/build.sh"
}
if ! cage_works; then
    echo "Building the patched Cage for this system..."
    build_cage || echo "That failed."
fi

install -Dm755 "$bin" /usr/local/bin/nexus7
install -Dm755 "$here/session/nexus7-session" /usr/local/bin/nexus7-session
install -Dm644 "$here/session/profile.sh" /etc/profile.d/zz-nexus7.sh
rm -rf "$share"
mkdir -p "$share"
cp -r "$here/data/bin" "$here/data/extensions" "$share/"
chmod -R u=rwX,go=rX "$share"
chmod 755 "$share"/bin/*
if cage_works; then
    install -Dm755 "$here/dist/cage" "$share/cage"
else
    echo "WARNING: using the distribution's Cage. Super+Escape and copy/paste with graphical programs will not work."
fi
# How the lock screen checks the password.
mkdir -p /etc/pam.d
if [ $family = debian ]; then
    printf '@include common-auth\n' >/etc/pam.d/nexus7
else
    printf 'auth include system-auth\n' >/etc/pam.d/nexus7
fi
install -Dm644 "$here/data/portal/nexus7-portals.conf" /etc/xdg/xdg-desktop-portal/nexus7-portals.conf
if [ ! -e /etc/xdg/xdg-desktop-portal-wlr/config ]; then
    install -Dm644 "$here/data/portal/xdpw.conf" /etc/xdg/xdg-desktop-portal-wlr/config
fi

if [ -n "$user" ]; then
    # video: drawing on the console. input: reading the keyboard and mouse there.
    for group in video render input; do
        if getent group $group >/dev/null; then usermod -aG $group "$user"; fi
    done
    home=$(getent passwd "$user" | cut -d: -f6)
    for d in Desktop Documents Downloads Music Pictures Videos; do
        [ -e "$home/$d" ] || install -d -o "$user" -g "$(id -gn "$user")" "$home/$d"
    done
fi
if [ -n "$autologin" ]; then
    mkdir -p "$(dirname "$getty")"
    sed "s/@USER@/$user/" "$here/session/autologin.conf" >"$getty"
fi
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload
    systemctl enable --now NetworkManager bluetooth || echo "Start NetworkManager and bluetooth yourself."
    if systemctl is-enabled display-manager >/dev/null 2>&1; then
        echo "Note: a graphical login screen is enabled. To boot into Nexus-7 instead:"
        echo "      sudo systemctl set-default multi-user.target"
    fi
elif command -v systemctl >/dev/null; then
    systemctl enable NetworkManager bluetooth || true
fi
check_graphics
check_portal
echo "Nexus-7 is installed. Restart, then log in on the first console."

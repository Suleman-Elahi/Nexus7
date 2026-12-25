# Nexus-7

A retro CRT-style desktop for Linux. It is not a distribution: you install it on Debian, Ubuntu or Arch.

![Terminal](docs/nexus7-fuchsia.png)
![Start menu](docs/start-menu.png)
![Terminal](docs/nexus7-teal.png)
![Aurora theme](docs/aurora.png)

## What it is

Most Linux desktops are a stack: a display server (X or Wayland), a window manager, a panel and many
background programs. Nexus-7 replaces that stack with **one program** that starts from the text console
and draws straight to the screen.

- **No X server, no Wayland desktop, no display manager, no desktop environment.**
- Its windows, menus, panel and apps are all built in: terminal, files, text editor, image viewer,
  settings, system monitor, package installer, clipboard history, notifications, lock screen and a
  snake game.

## How light and fast

- One Rust program of about 8 MB. The download is under 5 MB.
- The desktop is drawn by the processor. It needs no OpenGL or 3D effects.
- It redraws when something changes, not continuously.

This is about the desktop itself. The installer also adds the usual system services (sound, network,
Bluetooth), and a web browser uses as much memory here as anywhere else. Speed and memory use have not
been benchmarked.

## How graphical apps work

Programs such as Chrome, Firefox or a video player need Wayland. For them, Nexus-7 starts
[Cage](https://github.com/cage-kiosk/cage), a very small Wayland compositor that shows one program full
screen.

1. You open the program from the menu. Cage takes over the screen.
2. Press **Super+Esc** to return to the desktop. The program keeps running.
3. Click its button on the taskbar to go back.

Copy and paste of plain text works between the two. Installed programs appear in the menu by themselves.

## Install

You need:

- A 64-bit Intel or AMD PC with a working graphics driver (see [Graphics](#graphics))
- Debian 13, Ubuntu 24.04 or newer, or current Arch
- A normal user with `sudo`, and an internet connection

Copy `nexus7-0.1.0-x86_64.tar.gz` to the machine, then:

```sh
tar -xzf nexus7-0.1.0-x86_64.tar.gz
cd nexus7-0.1.0
sudo ./install.sh --user yourname
sudo reboot
```

Log in on the first console and the desktop starts.

| Option | Effect |
|---|---|
| `--firefox`, `--chrome` | Also install a browser. Chrome only on Debian and Ubuntu. |
| `--autologin` | Skip the console login. |
| `--uninstall` | Remove Nexus-7. |

On Ubuntu 24.04, 26.04 and Arch the installer builds Cage itself, so it takes longer. If it prints a
`WARNING` about Cage, Super+Esc and copy and paste with graphical apps will not work.

The installer also prints a `NOTE` when it sees a graphics driver or a screen sharing version that is
known to cause trouble. The next two sections explain them.

## Graphics

The desktop itself needs no graphics driver features. Graphical apps do: Cage draws them with OpenGL.
Without it, Nexus-7 falls back to drawing them with the processor, which is slow and makes video stutter.
`~/.local/state/nexus7/gui.log` then contains `trying software rendering`.

- **Intel and AMD:** the Mesa driver the installer adds is all you need.
- **NVIDIA:** use NVIDIA's own driver. The open-source `nouveau` driver often cannot give Cage OpenGL.
  - Arch, GeForce GTX 16xx, RTX and newer: `sudo pacman -S nvidia-open nvidia-utils`. With a kernel
    other than `linux`, use `nvidia-open-dkms` and that kernel's headers. Older cards: see the
    [Arch wiki](https://wiki.archlinux.org/title/NVIDIA).
  - Ubuntu: `sudo ubuntu-drivers install`.
  - Debian: the `nvidia-driver` package from the `non-free` section, see the
    [Debian wiki](https://wiki.debian.org/NvidiaGraphicsDrivers).

  Restart afterwards. Cage also needs the driver's modesetting; recent drivers turn it on, older ones
  need `nvidia_drm.modeset=1` on the kernel command line.

To see which driver a card uses:

```sh
lspci -k | grep -A3 -Ei 'vga|3d|display'
```

## Screen sharing

Browsers share the screen through `xdg-desktop-portal-wlr`. Version 0.8.4 sends one picture and then
stops, so the other people in a call see a still image. Version 0.8.5 fixes it.

Check the version with `pacman -Q xdg-desktop-portal-wlr` (Arch) or
`dpkg -s xdg-desktop-portal-wlr | grep Version` (Debian, Ubuntu). If it is 0.8.4, update as soon as your
distribution offers 0.8.5. Until then, on Arch you can build 0.8.5 from Arch's own recipe as a normal
user; `updpkgsums` is in the `pacman-contrib` package:

```sh
git clone https://gitlab.archlinux.org/archlinux/packaging/packages/xdg-desktop-portal-wlr.git
cd xdg-desktop-portal-wlr
sed -i 's/^pkgver=.*/pkgver=0.8.5/; s/^pkgrel=.*/pkgrel=1/' PKGBUILD
updpkgsums
makepkg -si
```

The next Arch update of the package replaces it as usual.

If the browser says the request is not allowed, read what the portal reported:

```sh
journalctl --user -b -u xdg-desktop-portal -u xdg-desktop-portal-wlr
```

## Using it

Press **Super** for the menu, and **Super+H** for all keyboard shortcuts.

| Keys | Action |
|---|---|
| Super+T / E / B | Terminal / files / browser |
| Super+Esc | From a graphical app, back to the desktop |
| Super+L | Lock the screen |
| Super+V | Clipboard history |

The lock screen takes your normal Linux password. Themes, power settings and keyboard layouts are in
Settings.

## Caveats

- **Young project.** Only parts of it have been tried: on Debian 13, and on Arch with an NVIDIA GeForce
  GTX 1650, where installing, Firefox with sound and video, the lock screen and screen sharing in
  Firefox worked. Installing on Ubuntu, sleep, Bluetooth, webcam, several monitors and video calls are
  not confirmed to work.
- **One graphical app on screen at a time.** You cannot place a browser beside a Nexus-7 window.
- **Some apps may not fit.** Programs that only support X11 run through Xwayland, which the installer
  adds; with a distribution Cage built without it they will not start. There is no system tray.
- **No screen reader or magnifier.**
- **Screen sharing** shows the browser, never the desktop.
- **Privacy:** your user joins the `input` group, so programs you run can read everything typed on the
  machine.
- **Autologin** means that restarting the machine gets past the lock screen.

## If something goes wrong

- **Black screen:** press Ctrl+Alt+F2 and log in there.
- **Desktop does not start:** read `~/.local/state/nexus7/session.log`.
- **Graphical app fails:** read `~/.local/state/nexus7/gui.log`.
- **Graphical apps slow or video choppy:** see [Graphics](#graphics).
- **Shared screen shows a still picture:** see [Screen sharing](#screen-sharing).
- **Stuck restarting on the lock screen:** on another console run `rm "$XDG_RUNTIME_DIR/nexus7-locked"`.

## Build from source

Needs Rust 1.88 or newer.

```sh
sudo apt install gcc pkg-config libinput-dev libudev-dev
cargo build --release
session/cage/build.sh    # the patched Cage; the script lists its packages
```

The Terminus font in `assets/fonts` is under the SIL Open Font License.

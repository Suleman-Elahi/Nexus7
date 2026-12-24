# Starts Nexus-7 after logging in on the first console.
# "Exit to Console" leaves this shell. To turn it off for a user: touch ~/.config/nexus7/no-autostart
if [ "$(tty)" = /dev/tty1 ] && [ -z "$NEXUS7_SOCKET$WAYLAND_DISPLAY$DISPLAY" ] &&
    [ "$(id -u)" -ge 1000 ] && [ ! -e "$HOME/.config/nexus7/no-autostart" ]; then
    nexus7-session || true
    # Never leave a shell behind a locked screen.
    if [ -e "${XDG_RUNTIME_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/nexus7}/nexus7-locked" ]; then
        exit
    fi
fi

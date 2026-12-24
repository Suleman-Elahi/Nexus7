#!/bin/sh
# Runs inside the build container: turns a root file system on stdin into a bootable image.
set -eu
root=/work/root iso=/work/iso
mkdir -p "$root" "$iso/live" "$iso/boot/grub"
tar -x -C "$root" --numeric-owner --exclude='dev/*' --exclude=.dockerenv
# Docker keeps its own copies of these, so the exported ones are empty.
echo nexus-7 >"$root/etc/hostname"
printf '127.0.0.1 localhost\n127.0.1.1 nexus-7\n::1 localhost ip6-localhost\n' >"$root/etc/hosts"
rm -f "$root/etc/resolv.conf"
ln -s /run/NetworkManager/resolv.conf "$root/etc/resolv.conf"
: >"$root/etc/machine-id"
cp "$root"/boot/vmlinuz-* "$iso/live/vmlinuz"
cp "$root"/boot/initrd.img-* "$iso/live/initrd.img"
mksquashfs "$root" "$iso/live/filesystem.squashfs" -comp zstd -Xcompression-level 12 -b 512K -noappend -no-progress \
    -e boot/initrd.img-* -wildcards
cat >"$iso/boot/grub/grub.cfg" <<'G'
set timeout=3
set default=0
insmod all_video
insmod gfxterm
set gfxpayload=keep
menuentry "Nexus-7" {
    linux /live/vmlinuz boot=live quiet loglevel=3 vt.global_cursor_default=0
    initrd /live/initrd.img
}
menuentry "Nexus-7 (keep files on a partition labelled persistence)" {
    linux /live/vmlinuz boot=live persistence quiet loglevel=3 vt.global_cursor_default=0
    initrd /live/initrd.img
}
menuentry "Nexus-7 (text console only)" {
    linux /live/vmlinuz boot=live nomodeset systemd.unit=rescue.target
    initrd /live/initrd.img
}
G
# grub-mkrescue makes one image for BIOS, UEFI and USB sticks.
grub-mkrescue -o /image/out/nexus7.iso "$iso" -- -volid NEXUS7
chown "$OWNER" /image/out/nexus7.iso

#!/bin/sh
# Builds image/out/nexus7.iso, a live system that starts from a USB stick or in a virtual machine.
# Needs Docker, and Rust 1.88 or newer unless dist/nexus7 exists.
#
#   image/build.sh              with Firefox
#   image/build.sh --chrome     with Google Chrome as well; do not redistribute that image
set -eu
cd "$(dirname "$0")/.."
browsers=--firefox
[ "${1:-}" = --chrome ] && browsers="--firefox --chrome"

docker build -q -t nexus7-build - <image/Dockerfile.build
if [ ! -x dist/nexus7 ]; then
    # Linking inside the container matches the libraries of the image, whatever this system runs.
    cargo_home=${CARGO_HOME:-$HOME/.cargo} rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
    toolchain=$(rustc --print sysroot)
    docker run --rm -u "$(id -u):$(id -g)" -v "$PWD:/src" -w /src \
        -v "$cargo_home:$cargo_home" -v "$rustup_home:$rustup_home" -v "$toolchain:$toolchain:ro" \
        -e HOME=/tmp -e CARGO_HOME="$cargo_home" -e RUSTUP_HOME="$rustup_home" \
        -e PATH="$toolchain/bin:/usr/bin:/bin" -e CARGO_TARGET_DIR=/src/target/image \
        nexus7-build cargo build --release --locked
    install -D target/image/release/nexus7 dist/nexus7
fi
if [ ! -x dist/cage ]; then
    docker run --rm -u "$(id -u):$(id -g)" -v "$PWD:/src" nexus7-build /src/session/cage/build.sh
fi

context=$(mktemp -d)
name=nexus7-rootfs-$$
trap 'rm -rf "$context"; docker rm -f "$name" >/dev/null 2>&1 || true' EXIT
cp -r install.sh data session dist "$context/"
docker build --build-arg "BROWSERS=$browsers" -t nexus7-rootfs -f image/Dockerfile.rootfs "$context"

mkdir -p image/out
docker create --name "$name" nexus7-rootfs >/dev/null
docker export "$name" | docker run --rm -i -v "$PWD/image:/image" -e OWNER="$(id -u):$(id -g)" nexus7-build /image/pack.sh
ls -lh image/out/nexus7.iso

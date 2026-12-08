#!/bin/sh
# Build WallVision Debian packages for the target Raspberry Pi OS release.
# Uses a Debian amd64 chroot and cross-compiles ARM packages without Docker.
#
#   scripts/build-deb.sh                         # Bookworm armhf + arm64
#   scripts/build-deb.sh armhf                   # legacy shorthand: Bookworm armhf
#   scripts/build-deb.sh bookworm arm64
#   scripts/build-deb.sh trixie arm64
set -eu

cd "$(dirname "$0")/.."
if [ "$#" -eq 0 ]; then
    DISTRO=bookworm
    targets="armhf arm64"
elif [ "$#" -eq 1 ]; then
    DISTRO=bookworm
    targets="$1"
elif [ "$#" -eq 2 ]; then
    DISTRO="$1"
    targets="$2"
else
    echo "usage: $0 [armhf|arm64] | [bookworm|trixie armhf|arm64]" >&2
    exit 2
fi

case "$DISTRO" in
    bookworm|trixie) ;;
    *) echo "unknown Debian release $DISTRO (expected bookworm or trixie)" >&2; exit 2 ;;
esac
mkdir -p dist

if [ "$(dpkg --print-architecture)" != amd64 ]; then
    echo "build host must be amd64; got $(dpkg --print-architecture)" >&2
    exit 2
fi

# Resolve build metadata on the host. The minimal chroot intentionally has no
# git package, so build.rs cannot discover the source commit from inside it.
BUILD_DATE=${WALLVISION_BUILD_DATE:-}
case "$BUILD_DATE" in
    ""|unknown|unavailable)
        BUILD_DATE=$(git log -1 --format=%cI HEAD 2>/dev/null || true)
        ;;
esac
if [ -z "$BUILD_DATE" ]; then
    BUILD_DATE=$(date -u +%Y-%m-%dT%H:%M:%SZ)
fi

sudo apt-get update -o Acquire::Retries=2 -o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30
sudo apt-get install -y --no-install-recommends debootstrap debian-archive-keyring ca-certificates

ROOT=""
cleanup() {
    if [ -n "$ROOT" ]; then
        sudo umount "$ROOT/proc" 2>/dev/null || true
        sudo rm -rf "$ROOT"
    fi
}
trap cleanup EXIT HUP INT TERM

for t in $targets; do
    case "$t" in
        armhf) GNU=arm-linux-gnueabihf; RUST=armv7-unknown-linux-gnueabihf ;;
        arm64) GNU=aarch64-linux-gnu; RUST=aarch64-unknown-linux-gnu ;;
        *) echo "unknown architecture $t (expected armhf or arm64)" >&2; exit 2 ;;
    esac

    ROOT=$(mktemp -d "/tmp/wallvision-${DISTRO}-${t}.XXXXXX")
    echo "=== creating Debian $DISTRO build root for $t ==="
    sudo debootstrap --variant=minbase --arch=amd64 \
        --keyring=/usr/share/keyrings/debian-archive-keyring.gpg \
        "$DISTRO" "$ROOT" https://deb.debian.org/debian
    sudo rm -f "$ROOT/etc/resolv.conf"
    sudo cp /etc/resolv.conf "$ROOT/etc/resolv.conf"
    sudo mkdir -p "$ROOT/src" "$ROOT/out"
    sudo cp -a . "$ROOT/src/"
    sudo mount -t proc proc "$ROOT/proc"

    echo "=== cross-building $t inside Debian $DISTRO chroot (no Docker) ==="
    sudo chroot "$ROOT" /usr/bin/env \
        ARCH="$t" GNU="$GNU" RUST="$RUST" DISTRO="$DISTRO" \
        WALLVISION_BUILD_DATE="$BUILD_DATE" \
        /bin/sh -euc '
            export DEBIAN_FRONTEND=noninteractive
            dpkg --add-architecture "$ARCH"
            apt-get update
            apt-get install -y --no-install-recommends \
                ca-certificates curl debhelper dpkg-dev fakeroot pkg-config \
                crossbuild-essential-"$ARCH" \
                "libavcodec-dev:$ARCH" \
                "libavformat-dev:$ARCH" \
                "libavutil-dev:$ARCH" \
                "libswscale-dev:$ARCH" \
                "libssl-dev:$ARCH" \
                libclang-dev clang

            curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs -o /tmp/rustup-init.sh
            sh /tmp/rustup-init.sh -y --profile minimal --default-toolchain stable --target "$RUST"
            export PATH=/root/.cargo/bin:$PATH
            target_env=$(printf "%s" "$RUST" | tr "[:lower:]-" "[:upper:]_")
            cc_env=$(printf "%s" "$RUST" | tr "-" "_")
            export "CARGO_TARGET_${target_env}_LINKER=$GNU-gcc"
            export "CC_${cc_env}=$GNU-gcc"
            export PKG_CONFIG_ALLOW_CROSS=1
            export PKG_CONFIG_LIBDIR="/usr/lib/$GNU/pkgconfig:/usr/share/pkgconfig"
            export PKG_CONFIG_SYSROOT_DIR=/
            export BINDGEN_EXTRA_CLANG_ARGS="--sysroot=/ -I/usr/include/$GNU"
            export WALLVISION_RUST_TARGET="$RUST"

            cd /src
            dpkg-buildpackage -us -uc -b -d -a"$ARCH"
            package_version=$(dpkg-parsechangelog -S Version)
            cp "/wallvision_${package_version}_${ARCH}.deb" \
               "/out/wallvision_${package_version}_${DISTRO}_${ARCH}.deb"
        '

    sudo cp "$ROOT"/out/*.deb dist/
    cleanup
    ROOT=""
done

ls -la dist/*.deb

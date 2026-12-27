#!/bin/bash
# Baut dist/monk-interface_<Version>_amd64.deb (Linux Mint 22 / Ubuntu 24.04 und neuer).
# Vorher: sudo apt install build-essential pkg-config clang libpipewire-0.3-dev libasound2-dev
#         und Rust von https://rustup.rs
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --locked
VERSION=$(target/release/monk-interface --version | cut -d' ' -f2)
ARCH=$(dpkg --print-architecture)
R=$(mktemp -d); trap 'rm -rf "$R"' EXIT; chmod 755 "$R"
F=packaging/files; DOC=$R/usr/share/doc/monk-interface
install -Dm755 target/release/monk-interface "$R/usr/bin/monk-interface"
install -Dm644 $F/monk-interface.desktop "$R/usr/share/applications/monk-interface.desktop"
install -Dm644 $F/monk-interface.svg "$R/usr/share/icons/hicolor/scalable/apps/monk-interface.svg"
install -Dm644 $F/modprobe.conf "$R/etc/modprobe.d/monk-interface.conf"
install -Dm644 $F/modules-load.conf "$R/etc/modules-load.d/monk-interface.conf"
install -Dm644 $F/udev.rules "$R/usr/lib/udev/rules.d/89-monk-interface.rules"
install -Dm644 README.md "$DOC/README.md"
cargo tree --locked -e normal --prefix none --format '{p} · {l}' | sed 's/ (.*)//' | sort -u > "$DOC/bibliotheken.txt"
install -Dm755 $F/postinst "$R/DEBIAN/postinst"
install -Dm755 $F/postrm "$R/DEBIAN/postrm"
printf '%s\n' /etc/modprobe.d/monk-interface.conf /etc/modules-load.d/monk-interface.conf > "$R/DEBIAN/conffiles"
cat > "$R/DEBIAN/control" <<C
Package: monk-interface
Version: $VERSION
Architecture: $ARCH
Maintainer: kAInplanmusic <noreply@users.noreply.github.com>
Installed-Size: $(du -sk "$R/usr" | cut -f1)
Depends: libc6 (>= 2.39), libasound2t64 | libasound2, libpipewire-0.3-0t64 | libpipewire-0.3-0, pipewire, wireplumber, kmod, udev, libegl1, libgl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0
Recommends: pipewire-pulse, pipewire-alsa
Section: sound
Priority: optional
Description: Virtuelle Soundkarte für spatialMONK
 12, 16, 24 oder 32 Ausgänge bis 192 kHz, mit Raumanzeige der Lautsprecher
 und Rückmeldung an audioMONASTRY.
C
mkdir -p dist
dpkg-deb --root-owner-group -Zxz --build "$R" "dist/monk-interface_${VERSION}_$ARCH.deb"

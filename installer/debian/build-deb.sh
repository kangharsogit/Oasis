#!/usr/bin/env bash
# Bangun paket .deb Oasis (Linux port) tanpa cargo-deb, pakai dpkg-deb.
# Jalankan dari mana saja: script cd ke root repo sendiri.
set -euo pipefail
cd "$(dirname "$0")/../.."

PKG="oasis"
ARCH="$(dpkg --print-architecture)"
BASE_VER="$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/')"
VER="${BASE_VER}+port1"
MAINTAINER="Alwan <alwan@bywan.my.id>"

echo "== Oasis .deb: versi ${VER}, arch ${ARCH} =="
echo "== build release (GUI, feature linux-gtk) =="
cargo build --release --features linux-gtk --bin oasis-gui

STAGE="$(mktemp -d)"
ROOT="${STAGE}/${PKG}_${VER}_${ARCH}"
mkdir -p \
  "${ROOT}/DEBIAN" \
  "${ROOT}/usr/bin" \
  "${ROOT}/usr/share/applications" \
  "${ROOT}/usr/share/icons/hicolor" \
  "${ROOT}/usr/share/man/man1" \
  "${ROOT}/usr/share/doc/${PKG}"

install -m755 target/release/oasis-gui "${ROOT}/usr/bin/oasis"
install -m644 installer/debian/id.bywan.oasis.desktop \
  "${ROOT}/usr/share/applications/id.bywan.oasis.desktop"
install -m644 installer/debian/copyright "${ROOT}/usr/share/doc/${PKG}/copyright"
gzip -9n -c installer/debian/changelog > "${ROOT}/usr/share/doc/${PKG}/changelog.gz"
gzip -9n -c installer/debian/oasis.1 > "${ROOT}/usr/share/man/man1/oasis.1.gz"

echo "== ikon .ico -> PNG hicolor =="
python3 installer/debian/make-icon.py installer/oasis.ico \
  "${ROOT}/usr/share/icons/hicolor"

# md5sums untuk semua berkas data (jalur relatif thd root paket).
( cd "${ROOT}" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums )

SIZE="$(du -sk "${ROOT}" | cut -f1)"
cat > "${ROOT}/DEBIAN/control" <<EOF
Package: ${PKG}
Version: ${VER}
Section: sound
Priority: optional
Architecture: ${ARCH}
Maintainer: ${MAINTAINER}
Installed-Size: ${SIZE}
Homepage: https://github.com/bywanOS/Oasis
Depends: libc6, libgtk-4-1, libadwaita-1-0, libasound2t64, ca-certificates
Description: desktop music player for YouTube Music and local files
 Streams YouTube Music through the private innertube interface and plays
 local audio files. Linux port with a GTK4/libadwaita UI, MPRIS media
 controls, and Secret Service session storage. Unofficial; personal use.
EOF

# Normalisasi permission (hindari non-standard-dir/file-perm dari umask 002).
find "${ROOT}" -type d -exec chmod 0755 {} +
find "${ROOT}" -type f -exec chmod 0644 {} +
chmod 0755 "${ROOT}/usr/bin/oasis"

OUT="installer/debian/${PKG}_${VER}_${ARCH}.deb"
rm -f "${OUT}"
dpkg-deb --root-owner-group --build "${ROOT}" "${OUT}"
rm -rf "${STAGE}"

echo "== SELESAI: ${OUT} =="
dpkg-deb -I "${OUT}"
echo "== isi berkas =="
dpkg-deb -c "${OUT}"

#!/bin/bash
# Build the .deb package from this tree: make, make install into a staging
# directory, then dpkg-deb with packaging/debian-control. Run from the top folder.
set -euo pipefail
version=$(python3 -B tools/version.py)
arch=$(dpkg --print-architecture)
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
make PREFIX=/usr LIBEXECDIR=/usr/libexec LOCALEDIR=/usr/share/locale
make install PREFIX=/usr LIBEXECDIR=/usr/libexec LOCALEDIR=/usr/share/locale DESTDIR="$stage"
install -Dm644 LICENSE "$stage/usr/share/doc/btrfs-volumes/copyright"
mkdir -p "$stage/DEBIAN"
sed -e "s/@VERSION@/$version/" -e "s/@ARCH@/$arch/" packaging/debian-control > "$stage/DEBIAN/control"
echo "Installed-Size: $(du -sk --exclude=DEBIAN "$stage" | cut -f1)" >> "$stage/DEBIAN/control"
mkdir -p dist
dpkg-deb --root-owner-group --build "$stage" "dist/btrfs-volumes_${version}_${arch}.deb"

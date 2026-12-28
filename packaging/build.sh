#!/bin/sh
# Usage: packaging/build.sh VERSION, after `cargo build --release`. Writes to dist/.
set -eu
cd "$(dirname "$0")/.."
VERSION=$1
ARCH=$(dpkg --print-architecture)
export VERSION ARCH
id=io.github.golem_desktop.golem

rm -rf target/package
target/release/golem voice package target/package/usr
mkdir -p dist
nfpm package --config packaging/nfpm.yaml --packager deb --target dist
nfpm package --config packaging/nfpm.yaml --packager rpm --target dist

flatpak-builder --user --force-clean --disable-rofiles-fuse \
  --state-dir=target/flatpak/state --repo=target/flatpak/repo \
  target/flatpak/app "packaging/$id.yaml"
flatpak build-bundle target/flatpak/repo "dist/golem_${VERSION}_$(uname -m).flatpak" "$id" stable \
  --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo

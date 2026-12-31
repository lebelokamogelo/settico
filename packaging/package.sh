#!/bin/sh
# Exercise the same layout for local installation and the downloadable archive.
set -eu
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
version=$(target/release/settico --version | cut -d ' ' -f 2)
name="settico-$version-linux-$(uname -m)"
root="$stage/$name"
make install DESTDIR="$root" PREFIX=/usr
bin="$root/usr/bin/settico"
test "$("$bin" --version)" = "settico $version"
"$bin" --list | grep '^home '
desktop-file-validate "$root/usr/share/applications/settico.desktop"
cmp packaging/settico.svg "$root/usr/share/icons/hicolor/scalable/apps/settico.svg"
for theme in themes/*.toml; do
    "$bin" --check-theme "$theme"
done
cp README.md LICENSE "$root/"
tar -C "$stage" -czf "$stage/$name.tar.gz" "$name"
make uninstall DESTDIR="$root" PREFIX=/usr
test -z "$(find "$root/usr" -type f -print)"
mv "$stage/$name.tar.gz" target/
cd target
sha256sum "$name.tar.gz" > "$name.tar.gz.sha256"

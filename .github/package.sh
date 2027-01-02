#!/bin/sh
# Packs the release build and what it needs into target/package/nos-control-VERSION-linux-x86_64.tar.gz.
set -eu
cd "$(dirname "$0")/.."
name="nos-control-$(.github/version.sh)-linux-x86_64"
out=target/package
rm -rf "$out"
mkdir -p "$out/$name/licenses"
install -m755 target/release/nos-control install.sh motherboard-fans.sh motherboard-lights.sh headset-lights.sh mouse.sh keyboard.sh "$out/$name/"
cp -r README.md CHANGELOG.md LICENSE docs "$out/$name/"
cp assets/Inter-LICENSE.txt "$out/$name/licenses/"
python3 .github/licenses.py > "$out/$name/licenses/rust-packages.txt"
tar -C "$out" --owner=0 --group=0 --numeric-owner -czf "$out/$name.tar.gz" "$name"
echo "$out/$name.tar.gz"

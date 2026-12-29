#!/usr/bin/env bash
# Packages a built puppy-gui into a release archive in dist/:
#   puppy-gui-<version>-<target>.tar.gz (.zip for Windows) plus a .sha256 file.
#
#   scripts/package-gui.sh <target> [profile]
#
# Expects `cargo build --profile <profile> --target <target>` to have run in
# crates/puppy-gui (profile defaults to dist). Honours CARGO_TARGET_DIR. Runs on Linux,
# macOS and the Git Bash shell of GitHub's Windows runners; the macOS app needs macOS,
# which has the tool that signs it.
#
# The archive does not hold `puppy` itself: the window uses the installed one, which
# keeps itself up to date.
set -euo pipefail

target=${1:?usage: scripts/package-gui.sh <target> [profile]}
profile=${2:-dist}
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

id=$(cd crates/puppy-gui && cargo pkgid)
version=${id##*#}
version=${version##*@}

exe=puppy-gui
case $target in *windows*) exe=puppy-gui.exe ;; esac
bin=${CARGO_TARGET_DIR:-crates/puppy-gui/target}/$target/$profile/$exe
[[ -f $bin ]] || { echo "error: $bin not found; build it first" >&2; exit 1; }

name=puppy-gui-$version-$target
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
dir=$stage/$name
mkdir -p "$dir"
cp crates/puppy-gui/README.md LICENSE-MIT LICENSE-APACHE "$dir/"

case $target in
  *apple*)
    # A bare binary would open a terminal window along with its own.
    app=$dir/puppy.app
    mkdir -p "$app/Contents/MacOS"
    cp "$bin" "$app/Contents/MacOS/"
    cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.puppy.gui</string>
  <key>CFBundleName</key><string>puppy</string>
  <key>CFBundleExecutable</key><string>puppy-gui</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
  <key>CFBundleVersion</key><string>${version%%-*}</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
    plutil -lint "$app/Contents/Info.plist" >&2
    # Ad hoc, which needs no Apple account. Without it macOS calls a downloaded app
    # damaged instead of offering to allow it.
    codesign --force --sign - "$app"
    codesign --verify --strict "$app"
    ;;
  *) cp "$bin" "$dir/" ;;
esac

mkdir -p dist
case $target in
  *windows*)
    archive=$name.zip
    rm -f "dist/$archive"
    if command -v 7z >/dev/null; then
      (cd "$stage" && 7z a -tzip -bso0 -bsp0 "$root/dist/$archive" "$name")
    else
      (cd "$stage" && zip -qr "$root/dist/$archive" "$name")
    fi
    ;;
  *)
    archive=$name.tar.gz
    tar -C "$stage" -czf "dist/$archive" "$name"
    ;;
esac

if command -v sha256sum >/dev/null; then sum=(sha256sum); else sum=(shasum -a 256); fi
(cd dist && "${sum[@]}" "$archive" >"$archive.sha256")

echo "dist/$archive"

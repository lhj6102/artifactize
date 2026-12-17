#!/bin/sh
# Package both release binaries the way binaries.yml publishes them:
#
#   .github/scripts/package.sh TARGET VERSION
#
# Reads the release binaries from target/TARGET/release/ (.exe on Windows) and
# writes to dist/:
# - artifactize-vVERSION-TARGET.tar.gz (.zip for Windows targets), holding
#   artifactize-vVERSION-TARGET/ with both binaries (Windows: and artifactize-desktop with the
#   Chat daemon it brings, artifactize-chat-daemon, which this script builds),
#   LICENSE and README.md;
# - on Windows, artifactize-runtime-vVERSION-TARGET.zip with just the two commands,
#   LICENSE and README.md for the agent bootstrap;
# - <archive>.sha256, one line "<hex digest>  <archive>", as sha256sum writes it.
#
# install.sh, install.ps1, cargo-binstall and every later channel point at these
# names, so keep them stable. A new target needs a case here only for a new format.
set -eu

checksum() {
    if command -v sha256sum >/dev/null 2>&1; then
        sum=$(sha256sum "$1" | cut -d ' ' -f 1)
    else
        sum=$(shasum -a 256 "$1" | cut -d ' ' -f 1)
    fi
    printf '%s  %s\n' "$sum" "$1" >"$1.sha256"
    cat "$1.sha256"
}

target=$1
version=$2
name="artifactize-v$version-$target"
case $target in
    *-windows-*) ext=.exe ;;
    *) ext= ;;
esac

mkdir -p dist
rm -rf "dist/$name"
mkdir "dist/$name"
# Keep the full Windows zip for the Store MSIX and the desktop installer.
bins="artifactize artifactize-tools"
case $target in
    *-windows-*)
        bins="$bins artifactize-desktop artifactize-chat-daemon"
        cargo build --release --locked -p artifactize-chat --bin artifactize-chat-daemon --target "$target"
        ;;
esac
for bin in $bins; do
    cp "target/$target/release/$bin$ext" "dist/$name/"
done
cp LICENSE README.md "dist/$name/"
cd dist
case $target in
    *-windows-*)
        runtime="artifactize-runtime-v$version-$target"
        rm -rf "$runtime" "$runtime.zip"
        mkdir "$runtime"
        cp "$name/artifactize.exe" "$name/artifactize-tools.exe" "$name/LICENSE" "$name/README.md" "$runtime/"
        7z a -tzip -bso0 -bsp0 "$runtime.zip" "$runtime"
        rm -r "$runtime"
        checksum "$runtime.zip"
        archive="$name.zip"
        rm -f "$archive"
        7z a -tzip -bso0 -bsp0 "$archive" "$name"
        ;;
    *)
        archive="$name.tar.gz"
        if tar --version 2>/dev/null | grep -q 'GNU tar'; then
            tar -czf "$archive" --owner=0 --group=0 "$name"
        else
            tar -czf "$archive" "$name"
        fi
        ;;
esac
rm -r "$name"

checksum "$archive"
ls -l

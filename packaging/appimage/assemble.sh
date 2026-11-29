#!/bin/sh
# assemble.sh: build the deckstack AppDir from local release builds.
#
# Usage: packaging/appimage/assemble.sh [APPDIR] [BINSDIR]
#   APPDIR  output directory, default packaging/appimage/AppDir
#   BINSDIR directory with the release binaries, default target/release
#
# The AppDir layout:
#   AppRun, deckstack.desktop, deckstack.png        AppImage root (appimagetool needs all three)
#   usr/bin/                                        ds, ds-daemon, ds-vdevctl, ds-ambilight, ds-render, stormguard
#   usr/share/man/man1/                             man pages from man/man1/
#   usr/share/bash-completion/completions/ds        from completions/ds.bash
#   usr/share/zsh/site-functions/_ds                from completions/_ds.zsh
#   usr/share/doc/deckstack/                        README.md, LICENSE, NOTICE
#   usr/share/icons/hicolor/512x512/apps/deckstack.png
set -eu

HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
REPO=$(CDPATH= cd -- "$HERE/../.." && pwd)
APPDIR=${1:-$HERE/AppDir}
BINSDIR=${2:-$REPO/target/release}

# The ambilight helper's package name, derived so this script tracks a rename.
AMBILIGHT=$(ls "$REPO/crates" | grep -i '^ds-.*light$')

rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" \
  "$APPDIR/usr/share/man/man1" \
  "$APPDIR/usr/share/bash-completion/completions" \
  "$APPDIR/usr/share/zsh/site-functions" \
  "$APPDIR/usr/share/doc/deckstack" \
  "$APPDIR/usr/share/icons/hicolor/512x512/apps"

for bin in ds ds-daemon ds-vdevctl ds-render "$AMBILIGHT"; do
  if [ ! -x "$BINSDIR/$bin" ]; then
    echo "assemble.sh: missing release binary $BINSDIR/$bin" >&2
    echo "build first: cargo build --release --bin ds --bin ds-daemon --bin ds-vdevctl --bin ds-render --bin $AMBILIGHT" >&2
    exit 1
  fi
  install -m 0755 "$BINSDIR/$bin" "$APPDIR/usr/bin/$bin"
done
# stormguard is the python watcher from tools/, installed as a real binary.
install -m 0755 "$REPO/tools/stormguard.py" "$APPDIR/usr/bin/stormguard"

install -m 0644 "$REPO"/man/man1/*.1 "$APPDIR/usr/share/man/man1/"
install -m 0644 "$HERE/completions/ds.bash" "$APPDIR/usr/share/bash-completion/completions/ds"
install -m 0644 "$HERE/completions/_ds.zsh" "$APPDIR/usr/share/zsh/site-functions/_ds"
install -m 0644 "$REPO/README.md" "$REPO/LICENSE" "$REPO/NOTICE" "$APPDIR/usr/share/doc/deckstack/"

install -m 0755 "$HERE/AppRun" "$APPDIR/AppRun"
install -m 0644 "$HERE/deckstack.desktop" "$APPDIR/deckstack.desktop"
install -m 0644 "$HERE/deckstack.png" "$APPDIR/deckstack.png"
install -m 0644 "$HERE/deckstack.png" "$APPDIR/usr/share/icons/hicolor/512x512/apps/deckstack.png"

echo "AppDir assembled at $APPDIR"
echo "smoke: $APPDIR/AppRun ds --help"

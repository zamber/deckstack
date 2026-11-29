# packaging/appimage: the deckstack AppImage

A CLI payload AppImage for deckstack. The image is a portable `/usr` prefix:
`usr/bin` holds the release binaries, `usr/share/man/man1` the man pages,
`usr/share/{bash-completion,zsh}` the shell completions, and
`usr/share/doc/deckstack` the README and license. There is no GUI launcher;
the `.desktop` file is `NoDisplay=true` because appimagetool requires one.

```
deckstack-x86_64.AppImage
├── AppRun                  entry point: execs the requested tool from usr/bin
├── deckstack.desktop       NoDisplay=true (required by appimagetool)
├── deckstack.png           icon, rendered from site/favicon.svg
└── usr/
    ├── bin/                ds ds-daemon ds-vdevctl ds-ambilight ds-render stormguard
    ├── share/man/man1/     ds.1 ds-daemon.1 ds-vdevctl.1 ds-ambilight.1 ds-render.1 stormguard.1
    ├── share/bash-completion/completions/ds
    ├── share/zsh/site-functions/_ds
    ├── share/doc/deckstack/    README.md LICENSE NOTICE
    └── share/icons/hicolor/512x512/apps/deckstack.png
```

(The ambilight binary keeps its real name, `ds-ambilight`, so `man` finds its
page.)

## Run it

```sh
./deckstack-x86_64.AppImage ds status                 # AppRun execs usr/bin/ds
./deckstack-x86_64.AppImage ds-daemon --help
./deckstack-x86_64.AppImage                            # no args: list the bundled tools
./deckstack-x86_64.AppImage --appimage-extract         # portable /usr prefix
./squashfs-root/usr/bin/ds daemon start --device hid:
man -M squashfs-root/usr/share/man ds                  # man pages from the image
```

## Build locally

You need the release binaries, appimagetool, and zsync:

```sh
cargo build --release --bin ds --bin ds-daemon --bin ds-vdevctl --bin ds-render --bin ds-ambilight
packaging/appimage/assemble.sh AppDir          # fills AppDir/ from target/release + man/ + completions/

# appimagetool is itself an AppImage; --appimage-extract-and-run avoids FUSE:
curl -sL -o /tmp/appimagetool https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
chmod +x /tmp/appimagetool
/tmp/appimagetool --appimage-extract-and-run --no-appstream \
  --updateinformation "gh-releases-zsync|zamber|deckstack|continuous|deckstack-x86_64.AppImage.zsync" \
  --file-url "https://github.com/zamber/deckstack/releases/download/continuous/deckstack-x86_64.AppImage" \
  AppDir deckstack-x86_64.AppImage

./deckstack-x86_64.AppImage --appimage-extract-and-run ds --help   # smoke
```

`assemble.sh [APPDIR] [BINSDIR]` defaults to `packaging/appimage/AppDir` and
`target/release`, and fails with the exact `cargo build` command when a
binary is missing.

## CI

`.github/workflows/appimage.yml` runs the same steps on every push to main
and uploads `deckstack-x86_64.AppImage` plus the `.zsync` to the `continuous`
release, so this URL always serves the latest main build:

```
https://github.com/zamber/deckstack/releases/download/continuous/deckstack-x86_64.AppImage
```

Tag releases stay with `release.yml` (DS-083); this workflow is continuous
only, so the two never publish the same artifact twice.

## Files

- `AppRun`: entry point; dispatches on the first argument and prints the tool
  list when called with none.
- `deckstack.desktop`, `deckstack.png`: appimagetool requirements at the
  AppDir root.
- `assemble.sh`: AppDir assembly used by both local builds and CI.
- `completions/`: shell completions for `ds`, installed into the AppDir.
- Man page sources live at `man/man1/` (repo root), one per bundled tool.

#!/bin/sh
# Install an already-built binary. Relative binary paths use the caller's cwd.
set -eu
prefix=${PREFIX:-"$HOME/.local"}
destdir=${DESTDIR:-}
case "$prefix" in /*) ;; *) echo "PREFIX must be absolute" >&2; exit 2 ;; esac
case "$destdir" in ''|/*) ;; *) echo "DESTDIR must be absolute" >&2; exit 2 ;; esac
root=$destdir$prefix
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
binary=${1:-"$here/../target/release/mars-ssh"}
app=io.github.mars-ssh
if [ ! -f "$binary" ] || [ ! -x "$binary" ]; then
    echo "Missing mars-ssh executable. First run: cargo build --locked --release" >&2
    exit 1
fi
install -Dm755 "$binary" "$root/bin/mars-ssh"
install -Dm644 "$here/$app.desktop" "$root/share/applications/$app.desktop"
install -Dm644 "$here/$app.svg" "$root/share/icons/hicolor/scalable/apps/$app.svg"
for license in "$here"/../assets/fonts/*-OFL.txt; do
    install -Dm644 "$license" "$root/share/licenses/mars-ssh/$(basename "$license")"
done

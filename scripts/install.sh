#!/bin/sh
# Instala la última versión de PENAPP (Mac con Apple Silicon):
#   curl -fsSL https://github.com/MateoDi9z/pen-app/releases/latest/download/install.sh | sh
set -eu

URL="https://github.com/MateoDi9z/pen-app/releases/latest/download/PENAPP-aarch64.app.tar.gz"

[ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] || { echo "PENAPP necesita una Mac con Apple Silicon." >&2; exit 1; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

echo "Bajando PENAPP…"
curl -fsSL "$URL" | tar -xz -C "$tmp"

dest=/Applications
[ -w "$dest" ] || { dest="$HOME/Applications"; mkdir -p "$dest"; }
if pgrep -x PENAPP >/dev/null 2>&1; then
  echo "Cerrá PENAPP y volvé a correr el instalador." >&2
  exit 1
fi
rm -rf "$dest/PENAPP.app"
mv "$tmp/PENAPP.app" "$dest/"
# la app no está firmada por Apple: sin esto, macOS la bloquea si alguna vez tuvo la marca de descarga
xattr -dr com.apple.quarantine "$dest/PENAPP.app" 2>/dev/null || true

echo "Listo: $dest/PENAPP.app"

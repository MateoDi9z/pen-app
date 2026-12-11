#!/bin/sh
# Instalación inicial desde los artefactos del último release.
set -eu
case "$(uname -m)" in
  arm64|aarch64) arch=aarch64 ;;
  x86_64) arch=x86_64 ;;
  *) echo "No hay un paquete para $(uname -m)." >&2; exit 1 ;;
esac
base=https://github.com/MateoDi9z/pen-app/releases/latest/download
case "$(uname -s)" in
  Darwin)
    asset="PENAPP-$arch.app.tar.gz"
    dest=/Applications
    [ -w "$dest" ] || dest="$HOME/Applications"
    ;;
  Linux)
    asset="PENAPP-$arch.AppImage"
    dest="$HOME/.local/bin"
    ;;
  *) echo "En Windows usá el instalador -setup.exe de Releases." >&2; exit 1 ;;
esac
mkdir -p "$dest"
tmp=$(mktemp -d "$dest/.penapp-install.XXXXXXXX")
# Si no se pudo restaurar la instalación anterior, conservarla para recuperación.
trap '[ -e "$tmp/anterior.app" ] || rm -rf "$tmp"' EXIT
curl --fail --location --silent --show-error "$base/$asset" --output "$tmp/paquete"
case "$asset" in
  *.AppImage)
    chmod +x "$tmp/paquete"
    mv -fT "$tmp/paquete" "$dest/PENAPP.AppImage"
    echo "Instalado: $dest/PENAPP.AppImage"
    ;;
  *.tar.gz)
    tar -xzf "$tmp/paquete" -C "$tmp"
    test -x "$tmp/PENAPP.app/Contents/MacOS/penapp" || { echo "El paquete no contiene el ejecutable." >&2; exit 1; }
    if pgrep -ix penapp >/dev/null; then echo "Cerrá PENAPP para actualizar." >&2; exit 1; fi
    if [ -e "$dest/PENAPP.app" ]; then mv "$dest/PENAPP.app" "$tmp/anterior.app"; fi
    if ! mv "$tmp/PENAPP.app" "$dest/PENAPP.app"; then
      if [ -e "$tmp/anterior.app" ]; then mv "$tmp/anterior.app" "$dest/PENAPP.app" || echo "Copia anterior: $tmp/anterior.app" >&2; fi
      exit 1
    fi
    rm -rf "$tmp/anterior.app"
    echo "Instalado: $dest/PENAPP.app"
    ;;
esac

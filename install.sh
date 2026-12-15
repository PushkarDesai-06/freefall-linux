#!/usr/bin/env bash
# Builds Freefall and installs it for this user only. No root needed.
#   ./install.sh             install or update
#   ./install.sh --remove    take it away again (settings stay)
set -euo pipefail
cd "$(dirname "$0")"

data="${XDG_DATA_HOME:-$HOME/.local/share}"
bin="$HOME/.local/bin"
brain="$data/freefall/brain"
entry="$data/applications/freefall.desktop"
icon="$data/icons/hicolor/scalable/apps/freefall.svg"

if [[ "${1:-}" == "--remove" ]]; then
  [[ -x "$bin/freefall" ]] && "$bin/freefall" quit >/dev/null 2>&1 || true
  rm -rf "$brain"
  rm -f "$bin/freefall" "$entry" "$icon"
  echo "Removed. Your settings are still in ${XDG_CONFIG_HOME:-$HOME/.config}/freefall."
  exit 0
fi

need() { command -v "$1" >/dev/null || { echo "Freefall needs $1. On Arch: sudo pacman -S $2" >&2; exit 1; }; }
need cargo rust
need python3 python
need pkg-config pkgconf
for library in gtk+-3.0:gtk3 gtk-layer-shell-0:gtk-layer-shell xkbcommon:libxkbcommon; do
  pkg-config --exists "${library%%:*}" ||
    { echo "Freefall needs ${library##*:}. On Arch: sudo pacman -S ${library##*:}" >&2; exit 1; }
done

echo "Building the app"
cargo build --release --locked -p freefall

echo "Installing the brain"
python3 -c 'import sys; sys.exit(sys.version_info < (3, 11))' || { echo "Freefall needs Python 3.11 or newer" >&2; exit 1; }
[[ -x "$bin/freefall" ]] && "$bin/freefall" quit >/dev/null 2>&1 || true
python3 -m venv --clear "$brain"
"$brain/bin/python" -m pip install --quiet --disable-pip-version-check ./brain

install -Dm755 target/release/freefall "$bin/freefall"
install -Dm644 assets/freefall.svg "$icon"
mkdir -p "$(dirname "$entry")"
cat > "$entry" <<END
[Desktop Entry]
Type=Application
Name=Freefall
Comment=Ask for something and it works your apps
Exec=$bin/freefall
Icon=freefall
Terminal=false
Categories=Utility;
END

echo
"$bin/freefall" doctor || true
cat <<END

Start it with:  freefall
To open it with a key, add this to ~/.config/hypr/hyprland.lua (pick any free key):

  hl.bind("SUPER + A", hl.dsp.exec_cmd("$bin/freefall toggle"))

To start it with the desktop, add:

  hl.on("hyprland.start", function() hl.exec_cmd("$bin/freefall --hidden") end)
END
case ":$PATH:" in *":$bin:"*) ;; *) echo; echo "Note: $bin is not on your PATH." ;; esac

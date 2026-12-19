#!/usr/bin/env bash
# Installs MegaRiver for the current user (no root needed), building it first when run
# from a source checkout:
#   binary   -> ~/.local/bin/megariver
#   icons    -> ~/.local/share/icons/hicolor/{scalable,256x256,...}/apps/megariver.*
#   launcher -> ~/.local/share/applications/megariver.desktop
# Run with --uninstall to remove those files again. Settings in ~/.config are left alone.
set -euo pipefail

cd "$(dirname "$(readlink -f "$0")")"

data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
bin_dir="$HOME/.local/bin"
icon_root="$data_home/icons/hicolor"
app_dir="$data_home/applications"
png_sizes=(16 24 32 48 64 128 256)

refresh_menus() {
    update-desktop-database "$app_dir" 2>/dev/null || true
    gtk-update-icon-cache -q -t "$icon_root" 2>/dev/null || true
    # Plasma keeps icons cached in memory, so the app menu and taskbar would keep showing an
    # older megariver icon. KDE apps reload their icons when they get this signal.
    if command -v dbus-send >/dev/null; then
        dbus-send --session --type=signal /KIconLoader org.kde.KIconLoader.iconChanged int32:0 2>/dev/null || true
    fi
    if command -v kbuildsycoca6 >/dev/null; then
        kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    elif command -v kbuildsycoca5 >/dev/null; then
        kbuildsycoca5 --noincremental >/dev/null 2>&1 || true
    fi
}

if [[ "${1:-}" == "--uninstall" ]]; then
    rm -f "$bin_dir/megariver" "$app_dir/megariver.desktop" "$icon_root/scalable/apps/megariver.svg"
    for size in "${png_sizes[@]}"; do
        rm -f "$icon_root/${size}x${size}/apps/megariver.png"
    done
    refresh_menus
    echo "MegaRiver removed."
    exit 0
fi

# From a source checkout, build first. The release download ships a prebuilt binary next
# to this script instead.
if [[ -f Cargo.toml ]]; then
    cargo build --release
    binary=target/release/megariver
else
    binary=./megariver
fi

install -Dm755 "$binary" "$bin_dir/megariver"
install -Dm644 assets/megariver.svg "$icon_root/scalable/apps/megariver.svg"

# Raster sizes help panels that skip SVG themes. Optional: the SVG alone works on KDE and GNOME.
if command -v rsvg-convert >/dev/null; then
    for size in "${png_sizes[@]}"; do
        mkdir -p "$icon_root/${size}x${size}/apps"
        rsvg-convert -w "$size" -h "$size" assets/megariver.svg \
            -o "$icon_root/${size}x${size}/apps/megariver.png"
    done
else
    install -Dm644 assets/megariver-256.png "$icon_root/256x256/apps/megariver.png"
fi

# Absolute Exec path so the launcher works even when ~/.local/bin is not on PATH.
mkdir -p "$app_dir"
sed -e "s|^Exec=.*|Exec=$bin_dir/megariver|" \
    -e "s|^TryExec=.*|TryExec=$bin_dir/megariver|" \
    assets/megariver.desktop > "$app_dir/megariver.desktop.tmp"
mv "$app_dir/megariver.desktop.tmp" "$app_dir/megariver.desktop"
chmod 644 "$app_dir/megariver.desktop"

refresh_menus
echo "MegaRiver installed. Find it in the app menu under Internet, or run: $bin_dir/megariver"

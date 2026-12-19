#!/usr/bin/env bash
# Crée la version portable (.tar.gz) et le paquet d'installation (.deb).
# Usage : package.sh <binaire> <dossier-de-sortie>
set -euo pipefail
BIN="$(realpath "$1")"; OUT="$(realpath -m "$2")"
VERSION="1.2.0"
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
WORK="$(mktemp -d)"
mkdir -p "$OUT"

for size in 48 128 256; do
  "$BIN" --export-icon "$WORK/icon-$size.png" "$size"
done

# ── Portable : dossier autonome, réglages dans ./data
P="$WORK/Skript-QuickDrop-$VERSION-linux-portable"
mkdir -p "$P"
install -m 755 "$BIN" "$P/skript-quickdrop"
cp "$WORK/icon-256.png" "$P/skript-quickdrop.png"
echo "Ce fichier active le mode portable : les réglages sont enregistrés dans le dossier data." > "$P/portable.txt"
cat > "$P/LISEZMOI.txt" <<TXT
Skript QuickDrop $VERSION (portable)
Lancer : ./skript-quickdrop
Dépendances système (Debian/Ubuntu) :
  sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0 libayatana-appindicator3-1 libxdo3 zenity
TXT
tar -C "$WORK" -czf "$OUT/Skript-QuickDrop-$VERSION-linux-portable.tar.gz" "$(basename "$P")"

# ── Setup : paquet .deb
D="$WORK/deb"
install -Dm755 "$BIN" "$D/usr/bin/skript-quickdrop"
for size in 48 128 256; do
  install -Dm644 "$WORK/icon-$size.png" "$D/usr/share/icons/hicolor/${size}x${size}/apps/skript-quickdrop.png"
done
install -Dm644 /dev/stdin "$D/usr/share/applications/skript-quickdrop.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Skript QuickDrop
Comment=Transfert Wi-Fi direct PC <-> Mobile
Exec=/usr/bin/skript-quickdrop
Icon=skript-quickdrop
Categories=Network;FileTransfer;
Terminal=false
StartupWMClass=skript-quickdrop
DESKTOP
install -Dm644 /dev/stdin "$D/DEBIAN/control" <<CONTROL
Package: skript-quickdrop
Version: $VERSION
Section: net
Priority: optional
Architecture: amd64
Maintainer: Skript <noreply@skript-apps.vercel.app>
Depends: libwebkit2gtk-4.1-0, libgtk-3-0, libayatana-appindicator3-1, libxdo3
Recommends: zenity
Homepage: https://web.skript-apps.workers.dev
Description: Skript QuickDrop - transfert Wi-Fi direct PC <-> mobile
 Partage de fichiers, de dossiers et de texte entre l'ordinateur et le
 téléphone via un QR Code, sur le réseau local.
CONTROL
dpkg-deb --root-owner-group --build "$D" "$OUT/Skript-QuickDrop-$VERSION-linux-setup.deb"
rm -rf "$WORK"
ls -l "$OUT"

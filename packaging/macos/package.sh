#!/usr/bin/env bash
# Crée la version portable (.zip contenant le .app) et l'installateur (.pkg).
# Usage : package.sh <binaire-universel> <dossier-de-sortie>
set -euo pipefail
mkdir -p "$2"
BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; OUT="$(cd "$2" && pwd)"
VERSION="1.1.0"
WORK="$(mktemp -d)"

APP="$WORK/Skript QuickDrop.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
install -m 755 "$BIN" "$APP/Contents/MacOS/skript-quickdrop"

# Icône .icns à partir de l'icône générée par l'application
ICONSET="$WORK/icon.iconset"; mkdir -p "$ICONSET"
for size in 16 32 64 128 256 512 1024; do
  "$BIN" --export-icon "$ICONSET/p$size.png" "$size"
done
cp "$ICONSET/p16.png"   "$ICONSET/icon_16x16.png"
cp "$ICONSET/p32.png"   "$ICONSET/icon_16x16@2x.png"
cp "$ICONSET/p32.png"   "$ICONSET/icon_32x32.png"
cp "$ICONSET/p64.png"   "$ICONSET/icon_32x32@2x.png"
cp "$ICONSET/p128.png"  "$ICONSET/icon_128x128.png"
cp "$ICONSET/p256.png"  "$ICONSET/icon_128x128@2x.png"
cp "$ICONSET/p256.png"  "$ICONSET/icon_256x256.png"
cp "$ICONSET/p512.png"  "$ICONSET/icon_256x256@2x.png"
cp "$ICONSET/p512.png"  "$ICONSET/icon_512x512.png"
cp "$ICONSET/p1024.png" "$ICONSET/icon_512x512@2x.png"
rm "$ICONSET"/p*.png
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/icon.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Skript QuickDrop</string>
  <key>CFBundleDisplayName</key><string>Skript QuickDrop</string>
  <key>CFBundleIdentifier</key><string>app.vercel.skript-apps.quickdrop</string>
  <key>CFBundleExecutable</key><string>skript-quickdrop</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSLocalNetworkUsageDescription</key><string>Skript QuickDrop partage des fichiers avec votre téléphone sur le réseau local.</string>
  <key>NSBonjourServices</key><array><string>_http._tcp</string></array>
</dict></plist>
PLIST

# Signature ad hoc (sans compte développeur) : nécessaire pour lancer l'app sur Apple Silicon
codesign --force --deep --sign - "$APP"

# ── Setup : installateur .pkg vers /Applications
PKGROOT="$WORK/pkgroot"; mkdir -p "$PKGROOT"
cp -R "$APP" "$PKGROOT/"
pkgbuild --analyze --root "$PKGROOT" "$WORK/components.plist" >/dev/null
plutil -replace 0.BundleIsRelocatable -bool false "$WORK/components.plist"
pkgbuild --root "$PKGROOT" --component-plist "$WORK/components.plist" \
  --identifier app.vercel.skript-apps.quickdrop --version "$VERSION" \
  --install-location /Applications "$OUT/Skript-QuickDrop-$VERSION-macos-setup.pkg"

# ── Portable : .app + marqueur portable.txt (réglages dans le dossier data voisin)
PORT="$WORK/Skript-QuickDrop-$VERSION-macos-portable"; mkdir -p "$PORT"
cp -R "$APP" "$PORT/"
echo "Ce fichier active le mode portable : les réglages sont enregistrés dans le dossier data." > "$PORT/portable.txt"
cat > "$PORT/LISEZMOI.txt" <<TXT
Skript QuickDrop $VERSION (portable)
Premier lancement : clic droit sur l'app > Ouvrir (application non notarisée).
Déplace le dossier hors de Téléchargements pour que le mode portable s'applique.
TXT
(cd "$WORK" && ditto -c -k --keepParent "$(basename "$PORT")" "$OUT/Skript-QuickDrop-$VERSION-macos-portable.zip")
rm -rf "$WORK"
ls -l "$OUT"

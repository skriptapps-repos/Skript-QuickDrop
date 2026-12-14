# Skript QuickDrop 1.1.0

Transfert Wi-Fi direct PC ↔ mobile.

## Compiler
Pousser ces fichiers sur la branche `main` (y compris le dossier caché `.github`) : l'exécutable
apparaît dans l'onglet Actions. En local : `cargo build --release`.

## Utilisation
- Au premier lancement, autoriser l'application dans le pare-feu Windows (réseau privé).
- Scanner le QR Code. L'adresse `http://skript-quickdrop.local:8420` fonctionne aussi sur les
  appareils compatibles mDNS (ajouter `?token=…` si le jeton est activé).
- Le jeton change à chaque démarrage. La connexion est en HTTP : à réserver à un réseau de confiance.
- Nécessite le runtime Microsoft WebView2 (présent par défaut sur Windows 11).

# Skript QuickDrop 1.1.0

Transfert Wi-Fi direct PC ↔ mobile (Windows, macOS, Linux).

## Compiler (GitHub Actions)
Pousser ces fichiers sur la branche `main` (y compris `.github` et `packaging`). Six fichiers sont générés,
téléchargeables dans l'onglet Actions :

| Système | Portable | Setup |
|---|---|---|
| Windows | `.zip` (exe + `portable.txt`) | `.exe` (installateur NSIS, sans droits administrateur) |
| macOS (Intel + Apple Silicon) | `.zip` (`.app` + `portable.txt`) | `.pkg` (installe dans /Applications) |
| Linux (x86_64) | `.tar.gz` (binaire + `portable.txt`) | `.deb` |

Le mode portable est activé par `portable.txt` : réglages et données de la WebView sont écrits dans le dossier `data` voisin.
Sans ce fichier (versions setup), ils sont stockés dans le dossier de configuration de l'utilisateur.

## Notes par système
- **Windows** : autoriser l'application dans le pare-feu au premier lancement. Runtime WebView2 requis (présent sur Windows 11).
- **macOS** : application non notarisée, signature ad hoc. Premier lancement : clic droit > Ouvrir. Autoriser l'accès au réseau local.
  Déplacer le dossier portable hors de Téléchargements pour que le mode portable s'applique.
- **Linux** : `sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0 libayatana-appindicator3-1 libxdo3 zenity` (installé automatiquement par le `.deb`).
  Sans extension AppIndicator (GNOME), l'icône de la zone de notification n'apparaît pas : relancer l'application la ré-affiche.

## Utilisation
Scanner le QR Code, ou ouvrir le lien du serveur (bouton « Copier le lien » à côté). L'adresse mDNS
`http://skript-quickdrop.local:8420` fonctionne aussi (ajouter `?token=…` si le jeton est activé).
Le jeton change à chaque démarrage. Connexion en HTTP : réseau de confiance uniquement.

# Changelog

## 1.2.0

### Nouveautés
- Espace Compte dédié : connexion par code à 6 chiffres, statistiques Internet, et panel d’avertissements visible uniquement des administrateurs
- Radar : envoi de fichiers entre tous les appareils du réseau, avec accord du destinataire
- Avertissements affichés dans l’application, gérés par les comptes Skript Admin depuis un panel intégré
- Fichiers jusqu’à 1 Go (aucune limite pour les administrateurs), écriture directe sur le disque et envoi plus rapide
- Sélection de fichiers modifiable (retrait un par un, ajout) et envoi de plusieurs fichiers à la fois, en local comme par Internet
- Menu Administration (comptes administrateurs) : avertissements avec couleur, durée, fin anticipée
- Fenêtre ouverte beaucoup plus large par défaut
- Survol de la carte « dernière version » du changelog fluide, sans clignotement
- Envoi par Internet entre comptes Skript (mes appareils et amis) : 500 Mo par fichier, 3 fichiers par jour
- Notifications colorées (information, succès, avertissement, erreur)
- Vérification automatique des nouvelles versions au lancement
- Messages écrits limités à 5 000 caractères

### Corrections
- « Signaler un bug » ouvre le formulaire de bug de Skript QuickDrop

## 1.1.0

### Nouveautés
- Temps réel via Server-Sent Events entre le PC et le mobile
- Glisser-déposer de fichiers et de dossiers sur la fenêtre desktop
- Ctrl+V d'une image, d'une capture ou d'un texte pour l'envoyer au téléphone
- Auto-copie dans le presse-papiers Windows des textes et liens reçus
- Icône dans la barre des tâches (Ouvrir, Ouvrir le dossier, Quitter) et réduction à la fermeture
- Compression ZIP des dossiers et bouton « Tout télécharger (.zip) » sur mobile
- Découverte réseau mDNS (skript-quickdrop.local)
- Icône d'application Windows
- Modales Nouveautés et Paramètres (performance, apparence, transferts et réseau)
- Sécurité par jeton intégré au QR Code
- Thème AMOLED, palettes d'accent et réglage des coins
- Dossier de réception personnalisable
- Versions portable et setup pour Windows, macOS et Linux
- Bouton « Signaler un bug »
- Le lien du serveur s'ouvre dans le navigateur, avec un bouton « Copier le lien »

### Modifications
- Nouvelle identité visuelle inspirée de Skript Draft (verre dépoli, dégradés animés)
- Le polling HTTP est remplacé par un flux d'événements
- Les fichiers reçus sont renommés « nom (2).ext » au lieu d'être écrasés
- Les téléchargements sont diffusés par morceaux, sans charger le fichier en mémoire
- Les commandes du PC sont réservées à la fenêtre desktop

### Corrections
- Guillemets non échappés dans l'en-tête de téléchargement
- Protection contre la traversée de répertoires dans les noms de fichiers
- Heure locale exacte (fin du décalage UTC+1 codé en dur)
- Un envoi ne peut plus contourner l'approbation du PC
- Les noms de fichiers ne peuvent plus injecter de HTML dans l'interface
- Bouton « Copier » fonctionnel sur mobile en HTTP

## 1.0.1

### Nouveautés

### Modifications
- Optimisation du streaming par morceaux jusqu'à 10 Go
- Affinage de l'interface et du splashscreen

### Corrections
- Fiabilisation de la modale d'approbation PC

## 1.0.0

### Nouveautés
- Transfert Wi-Fi direct PC ↔ Mobile via QR Code
- Partage de fichiers et de texte
- Historique de session
- Thèmes clair et sombre

### Modifications

### Corrections

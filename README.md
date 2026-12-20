# MaisonFlux

Application de bureau Windows en Rust pour consulter le tableau Énergie de Home Assistant, visualiser les flux d’électricité et piloter les appareils compatibles.

## Fonctionnalités

- Vues Résumé, Électricité, Maintenant et Appareils.
- Graphiques d’énergie alignés sur les horodatages Home Assistant, avec périodes Aujourd’hui, Hier et 7 jours.
- Schéma de flux animé pour le solaire, le réseau, la maison et la batterie.
- Profils de serveurs pour enregistrer plusieurs URL (par exemple l’adresse locale et l’adresse distante du même Home Assistant).
- Jetons d’accès stockés dans le coffre d’identifiants Windows. Ils ne sont jamais écrits dans les fichiers du dépôt.
- Contrôle des lumières, prises, volets et autres entités prises en charge.

## Compilation sous Windows

Pré-requis : Rust stable et les outils de compilation Visual Studio C++ pour Windows.

```powershell
cargo build --release
```

L’exécutable est généré dans `target/release/maisonflux.exe`.

Pour le lancer en mode développement :

```powershell
cargo run
```

## Connexion Home Assistant

1. Crée un jeton d’accès longue durée dans ton profil Home Assistant.
2. Ouvre **Paramètres**, saisis un nom, l’URL et le jeton, puis choisis **Enregistrer et connecter**.
3. Pour ajouter une autre adresse du même serveur, crée un autre profil. Le jeton est gardé séparément pour chaque URL.

Les réglages d’URL sont stockés sous `%APPDATA%/maison-ha/config.json`. Les jetons restent dans le coffre Windows Credential Manager.

## Sécurité

Ne publie jamais un jeton Home Assistant, un mot de passe, un fichier de configuration personnel ou une adresse d’accès privée. Le dépôt ignore les fichiers de configuration locale et les sorties de compilation.

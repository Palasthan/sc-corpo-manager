# Travailler sur Corpo Manager

Corpo Manager est une application Windows en Rust et GPUI pour gérer une corporation Star Citizen. Elle utilise un classeur partagé via une application Web Google Apps Script. Le client exige une connexion par jeton membre.

## Où intervenir

- [src-gpui/](src-gpui/) contient l’interface, la navigation, le client HTTP et les vues. `src/main.rs` définit le dock, `src/corporation.rs` gère les données partagées et leur cache, et `src/backend.rs` définit les échanges avec Apps Script.
- [src-core/](src-core/) gère le stockage sur le poste, les jetons Windows et la lecture des journaux de Star Citizen. Les ressources embarquées sont dans `assets/globals/` et les journaux de test dans `tests/fixtures/`.
- [google-sheet/](google-sheet/) contient les scripts du classeur et leurs tests. `Code.gs` traite les requêtes, `BlueprintCatalog.gs` gère le catalogue et `CorpoConfig.gs` fournit la configuration et l’authentification.
- [README.md](README.md) décrit l’installation et la publication Apps Script. [HANDOFF.md](HANDOFF.md) consigne l’état du travail et les vérifications encore à faire.

## Commandes Windows

À exécuter depuis la racine du dépôt dans PowerShell.

```powershell
.\dev.cmd
.\build-exe.cmd
```

Le build de publication écrit dans `src-gpui/target/release/corpo-manager.exe`. Il utilise la cible MSVC x64 et `fxc.exe` du SDK Windows. Sur un poste équipé des outils portables, les lanceurs les chargent depuis `%LOCALAPPDATA%\CorpoManagerBuildTools`.

Pour vérifier une modification, utilise les commandes qui couvrent les fichiers concernés. Les commandes Cargo directes supposent que Rust et les outils MSVC sont accessibles dans le terminal.

```powershell
cargo fmt --manifest-path src-gpui/Cargo.toml -- --check
cargo test --locked --manifest-path src-gpui/Cargo.toml
cargo test --manifest-path src-core/Cargo.toml
node --test google-sheet/deployment.test.mjs
```

Le test de navigation GPUI marqué `ignore` s’exécute sur le bureau Windows avec un répertoire `LOCALAPPDATA` temporaire. Le test WebView2 exige aussi `GPUI_DISABLE_DIRECT_COMPOSITION=true`. Les tests d’intégration au Wiki utilisent le réseau.

## Comportements à préserver

- Développe les vues dans GPUI et utilise l’API partagée. La migration a retiré Tauri, React, Vite et le mode avec données locales.
- Préserve les identifiants membres et le format des lignes historiques du classeur. Lors d’une modification du contrat HTTP, vérifie les deux côtés et préserve les garanties de droits, de concurrence et de réessai des écritures.
- Dans Planning, la fiche d’une opération regroupe le statut et les inscriptions. Le tableau de bord ouvre la semaine de la prochaine opération. Les tables serveur `operations` et `participants` restent nécessaires.
- Le Tricount calcule en aUEC entiers, sans frais de transfert. **Gain** est le type par défaut et le payeur ou bénéficiaire du gain est précoché. Les externes sont saisis manuellement un par un. Seul le déclarant supprime sa ligne. L’historique **Règlements reçus** est replié par défaut et garde les externes dont le solde est revenu à zéro.
- Pour **Règlement reçu**, un bénéficiaire membre confirme la réception. Pour un virement d’un membre vers un externe, c’est le membre qui a payé. Entre deux externes, tout membre connecté peut confirmer. Une confirmation met à jour les soldes et les virements suggérés.
- L’import Blueprint analyse les journaux sur le poste et envoie uniquement les recettes sélectionnées. Les anciens chemins OrgaBlueprint servent à reprendre les réglages et jetons existants.
- Garde les jetons, les URL privées et les données de production hors des fichiers suivis et des sorties de test. Pour vérifier une écriture Apps Script, travaille sur une copie du classeur ou avec les tests locaux.

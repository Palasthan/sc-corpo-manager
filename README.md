# Corpo Manager — Star Citizen

Corpo Manager est une application de bureau native pour gérer une corporation Star Citizen,
sa flotte, ses opérations et ses activités partagées.

Le backend est un **Google Apps Script** déployé en web app, qui stocke tout dans un Google Sheet
(gratuit, aucune carte bancaire). L'app s'y connecte par HTTP.

## Stack

| Partie | Tech |
|---|---|
| Application de bureau | Rust et GPUI |
| Backend / données | Google Apps Script + Google Sheet (gratuit) |

## Mise en place

### 1. Préparer le déploiement Apps Script de Corpo Manager

Sur une copie de test du classeur Corpo Manager, ouvre **Extensions → Apps Script** et
reporte les trois fichiers de [`google-sheet/`](google-sheet/) dans le même projet.

| Fichier | Rôle |
|---|---|
| [`Code.gs`](google-sheet/Code.gs) | Point d’entrée HTTP et actions Corpo Manager |
| [`BlueprintCatalog.gs`](google-sheet/BlueprintCatalog.gs) | Import depuis l’application et maintenance du catalogue partagé |
| [`CorpoConfig.gs`](google-sheet/CorpoConfig.gs) | Accès au classeur et gestion des jetons membres |

Dans un projet existant, remplace les scripts par ces versions et retire l’ancien
`ImportBlueprints.gs`. Le projet doit définir un seul `doPost` et un seul `onOpen`.
Si `skyse.gs` contient d’anciennes définitions de Corpo Manager, retire-les aussi.
Dans **Déclencheurs**, retire les éventuels déclencheurs installés pour `onEdit` ou
`updateRefineriesList`.

Dans **Paramètres du projet → Propriétés du script**, configure ou conserve :

- `ORGABLUEPRINT_SPREADSHEET_ID` avec l’identifiant du classeur de ce déploiement.
- `ORGABLUEPRINT_MEMBERS` avec le registre des empreintes et des pseudos RSI des membres.
  Sur un nouveau déploiement, initialise la propriété avec `{"version":1,"hashes":{}}`.

Si le catalogue est à créer ou à convertir, exécute `setupBlueprintCatalog` dans l’éditeur.
Exécute ensuite `verifyBlueprintImportSetup` pour vérifier le catalogue. Le script Corpo Manager
initialise l’onglet `corpo` au premier accès aux données. Après validation sur la copie de test,
publie une **nouvelle version du déploiement existant** pour
conserver son URL `/exec`. Utilise l’exécution sous le compte du propriétaire et l’accès
**Tout le monde** si le compte le permet.

#### Migrer les quantités de Stockage

Teste la procédure sur une copie du classeur et vérifie que
`ORGABLUEPRINT_SPREADSHEET_ID` pointe sur cette copie. Lors de la bascule en production,
sauvegarde le classeur et interromps les écritures Stockage de l’ancien déploiement.

1. Dans l’éditeur Apps Script, exécute `previewStockQuantityMigration`. Le journal
   affiche les comptes par unité, les identifiants absents du Wiki qui restent en
   SCU et les lots à examiner. La valeur de l’ancien champ `scu` est reprise
   telle quelle dans `qty`.
2. Pour chaque lot à examiner, confirme sa quantité et son unité dans la
   propriété de script `CORPO_STOCK_MIGRATION_OVERRIDES`. Le format est
   `{"id_du_lot":{"qty":0.125,"unit":"scu"}}`. Relance l’aperçu après chaque
   modification de cette propriété.
3. Après avoir vérifié un aperçu sans exception, exécute `applyStockQuantityMigration`.
   Si les lots concernés ou les corrections ont changé depuis l’aperçu, refais-le.
   Une nouvelle exécution après une migration réussie ne réécrit aucune ligne.
4. Publie le nouveau déploiement à la même URL `/exec` et reprends les écritures
   avec les clients mis à jour.

#### Convertir les jetons déjà distribués

Publie d’abord une nouvelle version avec `CorpoConfig.gs`, en conservant
l’URL `/exec`. Dans l’éditeur Apps Script, sélectionne ensuite `migrateMemberTokensToHashes`
et clique sur **Exécuter**. Cette fonction remplace la propriété par le registre d’empreintes.
Elle peut être exécutée plusieurs fois. Les membres continuent d’utiliser leur jeton habituel.

#### Ajouter, remplacer ou révoquer un jeton

Génère un jeton et son empreinte dans PowerShell :

```powershell
$random = [Security.Cryptography.RandomNumberGenerator]::Create()
$bytes = New-Object byte[] 32
$random.GetBytes($bytes)
$random.Dispose()
$token = [BitConverter]::ToString($bytes).Replace('-', '').ToLowerInvariant()
$sha = [Security.Cryptography.SHA256]::Create()
$digest = $sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($token))
$sha.Dispose()
$fingerprint = 'sha256:' + [BitConverter]::ToString($digest).Replace('-', '').ToLowerInvariant()
$token
$fingerprint
```

Remets `$token` en privé au membre. Dans `ORGABLUEPRINT_MEMBERS`, ajoute `$fingerprint`
comme clé dans l’objet `hashes`, avec le pseudo RSI comme valeur. Supprime l’empreinte
pour révoquer un accès. Pour remplacer un jeton, associe la nouvelle empreinte au même pseudo.

### 2. Compiler et lancer sous Windows

Installe Rust stable (cible `x86_64-pc-windows-msvc`), les outils C++ avec le SDK Windows et Python 3.12 x64 pour compiler le compagnon OCR.
Le build de publication utilise `fxc.exe` du SDK pour compiler les shaders GPUI.
Le lanceur utilise aussi les outils de compilation portables du projet quand ils sont présents.
WebView2 est utilisé pour les fiches 3D RSI.

- Lance [`dev.cmd`](dev.cmd) pour compiler et ouvrir l’application en développement.
- Lance [`build-exe.cmd`](build-exe.cmd) pour produire `src-gpui/target/release/corpo-manager.exe`
  et son dossier compagnon `ocr/`. Le premier build télécharge les dépendances Rust et Python.
  L’installateur Windows inclut le moteur OCR et ses modèles.

Au premier lancement, clique sur **Configurer Apps Script**, teste et enregistre l’URL HTTPS
`/exec` du déploiement. **Tester la connexion** affiche **Corpo Manager API v3**.
Connecte-toi avec ton jeton membre. Les réglages de connexion et la couleur d’accent sont
mémorisés dans `%LOCALAPPDATA%\CorpoManagerGPUI\preferences.json`. Un jeton déjà mémorisé
pour la même URL peut être restauré.

## Installer et mettre à jour Corpo Manager

Sur Windows x64, télécharge et lance le fichier `CorpoManager-…-windows-x64-setup.exe`
depuis [GitHub Releases](https://github.com/Palasthan/sc-corpo-manager/releases/latest).
L’application s’installe pour ton compte Windows et apparaît dans le menu Démarrer.
Au premier lancement, configure l’URL Apps Script communiquée au groupe et saisis ton jeton membre.

Quand **Mettre à jour** apparaît, clique dessus. Corpo Manager télécharge et vérifie
l’installateur, termine les écritures en cours, puis se ferme pour appliquer la mise à jour.
Il redémarre avec tes réglages et ton jeton. Pour relancer une vérification, ouvre **Paramètres**.
Si l’installation échoue, ferme les autres instances de Corpo Manager, y compris les
fenêtres 3D RSI, et relance l’installateur de la dernière release.

## Utilisation

Le dock donne accès aux treize onglets. **F11** bascule le plein écran.

- **Mon hangar** rassemble la flotte, les opérations, le suivi du raffinage, les blueprints et
  le solde Tricount d’un membre. **Tableau de bord** affiche les compteurs de la corporation
  et sa prochaine opération.
- **Membres** affiche la dernière shard et la position connue de chaque pilote. Recherche par
  pseudo, shard ou lieu. La pastille indique le temps écoulé depuis le dernier changement
  enregistré. Elle est verte avant 2 h, orange de 2 h à moins de 4 h, rouge à partir de 4 h
  et grise en l’absence de date. Elle peut donc passer à l’orange pendant une longue session
  au même endroit. Fermer le jeu conserve la dernière présence.
- Dans **Flotte**, déclare un vaisseau et gère le pledge de tes vaisseaux. La catégorie en français et la capacité
  cargo en SCU proviennent du Wiki. La fiche affiche les caractéristiques du Wiki et peut ouvrir
  le visualiseur 3D RSI sous Windows.
- **Planning** affiche les opérations de la corporation par semaine. La fiche d’une opération
  permet à chaque membre de choisir **Confirmé** ou **Peut-être**, même sans invitation.
  Le créateur peut inviter d’autres membres dès la création, annuler une invitation en attente
  et modifier le statut de l’opération. À la connexion, les invitations aux opérations planifiées
  à venir sont regroupées dans une fenêtre. **Décliner** retire l’invitation et **Fermer** la reporte.
  Les anciennes inscriptions **Inscrit** apparaissent comme **Invité**, et **Réserve** devient **Peut-être**.
  La bulle sur chaque événement indique son nombre de messages. Tous les membres peuvent lire et écrire
  dans la discussion de la fiche. Les auteurs peuvent corriger ou supprimer leurs messages et l’organisateur
  peut modérer le fil. La discussion ouverte s’actualise toutes les 30 secondes lorsque la fenêtre est active.
  Le premier envoi crée la feuille `operation_messages` dans le classeur du déploiement.
- **Tricount** partage les dépenses et gains en aUEC entiers. Le payeur ou destinataire du gain
  est coché par défaut. Ajoute les participants externes un par un avec **+**.
  Seul le déclarant peut supprimer sa ligne. Une ligne ancienne dont l’auteur est inconnu
  reste consultable. Les anciens montants décimaux sont arrondis à l’unité pour les calculs.
  Un bénéficiaire membre confirme la réception. Pour un virement vers un joueur externe,
  le membre qui l’a envoyé confirme. Tout membre connecté peut valider un virement entre deux
  joueurs externes. L’historique se déploie sous **Règlements reçus**.
- **Fonderie** suit les dépôts, l’heure de fin, la quantité estimée et la récupération du produit.
- **Stockage → Minerais** gère les dépôts du membre connecté, les lots par lieu et le déplacement
  de plusieurs lots filtrés. Les quantités de lots identiques s’additionnent au millième.
  Dans **Ajouter des lots → Capturer avec l’OCR**, survole une infobulle en jeu et appuie sur
  `+` pour la capturer, ou `-` pour retirer la dernière prise. Clique sur **Terminer** et corrige
  les lectures incomplètes dans l’overlay. Les lots arrivent dans le formulaire Stockage.
  Sélectionne le lieu commun dans le catalogue Wiki, vérifie les lignes signalées puis
  clique sur **Enregistrer les lots**. Une collecte reçue se retrouve dans Stockage après
  redémarrage avec le même compte et le même serveur.
- Pour un nouveau lieu de stockage, sélectionne un emplacement du catalogue Wiki. Tu peux conserver
  le lieu enregistré quand tu modifies un lot existant.
- **Stockage → Composants** permet de consulter les composants de la corporation, de les filtrer
  et de les trier. Dans **+ Ajouter des lots**, sélectionne le composant et le lieu pour chaque
  exemplaire. Tu peux modifier ou supprimer tes propres dépôts. Publie la
  version Apps Script qui prend en charge les composants avant de distribuer le client.
- **Salvage** suit les sessions, l’équipage, les volumes, la vente, le partage et les estimations UEX.
- **News** filtre les Comm-links par canal et ouvre la traduction française lorsqu’elle est disponible.
- **Blueprints** présente le catalogue partagé et les recettes du Wiki. Dans **Importer depuis le jeu**,
  sélectionne `StarCitizen` ou `LIVE`, associe les recettes à identifier, puis partage ta sélection.
  Une fois le dossier configuré, le client connecté lit automatiquement `Game.log`, même si
  la détection des blueprints est désactivée. Il partage avec la corporation la shard,
  la position et l’heure du dernier changement, y compris au démarrage si le journal
  contient une présence plus récente. Les journaux restent sur le poste.
  L’application réutilise le dossier et les associations
  d’OrgaBlueprint stockés dans `%LOCALAPPDATA%\OrgaBlueprint`. Pour fusionner les anciens noms de
  recettes, utilise **Corpo Manager → Normaliser les noms depuis le Wiki** dans le classeur.
- **Paramètres** rassemble la connexion, l’apparence et les mesures de performance du classeur.

Les déclarations en attente dans Tricount, Fonderie, Stockage et Salvage peuvent être réessayées
avec le même compte et le même déploiement après redémarrage.

## Structure des données

Dans le classeur partagé, l’onglet `corpo` contient une ligne par enregistrement et les
colonnes `table`, `id` et `json`. Les tables couvrent les membres, la flotte, les opérations,
les inscriptions, le Tricount, la fonderie, le stockage et le salvage. Le catalogue des
possessions est dans l’onglet `Blueprints`.

Pour activer la présence, publie la version de `Code.gs` qui gère `member_presence` sur
le déploiement existant. La première écriture crée la feuille `membre`. Chaque pilote
y conserve une seule ligne, sans historique. Les lectures de `members` associent cette
ligne au profil sans modifier les données de `corpo`.

Les anciennes lignes `users` servent à retrouver les identifiants historiques par pseudo.
Ces identifiants préservent les liens avec la flotte, les opérations et les dépenses.

## Structure du projet

| Répertoire | Contenu |
|---|---|
| `src-gpui/` | Application de bureau, interface GPUI et exécutable Windows |
| `src-core/` | Stockage, jetons et analyse des journaux du jeu, avec ressources embarquées |
| `google-sheet/` | API Apps Script, catalogue et tests du déploiement |

### Vérifications locales

```powershell
cargo test --locked --manifest-path src-gpui/Cargo.toml
cargo test --manifest-path src-core/Cargo.toml
node --test google-sheet/deployment.test.mjs
```

## Jetons et diagnostic

Le jeton est chiffré par DPAPI pour le compte Windows courant dans
`%LOCALAPPDATA%\OrgaBlueprint\corpo-member-token.dat`. L’application réutilise le jeton
uniquement pour l’URL de déploiement associée. La déconnexion ou un refus explicite du
serveur efface ce jeton. Les propriétés Apps Script contiennent le registre d’empreintes
SHA-256 et les pseudos RSI.

Pour mesurer les temps de réponse, ouvre **Paramètres → Performances du classeur**, remets
les compteurs à zéro et navigue entre les onglets. Le panneau indique les temps HTTP,
les temps Apps Script, les lectures du classeur et les accès servis par le cache.

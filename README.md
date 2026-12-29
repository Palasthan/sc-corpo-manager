# Corpo Manager — Star Citizen

Corpo Manager est une application de bureau native pour gérer une corporation Star Citizen,
sa flotte, ses opérations et ses activités partagées.

Le backend est une API REST **Cloudflare Workers + Durable Object (SQLite)** (gratuit, sans carte bancaire). L'app s'y connecte par HTTPS (`Authorization: Bearer`).

## Stack

| Partie | Tech |
|---|---|
| Application de bureau | Rust et GPUI |
| Backend / données | Cloudflare Workers (Hono + TypeScript) + Durable Object SQLite (gratuit) |

## Mise en place

### 1. Déployer le backend Cloudflare (`server/`)

Le backend est hébergé sur Cloudflare Workers avec un Durable Object SQLite (`server/`).

En résumé depuis `server/` (Node.js LTS requis) :

```powershell
cd server
npm install
npx wrangler login
npx wrangler secret put ADMIN_API_KEY
npm run deploy
```

Pour développer et tester en local :

```powershell
npm --prefix server run typecheck
npm --prefix server test
npm --prefix server run dev
```

Pour sauvegarder ou restaurer les données, utilise les routes d’administration `GET /v1/admin/export` et `POST /v1/admin/import` avec l’en-tête `X-Admin-Key`.

#### Créer un membre

Dans **Modération → Créer un membre**, choisis un **handle Corpo Manager** unique et sans espaces.
Ce handle identifie le compte et figure dans les alertes d’incapacité et de mort.
Le nom affiché est facultatif. Si tu le laisses vide, l’application affiche le handle.
Transmets le jeton généré au membre en privé.

#### Ajouter, remplacer ou révoquer un jeton

Génère un jeton et son empreinte dans PowerShell, puis enregistre l’empreinte via `/v1/admin/tokens` :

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

Pour un membre existant, relève son `member_id` avec `GET /v1/admin/tokens` ou son `id`
dans `GET /v1/members`. Ajoute l’empreinte avec `POST /v1/admin/tokens` et le corps
`{ "hash": "...", "member_id": "..." }`. Remets le nouveau jeton au membre en privé,
puis révoque l’ancien avec `DELETE /v1/admin/tokens/<fingerprint>`.

L’API accepte toujours `{ "hash": "...", "handle": "NovaPilot" }` pour les anciens outils.
Ce format crée un compte si le handle est inconnu. Pour un renouvellement, utilise l’ID
afin d’éviter une erreur en cas de changement de handle. Une empreinte déjà enregistrée
ne peut pas être transférée à un autre compte.

### 2. Compiler et lancer sous Windows

Installe Rust stable (cible `x86_64-pc-windows-msvc`), les outils C++ avec le SDK Windows et Python 3.12 x64 pour compiler le compagnon OCR.
Le build de publication utilise `fxc.exe` du SDK pour compiler les shaders GPUI.
Le lanceur utilise aussi les outils de compilation portables du projet quand ils sont présents.
WebView2 est utilisé pour les fiches 3D RSI.

- Lance [`dev.cmd`](dev.cmd) pour compiler et ouvrir l’application en développement.
- Lance [`build-exe.cmd`](build-exe.cmd) pour produire `src-gpui/target/release/corpo-manager.exe`
  et son dossier compagnon `ocr/`. Le premier build télécharge les dépendances Rust et Python.
  L’installateur Windows inclut le moteur OCR et ses modèles.

Au premier lancement, clique sur **Configurer le serveur**, teste et enregistre l’URL HTTPS
du Worker Cloudflare (ex. `https://corpo-manager-api.<sous-domaine>.workers.dev`). **Tester la connexion** affiche **Corpo Manager API v4**.
Connecte-toi avec ton jeton membre. Les réglages de connexion et la couleur d’accent sont
mémorisés dans `%LOCALAPPDATA%\CorpoManagerGPUI\preferences.json`. Un jeton déjà mémorisé
pour la même URL peut être restauré.

## Installer et mettre à jour Corpo Manager

Sur Windows x64, télécharge **`CorpoManager-win-Setup.exe`** depuis
[GitHub Releases](https://github.com/Palasthan/sc-corpo-manager/releases/latest).
L’installation est propre à ton compte Windows. Au premier lancement, configure l’URL
du serveur du groupe et saisis ton jeton membre.

**Depuis une ancienne version Inno Setup**, utilise **Mettre à jour** une dernière fois.
Le fichier `CorpoManager-…-windows-x64-setup.exe` est le programme de migration.
Il reste disponible à chaque publication pour les membres qui sautent des versions.
Il vérifie le nouvel installateur et attend le démarrage du nouveau client avant de
désinstaller l’ancienne copie standard. Les préférences et jetons restent à leur emplacement actuel.

À partir de la v1.3.0, l’application recherche une nouvelle version au lancement puis toutes les
deux heures. Le téléchargement s’effectue en arrière-plan. Clique sur **Redémarrer** dans
le dock pour retrouver ton onglet sans intro et consulter les nouveautés. Une petite fenêtre
animée aux couleurs de ton thème indique la version en cours d’installation. Tu peux aussi
fermer normalement l’application pour installer la mise à jour sans la rouvrir.
Les deux automatismes se règlent dans **Paramètres → Mises à jour**.

Pour accélérer le redémarrage, Velopack installe le moteur OCR dans une seule archive.
La première capture après un changement du moteur peut prendre quelques secondes de plus.
Les captures suivantes réutilisent le moteur local après vérification, même hors connexion.

Si une mise à jour reste en attente, termine tes saisies et captures OCR, ferme les autres
instances et fenêtres 3D RSI, puis réessaie depuis les paramètres. Si nécessaire, relance
l’installateur Velopack officiel. En cas d’échec de la migration, conserve l’ancienne copie
jusqu’au premier démarrage réussi. Les installations Inno personnalisées peuvent nécessiter
une désinstallation manuelle.

### Préparer une publication Windows

Le workflow de tag `vX.Y.Z` vérifie la version Cargo et produit un brouillon GitHub.
Le packaging requiert le SDK .NET 8, `dotnet tool install --global vpk --version 1.2.161`,
Python 3.12 et Node.js. Le SDK .NET est utilisé uniquement pour le packaging.
Le build local ordinaire sans installation Velopack conserve les mises à jour désactivées.

- Le client et la passerelle sont compilés avec la clé publique Ed25519 `CORPO_UPDATE_PUBLIC_KEY`.
  La clé privée `CORPO_UPDATE_PRIVATE_KEY` reste dans l’étape de signature du workflow.
- Le premier paquet est complet. Les suivants utilisent le paquet complet signé de la
  précédente version stable. Le client revient au paquet complet si le delta est inutilisable.
- La CI vérifie les ressources, la reconstruction du delta et la migration directe depuis
  les versions v0.8.0 et v1.2.4 sur des runners Windows éphémères. Le mode `--offline` de la passerelle exige que
  l’installateur et le catalogue signé correspondant soient dans le même dossier.
- Vérifie les notes du brouillon avant publication. Garde tous les artefacts, y compris les
  deux manifestes signés et la passerelle. Pour corriger une version défectueuse, publie
  un correctif avec un numéro supérieur. Publie le brouillon en version stable marquée
  **Latest** avant de prévenir les membres. Les anciens clients consultent uniquement cette
  release. Un client Velopack qui a sauté une version récupère le paquet complet.

## Utilisation

Le dock donne accès aux onglets principaux (ainsi qu’à **Modération** pour les modérateurs et administrateurs ; **Fonderie** est actuellement masquée dans l’interface). **F11** bascule le plein écran.

- **Mon hangar** rassemble la flotte, les opérations, le suivi du raffinage, les blueprints et
  le solde Tricount d’un membre. **Tableau de bord** affiche les compteurs de la corporation
  et sa prochaine opération.
- **Membres** affiche la dernière shard et la position connue de chaque pilote. Recherche par
  pseudo, shard ou lieu. La pastille indique le temps écoulé depuis le dernier changement
  enregistré. Elle est verte avant 2 h, orange de 2 h à moins de 4 h, rouge à partir de 4 h
  et grise en l’absence de date. Elle peut donc passer à l’orange pendant une longue session
  au même endroit. Fermer le jeu conserve la dernière présence.
  L’icône de moniteur dans la première colonne signale que le dernier lieu provient
  de la télémétrie. Elle reste visible après déconnexion jusqu’au prochain lieu issu du journal.
- **Réputations** permet de choisir un membre et de rechercher une organisation dans ses guildes
  et ses factions. Les logos sont intégrés à l’application. Les initiales du nom affiché
  les remplacent si nécessaire. Le client analyse automatiquement `Game.log` et les archives de `LIVE/logbackups`
  toutes les 30 secondes, y compris les sessions jouées pendant son absence. Le client cherche
  les missions du handle connecté. S’il n’en trouve aucune, il accepte le personnage local
  uniquement si les journaux en identifient un seul et confirment sa participation à la fin de la mission.
  Chaque membre doit lancer l’application sur son poste pour synchroniser ses propres archives.
  Les onglets **Réputations** et **Blueprints** vérifient les profils chaque minute en complément
  des notifications du serveur. Les libellés de `Data/Localization/*/global.ini`
  sont lus sur chaque poste, en privilégiant la langue de `user.cfg`. La recherche accepte aussi
  les noms anglais. Avant la 4.10.3, chaque participant reçoit le gain complet. À partir de
  la 4.10.3, le gain est divisé à parts égales entre les participants détectés à la clôture
  de la mission. Le scan crédite uniquement le membre connecté.
  Le serveur reçoit les identifiants techniques de mission, la version, l’heure, le résultat,
  l’indication de partage et le nombre de participants connu. Les identifiants des coéquipiers,
  les journaux, les positions et les traductions restent sur le poste.
  Les rangs sont des **estimations**. Les archives absentes, les missions partielles et les
  changements de version peuvent les fausser. Une activité sans montant ni minimum vérifiable
  reste de rang inconnu. Voir les [limites et le fonctionnement du catalogue](docs/reputations.md).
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
  peut modérer le fil. La discussion ouverte se met à jour en temps réel par WebSocket et s’actualise toutes les 30 secondes lorsque la fenêtre est active.
- **Tricount** partage les dépenses et gains en aUEC entiers. Le payeur ou destinataire du gain
  est coché par défaut. Ajoute les participants externes un par un avec **+**.
  Seul le déclarant peut supprimer sa ligne. Une ligne ancienne dont l’auteur est inconnu
  reste consultable. Les anciens montants décimaux sont arrondis à l’unité pour les calculs.
  Un bénéficiaire membre confirme la réception. Pour un virement vers un joueur externe,
  le membre qui l’a envoyé confirme. Tout membre connecté peut valider un virement entre deux
  joueurs externes. L’historique se déploie sous **Règlements reçus**.
- **Fonderie** *(actuellement désactivée dans le dock)* suit les dépôts, l’heure de fin, la quantité estimée et la récupération du produit.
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
  exemplaire. Tu peux modifier ou supprimer tes propres dépôts.
- **Salvage** suit les sessions, l’équipage, les volumes, la vente, le partage et les estimations UEX.
- **News** filtre les Comm-links par canal et ouvre la traduction française lorsqu’elle est disponible.
- Dans **Paramètres → Apparence**, les vidéos d’intro sont désactivées par défaut.
  Décoche **Animation de fond** pour figer immédiatement les étoiles et réduire les calculs
  d’affichage. Les deux réglages sont mémorisés.
- **Paramètres → Star Citizen** permet de choisir le dossier `StarCitizen` ou `LIVE` contenant
  `Game.log` et de régler la détection des blueprints. Si le chemin manque ou si le journal
  est introuvable, l’application propose ce réglage après la connexion. **Plus tard** permet
  de continuer et reporte le rappel au prochain lancement.
  Une fois le dossier configuré, le client connecté lit automatiquement `Game.log`, même si
  la détection des blueprints est désactivée. En l’absence de flux télémétrique actif,
  il partage avec la corporation la shard,
  les noms des lieux et l’heure du dernier changement, y compris au démarrage si le journal
  contient une présence plus récente. Les journaux restent sur le poste.
- **Paramètres → Télémétrie Star Citizen** vérifie le flux gRPC local sur
  `127.0.0.1:2942`. Active **Game Telemetry** dans le jeu puis copie **Game Telemetry
  Passphrase** dans le champ masqué et clique sur **Vérifier la télémétrie**.
  Windows protège la passphrase après un test réussi. **Oublier** efface cette copie.
  La case est cochée par défaut et grisée tant que le flux n’est pas confirmé.
  Une fois la case décochée, seule une vérification manuelle ouvre brièvement le flux.
  Pour recevoir la shard dans le flux, active aussi **Game Telemetry Debug Info**.
  Si elle manque dans la télémétrie, l’application utilise la shard de la session en cours
  lue dans `Game.log`, même si le lieu reste inchangé.
  Quand le flux est actif et la case cochée, l’application cesse d’analyser les positions
  de `Game.log`. Si une trame ne contient aucun lieu, la dernière position connue reste
  affichée. La position et les alertes sont associées
  au compte connecté à Corpo Manager.
  Pour la position, elle transmet les trois niveaux de lieu, la shard si disponible, l’heure du
  changement et la source. La passphrase et les trames brutes restent sur ton PC.
  Si le flux devient indisponible ou si tu décoches la case, les prochaines positions
  de `Game.log` prennent le relais.
- Dans **Paramètres → Star Citizen**, deux cases permettent de prévenir la corporation
  lorsque tu es incapacité ou lorsque tu meurs dans l’univers persistant.
  Dans **Paramètres → Notifications**, **Incapacité d’un membre** et **Mort d’un membre**
  contrôlent la réception. Ces quatre réglages sont indépendants et activés par défaut.
  Tous les autres membres connectés reçoivent la même phrase, sans le lieu ni la shard.
  Une incapacité suivie d’une mort déclenche deux alertes distinctes.
- En télémétrie, l’application signale une incapacité quand elle reçoit `ACTOR_DOWNED`
  ou quand la santé passe d’une valeur positive à zéro. Les deux signaux d’une même
  chute produisent une seule alerte. Si le jeu signale directement une mort sur la
  trame où la santé tombe à zéro, seule l’alerte de mort est envoyée.
  La valeur de santé reste sur le poste du joueur.
  Sans flux actif, le client utilise le conseil d’incapacité du jeu et les lignes
  `[ActorState] Dead` de `Game.log`.
  Il compare le nom de l’acteur à celui du personnage local dans le journal.
  Le jeu peut omettre ces messages, en particulier lors de certaines morts.
  Le filtre ignore les doublons d’un même événement pendant trois secondes.
  Pour le conseil d’incapacité du journal, souvent répété, ce délai passe à trois minutes.
- **Raffinage terminé** affiche le nom de la station et le nombre de commandes terminées
  quand le jeu les annonce dans `Game.log`. Cette notification est locale et activée par défaut.
  Tu peux la désactiver dans **Paramètres → Notifications**. Elle fonctionne aussi avec la
  télémétrie active ou la détection des blueprints désactivée.
- **Blueprints** présente le catalogue partagé et les recettes du Wiki.
  Dans la fiche d’une recette, **Où obtenir le blueprint** affiche en premier les missions
  pour lesquelles au moins un membre a le rang estimé requis. Les fiches regroupent les
  variantes aux mêmes conditions et conservent leurs liens Wiki. Seul le rang minimum
  est affiché. La sélection des membres tient aussi compte du rang maximum inclus lorsqu’il
  existe. Un rang manquant ou ambigu reste inconnu. Les autres prérequis, dont les
  missions préalables et les délais de reprise, sont à vérifier en jeu. Les missions
  signalées comme non publiées par le Wiki apparaissent en dernier.
  À la première installation, indique le dossier `StarCitizen` ou `LIVE` si l’application ne le connaît pas déjà.
  Si la détection est activée, le client analyse automatiquement en arrière-plan `Game.log` et
  toutes les archives `.log` de `logbackups` dès que le dossier est validé.
  Les membres déjà équipés bénéficient du même rattrapage une seule fois après la mise à jour.
  Une fois le rattrapage terminé pour ton compte sur ce poste, les lancements suivants
  (mises à jour comprises) se limitent à `Game.log` et aux cinq archives les plus récentes.
  Le client ajoute les recettes reconnues qui te manquent et affiche la notification habituelle
  pour chaque ajout confirmé. Le suivi en direct reste actif pendant l’analyse.
  La notification affiche les matériaux et les quantités du catalogue local quand la liste
  est complète. Si le Wiki est disponible, le client charge les détails par identifiant de recette.
  Lorsque plusieurs recettes ont le même nom, ouvre l’onglet **Wiki** pour choisir la bonne fiche.
  Dans **Importer depuis le jeu**,
  analyse les journaux du dossier enregistré dans les paramètres, associe les recettes à identifier,
  puis partage ta sélection. L’application réutilise le dossier et les associations
  d’OrgaBlueprint stockés dans `%LOCALAPPDATA%\OrgaBlueprint`. Pour fusionner et normaliser
  d’anciens noms de recettes depuis le Wiki, utilise la route d’administration
  `POST /v1/admin/blueprints/normalize`.
- **Modération** *(réservé aux modérateurs et administrateurs)* permet d’envoyer des annonces
  en temps réel personnalisées (titre, texte, couleur, icône Lucide, son et destinataires),
  de créer un membre avec génération immédiate de son jeton, et — pour les administrateurs —
  d’attribuer ou révoquer le rôle de modérateur.
  Après publication d’une version stable, un administrateur peut cliquer sur **Notifier tous les clients connectés**.
  Les clients Velopack vérifient alors la version signée et la téléchargent selon leurs préférences.
  Si le téléchargement automatique est désactivé, le dock propose **Télécharger**.
  La notification apparaît quand le téléchargement et la vérification sont terminés et que
  l’application peut redémarrer. Le compteur indique les sessions ayant reçu la demande de vérification.

Les déclarations en attente dans Tricount, Fonderie, Stockage et Salvage peuvent être réessayées
avec le même compte et le même serveur après redémarrage.

## Structure des données

Les données sont stockées dans le Durable Object SQLite du Worker (`server/src/db/schema.ts`).
Les tables couvrent notamment les comptes et jetons (`members`, `member_tokens`), la présence
(`member_presence`, `member_presence_v2`), la flotte (`ships`), le planning (`operations`,
`participants`, `operation_messages`), le Tricount (`expenses`, `expense_receipts`), la fonderie
(`refinery_jobs`), les stocks (`stock_lots`, `stock_deposit_receipts`, `component_stock`), le
salvage (`salvage_sessions`), les blueprints (`blueprints`, `blueprint_holders`,
`blueprint_wishlist`) et la déduplication des alertes (`player_alert_receipts`).

### Alertes d’incapacité et de mort

Dès qu’une alerte est prête, le client réveille le WebSocket de présence pour envoyer
`request_id`, `occurred_at` et `telemetry`. Les alertes passent avant les positions en attente.
Le chargement des images et l’affichage des notifications se font en parallèle des échanges réseau.
Sans accusé de réception sous trois secondes, il réutilise le même identifiant par HTTP.
Le signalement expire après 15 secondes.

| Événement WebSocket | Accusé | Secours HTTP | Catégorie | Icône | Son |
|---|---|---|---|---|---|
| `incapacitation` | `incapacitation_ack` | `POST /v1/incapacitation` | `member_incapacitated` | `briefcase-medical` | `incapacitated.wav` |
| `death` | `death_ack` | `POST /v1/death` | `member_dead` | `ghost` | `dead.wav` |

Le serveur choisit une seule phrase par alerte et utilise le pseudo du compte authentifié.
La migration 5 reprend les reçus de la migration 4 dans `player_alert_receipts` pour filtrer
séparément les deux événements. Une alarme du Durable Object efface les reçus après trois minutes.

Les notifications, y compris celles de `POST /v1/admin/notify`, acceptent un champ
facultatif `icon` contenant un nom Lucide tel que `briefcase-medical`. Le client charge
l’icône embarquée si aucune image n’est disponible. Une icône inconnue est ignorée.

### Présence des membres

Déployer le Worker avant le nouveau client. Au démarrage, le Durable Object ajoute
`member_presence_v2` sans modifier les profils `members` ni les présences `member_presence`.
Chaque table conserve une seule position par membre. Les anciens libellés restent lisibles.

- Les anciens clients continuent de lire et d’écrire dans `member_presence` avec
  `GET /v1/members` et `PUT /v1/presence`. Ils ne voient pas les mises à jour propres à la V2.
- Le client demande `presence=v2` sur le WebSocket des notifications. À chaque connexion,
  il reçoit la liste des membres avec leur dernière position. Le serveur diffuse ensuite les
  changements aux clients compatibles. La migration 3 ajoute le booléen `telemetry`
  à `member_presence_v2` avec la valeur initiale `false` pour les positions existantes.
  Un changement de source est transmis même si le lieu reste identique.
- Le client regroupe les changements pendant une seconde puis envoie
  `shard`, `system_name`, `parent_name`, `location_name`, `presence_at` et `telemetry` sur ce canal.
  Si le canal est indisponible ou sans accusé de réception après cinq secondes, il utilise
  `PUT /v1/presence/v2`. Le serveur détermine le membre à partir du jeton.
  Tant que le WebSocket est synchronisé, l’onglet Membres actualise les durées localement.
  À défaut, il relit les présences par HTTP toutes les 60 secondes.
  `GET /v1/members?presence=v2` et `GET /v1/bootstrap?resources=members&presence=v2`
  renvoient la présence la plus récente, avec priorité à la V2 à date égale.
- Pour les positions issues de `Game.log`, le poste de l’émetteur convertit les identifiants en noms avec son
  `global.ini` et les ressources embarquées. Le catalogue du Wiki complète la
  hiérarchie. Les trois colonnes contiennent par exemple `Stanton`, `Crusader`
  et `Orison`. Tous les lecteurs voient « Orison · Crusader · Stanton ».
  Pour une destination quantique numérique, le client cherche le nom indiqué par
  `InitializeSlotMetadata_Success` dans la même session. Seule l’arrivée confirmée
  déclenche le changement de lieu. Sans nom connu, le client conserve le lieu précédent.
  Un système seul efface les niveaux plus précis. Un changement de shard seul
  conserve la position précédente.

### Identifiants des membres et migrations 7 à 9

Déploie le Worker avant le client. Sauvegarde la base avant le déploiement.
Le Durable Object applique chaque migration au démarrage dans une transaction SQLite.
Un conflit d’identifiants annule la migration. Les jetons existants restent valides
et les jetons révoqués restent révoqués.

- `members.id` est permanent. Les nouveaux comptes reçoivent un UUID aléatoire.
- La migration 7 conserve en priorité l’ID de `members`, puis l’ancien ID utilisateur.
  Pour les comptes créés uniquement par jeton, elle enregistre l’ID que l’ancien
  serveur calculait à partir du handle normalisé.
- La migration 8 supprime `legacy_users`. Les anciens snapshots d’import restent compatibles.
  L’import intègre les lignes `users` directement dans `members` selon le même ordre
  de priorité. Le compteur `counts.members` inclut tous les comptes ainsi créés.
- La migration 9 supprime définitivement les colonnes `rank`, `joined_at`, `notes` et
  `created_at` de `members`. Les anciens clients peuvent encore envoyer un rang ou
  des notes, mais le serveur les ignore. Les rôles et les dates de création des
  jetons restent inchangés.
- `member_tokens.member_id` référence `members.id`. Les profils historiques auparavant
  visibles uniquement avec un jeton actif conservent cette règle de visibilité.
- Les possessions et les équipages historiques sont rattachés aux ID connus.
  Les propriétaires introuvables conservent leur libellé et restent sans attribution.
  L’inscription ultérieure d’un homonyme ne lui transfère aucun de ces biens.
- Le catalogue fournit `holder_ids` en plus des noms dans `holders`, et les dépôts
  de fonderie fournissent `owner_id`. Les anciens clients peuvent encore lire les noms.

## Structure du projet

| Répertoire | Contenu |
|---|---|
| `src-gpui/` | Application de bureau, interface GPUI et exécutable Windows |
| `src-core/` | Stockage, jetons et analyse des journaux du jeu, avec ressources embarquées |
| `server/` | Backend REST v4 Cloudflare Workers (Hono + TypeScript + Durable Object SQLite) |
| `minerai-ocr/` | Compagnon Python OCR pour la capture des infobulles de minerais |
| `packaging/` | Packaging Velopack, migration Inno Setup et signature des mises à jour |

### Vérifications locales

```powershell
npm --prefix server run typecheck
npm --prefix server test
cargo test --locked --manifest-path src-gpui/Cargo.toml
cargo test --manifest-path src-core/Cargo.toml
```

## Jetons

Le jeton est chiffré par DPAPI pour le compte Windows courant dans
`%LOCALAPPDATA%\OrgaBlueprint\corpo-member-token.dat`. L’application réutilise le jeton
uniquement pour l’URL de déploiement associée. La déconnexion ou un refus explicite du
serveur efface ce jeton. La table `member_tokens` du Durable Object associe chaque empreinte
SHA-256 à l’identifiant permanent du membre.

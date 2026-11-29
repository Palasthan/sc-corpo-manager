# Corpo Manager — Star Citizen

Application **desktop** (Tauri v2 + React + TypeScript) pour gérer une corporation Star Citizen :
membres et grades, flotte de vaisseaux, opérations planifiées avec inscriptions.

Le backend est un **Google Apps Script** déployé en web app, qui stocke tout dans un Google Sheet
(gratuit, aucune carte bancaire). L'app s'y connecte par HTTP.

## Stack

| Partie | Tech |
|---|---|
| Desktop | Tauri v2 (Rust + webview native) |
| UI | React 19 + TypeScript + Vite + React Router |
| Backend / données | Google Apps Script + Google Sheet (gratuit) |

## Mise en place

### 1. Préparer le déploiement Apps Script commun

Sur une copie de test du classeur OrgaBlueprint, ouvre **Extensions → Apps Script** et
reporte les trois fichiers de [`google-sheet/`](google-sheet/) dans le même projet.

| Fichier | Rôle |
|---|---|
| [`Code.gs`](google-sheet/Code.gs) | Point d’entrée HTTP commun et actions Corpo Manager |
| [`BlueprintCatalog.gs`](google-sheet/BlueprintCatalog.gs) | Catalogue OrgaBlueprint, menus et déclencheurs du classeur |
| [`ImportBlueprints.gs`](google-sheet/ImportBlueprints.gs) | Ancien format d’envoi et service d’import partagé |

Dans un projet OrgaBlueprint existant, remplace l’ancien contenu du fichier `Code.gs`
par le nouveau et utilise `BlueprintCatalog.gs` pour les fonctions OrgaBlueprint.
Remplace aussi l’ancien `ImportBlueprints.gs`. Le projet doit définir un seul `doPost`
et une seule version de chaque fonction de menu ou de déclencheur. Si `skyse.gs` est
présent dans le projet, retire ses anciens points d’entrée et définitions Corpo Manager.

Dans **Paramètres du projet → Propriétés du script**, configure ou conserve :

- `ORGABLUEPRINT_SPREADSHEET_ID` avec l’identifiant du classeur de ce déploiement.
- `ORGABLUEPRINT_MEMBERS` avec le registre des empreintes et des pseudos RSI des membres.
  Sur un nouveau déploiement, initialise la propriété avec `{"version":1,"hashes":{}}`.

Exécute `verifyBlueprintImportSetup` dans l’éditeur pour vérifier le catalogue. Le script
Corpo Manager initialise l’onglet `corpo` au premier accès aux données. Après validation sur
la copie de test, publie une **nouvelle version du déploiement OrgaBlueprint existant** pour
conserver son URL `/exec`. Utilise l’exécution sous le compte du propriétaire et l’accès
**Tout le monde** si le compte le permet.

#### Convertir les jetons déjà distribués

Publie d’abord une nouvelle version avec le `ImportBlueprints.gs` mis à jour, en conservant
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

### 2. Configurer l'app

Dans `.env.local` à la racine du projet, mets cette URL :

```
VITE_APPS_SCRIPT_URL=https://script.google.com/macros/s/XXXX/exec
```

Dans l’application installée, tu peux aussi coller l’URL dans **Paramètres → Backend (Apps Script)**.
Si l’URL manque au démarrage, passe par **Continuer en mode local** pour atteindre les paramètres.
**Tester la connexion** doit indiquer **Corpo Manager API v3**. Enregistre ensuite l’URL et
connecte-toi pour activer **Envoyer à la corpo**.

### 3. Lancer

```bash
npm install
npm run tauri dev                       # développement (fenêtre desktop)
npm run tauri build -- --bundles nsis   # installateur Windows .exe
```

Sous Windows, lance [`.\dev.cmd`](dev.cmd) dans PowerShell pour ouvrir la fenêtre de développement.
Le lanceur détecte aussi le Node.js d’IntelliJ et les outils Rust installés localement pour ce projet.
Il lance Tauri dès que le serveur Vite répond.
Double-clique sur [`build-exe.cmd`](build-exe.cmd) pour générer l’installateur sans argument.
L’installateur `.exe` se trouve dans `src-tauri/target/release/bundle/nsis/`.

> Prérequis Windows : Node.js, Rust (`rustup`, cible `x86_64-pc-windows-msvc`),
> Visual Studio Community avec le workload C++, WebView2 (Windows 10/11 l'a déjà).

## Utilisation

1. Colle ton **jeton membre** sur l’écran de connexion. Apps Script retrouve ton pseudo RSI
   et le profil correspondant. Sous Windows, le jeton validé est mémorisé pour ce déploiement.
2. Chaque membre peut éditer son profil, déclarer et modifier ses vaisseaux, créer une
   opération et s’inscrire aux opérations. Le créateur gère son opération et ses inscriptions.
   Le Tableau de bord et la Flotte réutilisent leurs lectures pendant 60 secondes.
   **Actualiser** force la lecture du classeur. Un nouveau vaisseau apparaît pendant
   l’enregistrement. En cas d’échec, **Réessayer** renvoie la même déclaration.
   Dans **Stockage**, un dépôt partagé appartient au membre connecté et apparaît
   immédiatement. Les quantités s’additionnent au millième pour un même propriétaire,
   une même marchandise, un même lieu et une même qualité. Un dépôt non confirmé peut
   être renvoyé depuis ce poste après avoir rouvert la page.
3. Le catalogue partagé s’affiche dans **Blueprints** une fois connecté. Clique sur
   **Actualiser** pour lire les dernières possessions dans le classeur commun.
   Dans **Importer depuis le jeu**, sélectionne le dossier `StarCitizen` ou `LIVE`, puis
   lance l’analyse. Associe les recettes à identifier à une entrée du catalogue et
   sélectionne les recettes à partager. **Envoyer à la corpo** enregistre les possessions
   pour le membre connecté et actualise le catalogue. Les journaux restent sur le PC.
   Corpo Manager réutilise le dossier et les associations de l’ancien outil dans
   `%LOCALAPPDATA%\OrgaBlueprint`.
   Les acquisitions sont enregistrées sous le nom de recette du Wiki. Pour corriger
   les anciens noms de variantes, reporte `BlueprintCatalog.gs`, puis utilise
   **OrgaBlueprint → Normaliser les noms depuis le Wiki** dans le classeur. La fonction
   fusionne les détenteurs des lignes qui correspondent à la même recette canonique.
4. En mode local, **Blueprints** propose encore les données embarquées, l’import CSV ou une
   source externe indiquée par `VITE_BLUEPRINTS_URL` ou dans l’écran.

## Structure des données (dans le Sheet, onglet `corpo`)

| table | id | json |
|---|---|---|
| `members` | identifiant du membre | `{handle, display_name, rank, status, joined_at, notes}` |
| `ships` | généré | `{owner_id, name, model, manufacturer, location, status}` |
| `operations` | généré | `{title, description, start_time, location, status, created_by}` |
| `participants` | `opId__memberId` | `{operation_id, member_id, role, status}` |

Les anciennes lignes `users` servent uniquement à retrouver les identifiants historiques lorsque
le pseudo suit le même compte. Garder ces identifiants préserve les liens avec les vaisseaux,
opérations et dépenses. Les anciens identifiants de connexion et mots de passe ne donnent plus accès à l’API.

Vérification locale du routage commun et de l’import :

```powershell
node --test google-sheet/deployment.test.mjs
cargo test --locked --release --manifest-path src-tauri/Cargo.toml --lib
```

## Structure du projet

```
src/
  lib/api.ts            client HTTP vers Apps Script (POST JSON en text/plain)
  lib/db.ts             accès données (members, ships, operations, participants) + libellés
  lib/types.ts          types TypeScript
  context/AuthContext.tsx  session (token + user + profil membre)
  components/Layout.tsx    barre de navigation inférieure
  pages/                écrans métier (Blueprints, Membres, Flotte, Planning, etc.)
google-sheet/           backend commun et catalogue à reporter dans Apps Script
src-tauri/              coque Tauri (Rust)
```

## Sécurité (à savoir)

Le jeton Windows est chiffré par DPAPI pour le compte Windows courant dans
`%LOCALAPPDATA%\OrgaBlueprint\corpo-member-token.dat`. Il est associé à l’URL du déploiement
et effacé à la déconnexion ou après un refus explicite du serveur. La version navigateur
conserve le jeton en mémoire pendant la session. Les propriétés du script et l’accès en
édition au classeur sont réservés aux responsables de confiance.
Après migration, les propriétés Apps Script stockent uniquement les empreintes SHA-256 et
les pseudos RSI. Si un ancien jeton a pu être lu ou partagé, remplace-le puis révoque l’ancien.

## Mesurer les performances

Dans **Paramètres → Performances du classeur**, remets les compteurs à zéro, puis ouvre
le Tableau de bord, la Flotte et Mon hangar. Reviens dans les paramètres pour voir les
appels HTTP, les lectures entièrement servies par le cache et le temps de chargement des données.
Utilise **Actualiser** sur un écran pour comparer avec une lecture du classeur.
Publie le `Code.gs` à jour pour voir le temps de lecture de `corpo` et l’attente du verrou.
Le diagnostic reste en mémoire et ne génère aucune requête supplémentaire.

Les tables de gestion sont stockées dans `corpo`, avec une ligne par enregistrement et les colonnes `table`, `id` et `json`.

# Réputations des membres

## Fiabilité

Chaque profil contient les observations du membre authentifié. La corporation voit ses agrégats,
avec la date de leur dernière mise à jour. Le jeu ne fournit pas son solde initial dans les
journaux étudiés. Les montants connus sont additionnés à partir de zéro par organisation et
par catégorie. Chaque fiche regroupe les progressions de l’organisation, par exemple
« Affinity », « Faction » et « Hauling ». Chacune garde ses points, ses rangs et sa barre de progression.
Chaque segment correspond à un seuil positif distinct. Les segments turquoise indiquent
les paliers atteints. Le remplissage bleu du segment en cours et le pourcentage indiquent
la progression vers le prochain rang.
La liste compte chaque organisation visible une seule fois.

Le client embarque les [logos du Wiki et les images fournies au projet](../src-gpui/assets/reputations/README.md).
Il les associe au nom du catalogue avant traduction et les réutilise hors ligne.
En l’absence de logo, la fiche affiche les initiales du nom affiché sur le poste.

Un minimum ne s’applique que pour une réussite personnelle sur une mission non partageable,
avec la version exacte, le même commanditaire et un prérequis positif correspondant au nom
et au seuil d’un rang de cette échelle. Il peut relever le total avant le gain. Le résultat
reste estimatif après ajout d’une récompense. Les échecs, abandons et événements non reconnus
ne produisent aucun gain ni pénalité. Les catalogues indiquent des montants nominaux.
Une réussite partielle non signalée peut donc surestimer le gain. Les remises à zéro, la
décroissance et les effets non documentés ne sont pas déduits.

### Missions partagées

Le scan privilégie les fins de mission du handle connecté. Si le handle ne correspond
à aucune mission, il attend la lecture de toutes les archives et de `Game.log`. Il accepte
alors un seul personnage identifié par `AccountLoginCharacterStatus_Character` avec
`STATE_CURRENT`. La ligne `EndMission` doit identifier ce personnage dans la même session.
Si les journaux identifient plusieurs personnages, seul le handle exact est utilisable.
Les noms de personnages restent dans l’index du poste. Un nom trouvé uniquement dans
une fin de mission ne suffit pas pour déduire le personnage local.

Seule une ligne `EndMission` attribuée au membre connecté déclenche une
observation. Le client regroupe les arrivées `PlayerJoined` et départs `PlayerLeft` par
identifiant de mission, jusqu’à `MissionEnded` ou, à défaut, `EndMission`. Pour une mission
reçue, il ajoute l’auteur indiqué par `MissionShared` sauf si celui-ci est parti. Le joueur
qui analyse son journal est compté une seule fois. La taille du groupe de jeu n’intervient pas.

La version du jeu inscrite dans le journal détermine le partage, même si le serveur utilise
un catalogue voisin. Avant la 4.10.3, chaque participant reçoit la totalité du gain nominal,
y compris pour un contrat reçu sans effectif connu. À partir de la 4.10.3 incluse, le gain
est divisé à parts égales entre les participants encore présents à la clôture.
Seule la part du membre authentifié s’ajoute à son profil. Les fractions sont
conservées jusqu’à l’arrondi du total par catégorie. Chaque autre joueur doit avoir son
propre scan. Les journaux ne confirment ni les montants réellement versés ni l’implication
de chaque participant. Une arrivée ou un départ manquant peut fausser l’estimation.
Depuis la 4.10.3, une mission reçue sans effectif déterminable reste exclue. Les anciennes observations
sans indication de partage et sans effectif gardent le montant nominal jusqu’à leur relecture.

Si la compilation exacte manque, la compilation la plus proche de la même série majeure
et mineure est utilisée pour les gains nominaux uniquement. Les compteurs de l’API peuvent
se recouper, notamment si une mission rapporte des points à une faction et un gain inconnu
à une guilde.

## Audit local du 28 décembre 2026

Sur 219 fichiers LIVE, une première lecture a identifié 739 fins de mission, dont 638 réussites,
31 échecs, 69 abandons et une désactivation. Le parseur Rust a retrouvé une définition technique
pour 633 réussites et un partage pour 168. Une deuxième lecture immédiate n’a ajouté aucun doublon.

Le rapprochement des UUID avec les trois catalogues 4.10.2, 4.10.3 et 5.0.0 a retrouvé 385 des
638 réussites. Dans ces 385 cas, le nom technique concordait également. Seules 206 présentaient
un montant chiffré associé à une organisation avant exclusion des partages. Dans les 28 pages
5.0 consultées, les 292 contributions de catégorie `Guild` avaient toutes un montant absent.
Cette couverture ne garantit pas la concordance avec le mobiGlas. Aucun rang réel de référence
n’a été fourni pour une comparaison.

## Sources et variantes

Depuis la 5.0, les montants de [SCMDB](https://scmdb.net/) sont prioritaires pour chaque
contrat. Le Wiki complète les contrats absents ou sans récompense chiffrée dans SCMDB.
Les points des deux sources ne se cumulent jamais pour une même mission. Le serveur
utilise les échelles de chaque catégorie et fournit les clés de traduction des noms
et des rangs. Le client les cherche dans le `global.ini` local, puis utilise ses libellés de secours.

Si l’échelle historique manque pour une catégorie chiffrée, le serveur utilise la dernière
échelle SCMDB publiée pour cette même catégorie. Ce rang estimatif est signalé comme
partiel. Le calcul des gains et des minimums historiques reste indépendant de cette échelle.

Pour les versions antérieures, un identifiant de variante inconnu du Wiki peut être
rapproché de son parent uniquement si SCMDB fournit une relation explicite et unique.
Le calcul réutilise alors les points du parent dans le catalogue historique. Il ne
transpose pas les gains 5.0 aux missions 4.10. Ces estimations restent signalées
comme partielles. Les organisations sont regroupées par nom exact et non ambigu
quand leurs identifiants diffèrent entre les deux sources.

## Exploitation

Déployer le Worker avant le client. Les migrations SQLite 10 et 11 sont additives.
La migration 12 programme le recalcul des profils existants à partir des événements déjà
synchronisés. Une alarme traite un membre à la fois, sans nouvelle lecture des journaux.
La première activation du Durable Object sans catalogue SCMDB déclenche sa collecte.
La tâche de 04 h 13 UTC interroge [les versions du Wiki](https://api.star-citizen.wiki/api/game-versions)
et [les versions de SCMDB](https://scmdb.net/data/versions.json) une fois par jour
et met en file les catalogues LIVE depuis la série 4.10. Une alarme du Durable Object traite
un fichier SCMDB par nouvelle version, une page de 200 missions du Wiki, une page de factions
ou une fiche d’organisation à la fois.
Les requêtes sont normalement espacées de trois secondes. Une erreur diffère la version
de trente minutes. Les catalogues publiés restent lisibles. Un catalogue initial peut donc
être absent jusqu’au premier passage de la tâche et à la fin de sa collecte.

Les pages du Wiki peuvent répéter des UUID aux limites de pagination. Le catalogue indique
`incomplete=1` si le nombre d’identifiants uniques diffère du total annoncé. Une perte de plus
de 5 % suspend la publication. Les missions absentes restent non résolues. Chaque publication
déclenche un recalcul chronologique par membre, puis une invalidation WebSocket.

Les routes authentifiées de l’API v4 conservent le préfixe `/v1`.

- `GET /v1/reputations/catalog/versions` liste les catalogues publiés.
- `GET /v1/reputations/catalog/:version` expose les définitions et les échelles d’une version.
- `POST /v1/reputations/sync` accepte jusqu’à 200 événements du membre du jeton. Le serveur
  recalcule les points et déduplique par membre et occurrence. Un événement incomplet peut
  être enrichi ultérieurement avec sa définition, une indication de partage ou le nombre
  de participants (`participant_count`, entier positif incluant le membre). Les identifiants
  des participants restent locaux. Le serveur confirme la prise en charge par
  `participant_counts: true`, ce qui permet de réessayer après une mise à jour du serveur.
- `GET /v1/reputations` et la ressource `reputations` du bootstrap exposent les agrégats.

Sur Windows, le répertoire `%LOCALAPPDATA%\CorpoManagerGPUI\reputations` contient les définitions
mises en cache, les curseurs des fichiers et les événements en attente. L’index est isolé par
serveur, membre et handle. Un lot ne quitte la file qu’après confirmation HTTP. Une réinstallation
peut rejouer les fichiers encore présents sans doubler les points déjà enregistrés.
Lors de la première analyse avec le comptage des participants, le client relit une fois
les fichiers disponibles et renvoie les observations enrichies, y compris celles déjà
synchronisées. Il conserve les événements dont les journaux ont disparu.

La première analyse avec la détection du personnage local relit également les journaux
déjà parcourus. Si le serveur renvoie une liste de profils sans celui du membre connecté,
le client peut renvoyer son historique local déjà confirmé. Les identifiants de mission
évitent les doublons. Les vues Réputations et Blueprints relisent les profils chaque
minute pour rattraper une notification manquée, même lorsque la présence est à jour.

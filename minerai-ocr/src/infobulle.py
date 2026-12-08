"""Lecture des infobulles d'inventaire : nom, qualité (bleu) et quantité (jaune).

L'infobulle est **localisée automatiquement** dans la capture plein écran,
sans calibration : ancrée sur sa pastille violette (seul rectangle violet
plein de l'interface), suivie sur sa ligne par la qualité puis la case jaune
de la quantité. Le cadre de la tuile survolée permet de lire sa qualité
et son multiplicateur (« 500Q 20x »).
"""

from __future__ import annotations

import zlib
import re
from dataclasses import dataclass

import cv2
import numpy as np

from .config import Config
from .ocr import MoteurOCR

_MOTIF_QUALITE_TUILE = re.compile(r"[^\w]*([0-9]{1,4})[^\w]*")
_MOTIF_COMPTE = re.compile(r"[^\w]*([1-9][0-9]{0,4})\s*[x×][^\w]*", re.IGNORECASE)
_I_INITIAL_MAL_LU = re.compile(r"(?<!\w)[l\[\]](ce|ron)\b", re.IGNORECASE)
_VOLUME_SCU = re.compile(r"\s*([0-9]+(?:[.,][0-9]+)?)\s*SCU\s*", re.IGNORECASE)
_VOLUME_UNITE_DEFORMEE = re.compile(r"\s*([0-9]+[.,][0-9]+)\s*[0-9]*[A-Za-z]+\S*\s*")
_CONFIANCE_VOLUME = 0.92


@dataclass(frozen=True)
class LectureInfobulle:
    """Ce qu'on a réussi à lire dans une infobulle."""

    cls: str | None
    qualite: int | None
    quantite: float | None
    marque_x: bool
    score: float
    texte: str
    multiplicateur: int | None = None


class LecteurInfobulle:
    """Extrait zone, masques de couleur et valeurs d'une infobulle."""

    def __init__(
        self,
        cfg: Config,
        moteur: MoteurOCR,
    ) -> None:
        self._cfg = cfg
        self._moteur = moteur
        # Dernière région lue par la recherche automatique (mode debug).
        self._derniere_zone: np.ndarray | None = None
        # Cache de la qualité par contenu de la bande lue (crc32).
        self._cache_qualite: dict[tuple, tuple] = {}
        self._cache_tuiles: dict[tuple, tuple[int | None, int, float] | None] = {}
        self._derniere_pastille: tuple[tuple, tuple[str, float]] | None = None
        self._dernier_titre: tuple[tuple, tuple[str, float]] | None = None
        self._derniere_case: tuple[tuple, tuple[float | None, str, float]] | None = None

    @property
    def derniere_zone(self) -> np.ndarray | None:
        """Région lue au dernier appel de :meth:`lire_ecran`."""
        return self._derniere_zone

    def charger_ocr(self) -> None:
        self._moteur.charger()

    # ------------------------------------------------------------------
    # Masques de couleur (aussi utilisés par le mode debug)
    # ------------------------------------------------------------------
    def masques(self, zone_bgr: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
        """Retourne (masque qualité, masque quantité) en image BGR."""
        return (
            self._masque_couleur(zone_bgr, self._cfg.qualite_hsv_min, self._cfg.qualite_hsv_max),
            self._masque_couleur(zone_bgr, self._cfg.quantite_hsv_min, self._cfg.quantite_hsv_max),
        )

    def _masque_couleur(
        self,
        zone_bgr: np.ndarray,
        bas: tuple[int, int, int],
        haut: tuple[int, int, int],
        decalage: int = 0,
    ) -> np.ndarray:
        """Garde les pixels de la teinte voulue, en blanc sur noir, agrandis."""
        hsv = cv2.cvtColor(zone_bgr, cv2.COLOR_BGR2HSV)
        if decalage:
            hsv[:, :, 0] = (hsv[:, :, 0].astype(np.int16) - decalage) % 180
        masque = cv2.inRange(
            hsv, np.array(bas, dtype=np.uint8), np.array(haut, dtype=np.uint8)
        )

        # Recadrage serré sur le texte détecté : l'OCR est bien plus fiable
        # sur un glyphe isolé que sur une bande avec du vide autour.
        ys, xs = np.nonzero(masque)
        if xs.size == 0:
            return cv2.cvtColor(masque, cv2.COLOR_GRAY2BGR)
        marge = 3
        x0 = max(0, int(xs.min()) - marge)
        x1 = min(masque.shape[1] - 1, int(xs.max()) + marge)
        y0 = max(0, int(ys.min()) - marge)
        y1 = min(masque.shape[0] - 1, int(ys.max()) + marge)
        masque = masque[y0 : y1 + 1, x0 : x1 + 1]

        facteur = self._cfg.infobulle_upscale
        if facteur > 1.0:
            masque = cv2.resize(
                masque, None, fx=facteur, fy=facteur, interpolation=cv2.INTER_CUBIC
            )
            _, masque = cv2.threshold(masque, 96, 255, cv2.THRESH_BINARY)
        masque = cv2.copyMakeBorder(masque, 16, 16, 16, 16, cv2.BORDER_CONSTANT, value=0)
        return cv2.cvtColor(masque, cv2.COLOR_GRAY2BGR)

    def _preparer_gris(self, zone_bgr: np.ndarray, facteur: float | None = None) -> np.ndarray:
        """Agrandit et binarise la zone complète (lecture du nom)."""
        gris = cv2.cvtColor(zone_bgr, cv2.COLOR_BGR2GRAY)
        if facteur is None:
            facteur = self._cfg.infobulle_upscale
        if facteur > 1.0:
            gris = cv2.resize(
                gris, None, fx=facteur, fy=facteur, interpolation=cv2.INTER_CUBIC
            )
        gris = cv2.GaussianBlur(gris, (3, 3), 0)
        _, gris = cv2.threshold(gris, 0, 255, cv2.THRESH_BINARY + cv2.THRESH_OTSU)
        gris = cv2.copyMakeBorder(gris, 12, 12, 12, 12, cv2.BORDER_CONSTANT, value=0)
        return cv2.cvtColor(gris, cv2.COLOR_GRAY2BGR)

    # ------------------------------------------------------------------
    # Recherche automatique (aucune calibration)
    # ------------------------------------------------------------------
    @staticmethod
    def _composantes(masque: np.ndarray) -> list[list[int]]:
        """Boîtes (x, y, largeur, hauteur) des taches du masque."""
        nombre, _etiq, stats, _ = cv2.connectedComponentsWithStats(masque, 8)
        return [
            [int(stats[i][0]), int(stats[i][1]), int(stats[i][2]), int(stats[i][3])]
            for i in range(1, nombre)
        ]

    @staticmethod
    def _fusionner(boites: list[list[int]], ecart: int) -> list[list[int]]:
        """Réunit les boîtes à moins de ``ecart`` pixels (chiffres d'un nombre)."""
        restantes = [list(b) for b in boites]
        while True:
            fusion = False
            sortie: list[list[int]] = []
            while restantes:
                courante = restantes.pop()
                i = 0
                while i < len(restantes):
                    autre = restantes[i]
                    if (
                        courante[0] - ecart <= autre[0] + autre[2]
                        and autre[0] - ecart <= courante[0] + courante[2]
                        and courante[1] - ecart <= autre[1] + autre[3]
                        and autre[1] - ecart <= courante[1] + courante[3]
                    ):
                        x1 = max(courante[0] + courante[2], autre[0] + autre[2])
                        y1 = max(courante[1] + courante[3], autre[1] + autre[3])
                        courante = [
                            min(courante[0], autre[0]),
                            min(courante[1], autre[1]),
                            0,
                            0,
                        ]
                        courante[2] = x1 - courante[0]
                        courante[3] = y1 - courante[1]
                        restantes.pop(i)
                        fusion = True
                    else:
                        i += 1
                sortie.append(courante)
            restantes = sortie
            if not fusion:
                return restantes

    @staticmethod
    def _analyser_qualite(texte: str) -> int | None:
        """Entier de qualité lu dans un texte : entier isolé de 1 à 1000.

        Contrairement à une lecture de nombre classique, les décimales (``1.00SCU``)
        et les suffixes (``k``/``M``) sont ignorés : ``1.00SCU 580`` vaut 580,
        pas 580000000.
        """
        meilleur: int | None = None
        for m in re.finditer(r"(?<![\d.,])\d{1,4}(?![\d.,])", texte):
            valeur = int(m.group(0))
            if 1 <= valeur <= 1000 and (meilleur is None or valeur > meilleur):
                meilleur = valeur
        return meilleur

    def localiser(
        self, ecran_bgr: np.ndarray, *, decalage: int | None = None
    ) -> tuple[tuple[int, int, int, int], tuple[int, int, int, int], tuple[int, int, int, int] | None] | None:
        """Localise la ligne de l'infobulle : pastille, qualité, quantité.

        Ancrage : la **pastille violette** portant le nom, seul rectangle
        violet plein de l'interface. Sur sa ligne, de gauche à droite :
        ``[pastille][qualité][case jaune quantité]``. La case jaune est la
        première grappe jaune de taille raisonnable à droite de la pastille ;
        la qualité est la zone comprise entre les deux (les chiffres y sont
        blancs sur un rectangle cyan).

        Retourne ``(pastille, zone qualité, case quantité)`` en pixels de
        l'image fournie, ou ``None``.
        """
        hauteur, largeur = ecran_bgr.shape[:2]
        if hauteur < 8 or largeur < 8:
            return None

        facteur = 2.0 if max(hauteur, largeur) >= 720 else 1.0
        if facteur > 1.0:
            reduit = cv2.resize(
                ecran_bgr, None, fx=1.0 / facteur, fy=1.0 / facteur,
                interpolation=cv2.INTER_AREA,
            )
        else:
            reduit = ecran_bgr
        hsv = cv2.cvtColor(reduit, cv2.COLOR_BGR2HSV)
        if decalage is None:
            decalage = self._decalage_teinte(ecran_bgr)
        if decalage:
            hsv[:, :, 0] = (hsv[:, :, 0].astype(np.int16) - decalage) % 180
        hr, wr = reduit.shape[:2]

        jaune = (self._cfg.quantite_hsv_min, self._cfg.quantite_hsv_max)
        limites = (
            (((128, 80, 80), (165, 255, 255)), ((78, 35, 55), (125, 255, 255)), jaune),
            (((110, 65, 65), (179, 255, 255)), ((62, 25, 50), (133, 255, 255)),
             ((4, 30, 45), (67, 255, 255))),
        )
        choix = None
        for passe, (violet, cyan, jaune) in enumerate(limites):
            masque_violet = cv2.inRange(hsv, *violet)
            if violet[1][0] == 179:
                # Après le magenta, la teinte OpenCV repart de zéro.
                masque_violet |= cv2.inRange(hsv, (0, 65, 65), (8, 255, 255))
            candidats = [
                (x, y, w, h)
                for x, y, w, h in self._composantes(masque_violet)
                if 0.004 * wr <= w <= 0.08 * wr
                and 0.004 * hr <= h <= 0.035 * hr
                and 1.5 <= w / h <= 8.0
                and cv2.countNonZero(masque_violet[y:y + h, x:x + w]) >= 0.55 * w * h
            ]
            ancrage_confirme = False
            for x, y, w, h in sorted(candidats, key=lambda b: b[2] * b[3], reverse=True):
                x0 = x + w
                x1 = min(wr, x + max(16 * w, int(0.18 * wr)))
                y0 = max(0, y - int(0.3 * h))
                y1 = min(hr, y + int(1.5 * h))
                bande = hsv[y0:y1, x0:x1]
                if not bande.size:
                    continue

                # Un badge cyan et une case jaune sur la même ligne permettent
                # de distinguer la pastille des décors violets de la station.
                masque_qualite = cv2.inRange(bande[:, : 4 * w], *cyan)
                badge = any(
                    0.45 * h <= bh <= 1.65 * h and 0.5 * h <= bw <= 4 * h
                    and abs(y0 + by + bh / 2 - (y + h / 2)) <= 0.6 * h
                    for bx, by, bw, bh in self._composantes(masque_qualite)
                    if 0.1 * w <= bx <= 3 * w
                )
                groupes = self._fusionner(
                    [b for b in self._composantes(cv2.inRange(bande, *jaune)) if b[2] >= 3 and b[3] >= 3],
                    3,
                )
                boites = [
                    [x0 + bx, y0 + by, bw, bh]
                    for bx, by, bw, bh in groupes
                    if 0.015 * wr <= bw <= 0.10 * wr
                    and 0.006 * hr <= bh <= 0.05 * hr
                    and 2 <= bw / bh <= 14
                    and 0.65 * w <= bx <= 6 * w
                    and abs(y0 + by + bh / 2 - (y + h / 2)) <= 0.6 * h
                ]
                case = min(boites, key=lambda b: b[0], default=None)
                rang = (badge + (case is not None), w * h)
                if choix is None or rang > choix[0]:
                    choix = (rang, [x, y, w, h], case)
                # Quand la palette normale donne une pastille entière et une
                # case alignée, éviter d'élargir la pastille au décor adjacent.
                if rang[0] == 2 or (passe == 0 and case is not None and w >= 0.018 * wr):
                    choix = (rang, [x, y, w, h], case)
                    ancrage_confirme = True
                    break
            if ancrage_confirme:
                break

        if choix is None:
            return None
        _, chip, boite = choix
        cx, cy, cw, ch = chip

        # Zone qualité : la ligne de la pastille uniquement (pas la ligne
        # au-dessus), de la pastille jusqu'à la case jaune.
        qy0 = max(0, cy - int(0.4 * ch))
        qy1 = min(hr, cy + int(1.4 * ch))
        droite = boite[0] if boite is not None else min(wr, cx + int(5 * cw))
        qualite = [cx, qy0, droite - cx, qy1 - qy0]

        def remettre(b: list[int]) -> tuple[int, int, int, int]:
            marge = 3
            x0 = max(0, int(b[0] * facteur) - marge)
            y0 = max(0, int(b[1] * facteur) - marge)
            x1 = min(largeur, int((b[0] + b[2]) * facteur) + marge + 1)
            y1 = min(hauteur, int((b[1] + b[3]) * facteur) + marge + 1)
            return x0, y0, max(1, x1 - x0), max(1, y1 - y0)

        return (
            remettre(chip),
            remettre(qualite),
            remettre(boite) if boite is not None else None,
        )

    @staticmethod
    def _decalage_teinte(ecran: np.ndarray) -> int:
        # Le texte cyan opaque de l'inventaire fournit une référence de
        # teinte, même lorsque le fond visible sous les badges change.
        hsv = cv2.cvtColor(np.ascontiguousarray(ecran[::3, ::3]), cv2.COLOR_BGR2HSV)
        teinte, saturation, valeur = cv2.split(hsv)
        echantillon = teinte[
            (saturation >= 48) & (saturation <= 61)
            & (valeur >= 227) & (valeur <= 239)
            & (teinte >= 67) & (teinte <= 123)
        ]
        histogramme = np.bincount(echantillon, minlength=180)
        pic = int(histogramme.argmax())
        # Ignorer les couleurs isolées ou un histogramme dominé par le décor.
        if histogramme[pic] < max(30, 0.4 * echantillon.size):
            return 0
        return pic - 94

    def _masque_niveaux(self, region: np.ndarray, seuil: int) -> np.ndarray:
        """Masque binaire des pixels plus clairs que ``seuil``, prêt pour l'OCR."""
        gris = cv2.cvtColor(region, cv2.COLOR_BGR2GRAY)
        masque = ((gris >= seuil) * 255).astype(np.uint8)
        masque = cv2.resize(
            masque, None, fx=self._cfg.infobulle_upscale, fy=self._cfg.infobulle_upscale,
            interpolation=cv2.INTER_CUBIC,
        )
        _, masque = cv2.threshold(masque, 96, 255, cv2.THRESH_BINARY)
        return cv2.copyMakeBorder(masque, 12, 12, 12, 12, cv2.BORDER_CONSTANT, value=0)

    def lire_ecran(self, ecran_bgr: np.ndarray) -> LectureInfobulle | None:
        """Localise l'infobulle dans une capture plein écran puis la lit."""
        if ecran_bgr is None or ecran_bgr.size == 0:
            return None

        decalage = self._decalage_teinte(ecran_bgr)
        trouve = self.localiser(ecran_bgr, decalage=decalage)
        if trouve is None:
            self._derniere_zone = None
            return None
        (px, py, pl, ph), (qx, qy, ql, qh), boite = trouve
        tx, ty, tl, th = boite if boite is not None else (0, 0, 0, 0)

        # Fenêtre d'affichage du mode debug : la ligne lue, avec de l'air.
        if self._cfg.debug:
            x0 = max(0, px - 8)
            y0 = max(0, min(py, qy, ty) - 8)
            x1 = min(ecran_bgr.shape[1], max(px + pl, qx + ql, tx + tl) + 8)
            y1 = min(ecran_bgr.shape[0], max(py + ph, qy + qh, ty + th) + 8)
            self._derniere_zone = ecran_bgr[y0:y1, x0:x1].copy()

        droite = (
            tx + tl if boite is not None
            else min(ecran_bgr.shape[1], px + pl + int(0.2 * ecran_bgr.shape[1]))
        )
        classe, score_nom = self._lire_nom(ecran_bgr, px, py, pl, ph, droite, decalage)

        # Qualité : lecture de la bande de la ligne (pastille -> case jaune).
        # Plusieurs lectures (OCR détection + masques de luminosité) sont
        # essayées ; on retient la valeur majoritaire, puis le meilleur score.
        # Mise en cache : l'infobulle ne change pas tant qu'on survole le même
        # objet.
        region_q = ecran_bgr[qy : qy + qh, qx : qx + ql]
        # empreinte grossière : un décalage d'un pixel du rendu ne change pas la clé
        empreinte = cv2.resize(region_q, (48, 48), interpolation=cv2.INTER_AREA)
        cle = (qx // 8, qy // 8, zlib.crc32(empreinte.tobytes()))
        if cle in self._cache_qualite:
            qualite, texte_qualite, score_qualite = self._cache_qualite[cle]
        else:
            qualite = None
            texte_qualite = ""
            score_qualite = 0.0
            candidats_q: list[tuple[int, float, str]] = []
            texte, score = self._moteur.texte(self._preparer_gris(region_q))
            valeur = self._analyser_qualite(texte)
            if valeur is not None and 0 <= valeur <= 1000:
                candidats_q.append((valeur, score, texte))
            for seuil in (150, 170, 190, 210):
                masque = self._masque_niveaux(region_q, seuil)
                texte, score = self._moteur.texte(
                    cv2.cvtColor(masque, cv2.COLOR_GRAY2BGR), ligne=True
                )
                valeur = self._analyser_qualite(texte)
                if valeur is not None and 0 <= valeur <= 1000:
                    candidats_q.append((valeur, score, texte))
            if candidats_q:
                frequences: dict[int, int] = {}
                for v, _s, _t in candidats_q:
                    frequences[v] = frequences.get(v, 0) + 1
                qualite, score_qualite, texte_qualite = max(
                    candidats_q,
                    key=lambda c: (frequences[c[0]], len(str(c[0])), c[1]),
                )
            if len(self._cache_qualite) > 64:
                self._cache_qualite.clear()
            self._cache_qualite[cle] = (qualite, texte_qualite, score_qualite)

        # La case indique le volume d'une unité de la pile.
        quantite, texte_quantite, score_quantite = None, "", 0.0
        if boite is not None:
            case = ecran_bgr[ty : ty + th, tx : tx + tl]
            if case.size:
                cle_case = (case.shape, case.dtype, case.tobytes(), decalage)
                if self._derniere_case is None or self._derniere_case[0] != cle_case:
                    self._derniere_case = (cle_case, self._lire_quantite(case, decalage))
                quantite, texte_quantite, score_quantite = self._derniere_case[1]

        multiplicateur = None
        marque_x = False
        tuile = self._lire_tuile(ecran_bgr, droite, qualite)
        if tuile is not None:
            qualite_tuile, multiplicateur, score_tuile = tuile
            if qualite_tuile is not None and qualite_tuile != qualite:
                qualite, score_qualite = qualite_tuile, score_tuile
                texte_qualite = f"{qualite}Q"
            if quantite == 0.001:
                quantite = float(multiplicateur)
                marque_x = True
                texte_quantite = f"{multiplicateur}x"
                score_quantite = score_tuile
            elif quantite is not None:
                quantite = round(quantite * multiplicateur, 9)
        if classe is None and qualite is None and quantite is None:
            return None

        scores = [s for s in (score_qualite, score_quantite, score_nom) if s > 0]
        return LectureInfobulle(
            cls=classe,
            qualite=qualite,
            quantite=quantite,
            marque_x=marque_x,
            score=sum(scores) / len(scores) if scores else 0.0,
            texte=f"{texte_qualite.strip()} {texte_quantite.strip()}".strip(),
            multiplicateur=multiplicateur,
        )

    def _lire_quantite(self, case: np.ndarray, decalage: int) -> tuple[float | None, str, float]:
        hauteur, largeur = case.shape[:2]

        def recadrer(proportion: float) -> np.ndarray:
            marge = min(max(2, round(proportion * hauteur)), (min(hauteur, largeur) - 1) // 2)
            return case[marge : hauteur - marge, marge : largeur - marge]

        case_serree = recadrer(0.20)
        couleur = self._masque_couleur(
            case_serree, self._cfg.quantite_hsv_min, self._cfg.quantite_hsv_max, decalage
        )
        texte, score = self._moteur.texte(couleur, ligne=True)
        volume = _VOLUME_SCU.fullmatch(texte)
        if volume and score >= _CONFIANCE_VOLUME:
            return float(volume[1].replace(",", ".")), texte, score

        lectures = [(texte, score)]
        for region in (recadrer(0.08), case_serree):
            for preparer in (self._gris_ligne, self._preparer_gris):
                lectures.append(self._moteur.texte(preparer(region), ligne=True))

        completes: dict[float, list[tuple[str, float]]] = {}
        appuis: set[float] = set()
        for texte_lu, score_lu in lectures:
            if volume := _VOLUME_SCU.fullmatch(texte_lu):
                valeur = float(volume[1].replace(",", "."))
                completes.setdefault(valeur, []).append((texte_lu, score_lu))
            elif volume := _VOLUME_UNITE_DEFORMEE.fullmatch(texte_lu):
                appuis.add(float(volume[1].replace(",", ".")))

        classement = sorted(
            ((len(votes) + (valeur in appuis), len(votes), valeur)
             for valeur, votes in completes.items()),
            reverse=True,
        )
        if classement:
            total, voix_completes, valeur = classement[0]
            texte_lu, score_lu = max(completes[valeur], key=lambda lecture: lecture[1])
            if total >= 2 and (len(classement) == 1 or (total, voix_completes) > classement[1][:2]):
                return valeur, texte_lu, score_lu
            if len(classement) == 1 and score_lu >= _CONFIANCE_VOLUME:
                return valeur, texte_lu, score_lu
        return None, texte, 0.0

    @staticmethod
    def _gris_ligne(zone: np.ndarray) -> np.ndarray:
        gris = cv2.cvtColor(zone, cv2.COLOR_BGR2GRAY)
        agrandi = cv2.resize(gris, None, fx=3, fy=3, interpolation=cv2.INTER_CUBIC)
        marge = cv2.copyMakeBorder(agrandi, 8, 8, 8, 8, cv2.BORDER_CONSTANT)
        return cv2.cvtColor(marge, cv2.COLOR_GRAY2BGR)

    def _lire_nom(
        self, ecran: np.ndarray, x: int, y: int, largeur: int, hauteur: int, droite: int,
        decalage: int,
    ) -> tuple[str | None, float]:
        # La pastille isole le nom des lignes de volume et de description.
        fin = x + largeur - 4
        # La segmentation stricte peut s'arrêter là où le fond de la pastille
        # devient plus sombre. Suivre la couleur tant qu'elle reste contiguë.
        extension = ecran[y + hauteur // 4 : y + 3 * hauteur // 4, fin : droite][:, : 2 * hauteur]
        if extension.size:
            hsv = cv2.cvtColor(extension, cv2.COLOR_BGR2HSV)
            teinte = (hsv[:, :, 0].astype(np.int16) - decalage) % 180
            violet = ((teinte >= 115) | (teinte <= 8)) & (hsv[:, :, 1] >= 50) & (hsv[:, :, 2] >= 55)
            colonnes = (violet.mean(axis=0) >= 0.45).astype(np.uint8)[None, :]
            # Les lettres claires peuvent interrompre la couleur sur quelques colonnes.
            largeur_fermeture = 2 * max(1, hauteur // 10) + 1
            colonnes_jointes = cv2.morphologyEx(
                colonnes, cv2.MORPH_CLOSE, np.ones((1, largeur_fermeture), np.uint8)
            )
            arrets = np.flatnonzero(colonnes_jointes[0] == 0)
            etendue = int(arrets[0]) if arrets.size else extension.shape[1]
            if etendue >= hauteur // 4:
                fin += etendue
        pastille = ecran[y + 4 : y + hauteur - 4, x + 4 : fin]
        nom, score = "", 0.0
        if pastille.size:
            cle = (pastille.shape, pastille.tobytes())
            if self._derniere_pastille is None or self._derniere_pastille[0] != cle:
                lu = self._moteur.texte(self._gris_ligne(pastille), ligne=True)
                self._derniere_pastille = (cle, lu)
            nom, score = self._derniere_pastille[1]

        if not nom.strip() or score < 0.75:
            titre = ecran[
                max(0, y - int(5.5 * hauteur)) : max(0, y - int(0.8 * hauteur)),
                max(0, x - 2 * largeur) : droite,
            ]
            if titre.size:
                cle = (titre.shape, titre.tobytes())
                if self._dernier_titre is None or self._dernier_titre[0] != cle:
                    lu = self._moteur.texte(self._preparer_gris(titre, facteur=3.0))
                    self._dernier_titre = (cle, lu)
                nom_titre, score_titre = self._dernier_titre[1]
                nom_titre = re.split(r"\bvolume\s*:", nom_titre, maxsplit=1, flags=re.IGNORECASE)[0]
                if nom_titre.strip() and (not nom.strip() or score_titre > score):
                    nom, score = nom_titre, score_titre
        # Corriger les mots connus « Ice » et « Iron » après le choix de la source.
        nom = _I_INITIAL_MAL_LU.sub(r"i\1", nom)
        nom = " ".join(nom.lower().split())
        return ("tin" if nom == "in" else nom or None), score

    def _lire_tuile(
        self, ecran: np.ndarray, droite: int, qualite: int | None,
    ) -> tuple[int | None, int, float] | None:
        hauteur, largeur = ecran.shape[:2]
        # Repérer le cadre à droite de l'infobulle.
        # Une marge évite de couper le cadre si la boîte jaune déborde.
        region = ecran[:, max(0, droite - round(0.05 * largeur)) :]
        if region.size == 0:
            return None
        cadres = self._cadres_tuiles(region, hauteur)
        if len(cadres) == 1:
            return self._lire_entete_tuile(region, *cadres[0])
        for cadre in cadres:
            lecture = self._lire_entete_tuile(region, *cadre)
            if lecture is not None and qualite is not None and lecture[0] == qualite:
                return lecture
        return None

    @staticmethod
    def _cadres_tuiles(
        region: np.ndarray, hauteur_ecran: int,
    ) -> list[tuple[int, int, int, int]]:
        hsv = cv2.cvtColor(region, cv2.COLOR_BGR2HSV)
        cadres: list[tuple[int, int, int, int]] = []
        taille_min, taille_max = max(12, 0.055 * hauteur_ecran), 0.15 * hauteur_ecran
        # Suivant le fond de l'inventaire, le cadre est blanc cyan ou gris bleuté.
        for luminosite in (175, 55):
            masque = cv2.inRange(hsv, (63, 20, luminosite), (130, 175, 255))
            ferme = cv2.morphologyEx(masque, cv2.MORPH_CLOSE, np.ones((3, 3), np.uint8))
            contours, _ = cv2.findContours(ferme, cv2.RETR_LIST, cv2.CHAIN_APPROX_SIMPLE)
            for contour in contours:
                x, y, largeur, hauteur = cv2.boundingRect(contour)
                if not (
                    taille_min < largeur < taille_max and taille_min < hauteur < taille_max
                    and 0.8 < largeur / hauteur < 1.3
                    and cv2.contourArea(contour) > 0.88 * largeur * hauteur
                ):
                    continue
                # Les bords intérieur et extérieur appartiennent à la même tuile.
                if any(abs(x - tx) < 0.07 * largeur and abs(y - ty) < 0.07 * hauteur
                       for tx, ty, _, _ in cadres):
                    continue
                cadres.append((x, y, largeur, hauteur))
        return cadres

    def _lire_entete_tuile(
        self, region: np.ndarray, x: int, y: int, largeur: int, hauteur: int,
    ) -> tuple[int | None, int, float] | None:
        entete = region[y + int(0.045 * hauteur) : y + int(0.235 * hauteur), x : x + largeur]
        cle = (entete.shape, entete.tobytes())
        if cle in self._cache_tuiles:
            return self._cache_tuiles[cle]

        # La qualité est à gauche et le multiplicateur à droite de l'étiquette.
        qualite, multiplicateur, score = None, 1, 0.0
        gauche = entete[:, int(0.035 * largeur) : int(0.407 * largeur)]
        droite = entete[:, int(0.60 * largeur) : int(0.97 * largeur)]
        for seuil in (120, None):
            image = (
                cv2.cvtColor(self._masque_niveaux(gauche, seuil), cv2.COLOR_GRAY2BGR)
                if seuil is not None else self._preparer_gris(gauche, facteur=2.0)
            )
            texte, confiance = self._moteur.texte(image, ligne=True)
            nombre = _MOTIF_QUALITE_TUILE.fullmatch(texte)
            if nombre is not None and 1 <= int(nombre[1]) <= 1000:
                qualite, score = int(nombre[1]), confiance
                break
        texte, confiance = self._moteur.texte(self._preparer_gris(droite, facteur=2.0), ligne=True)
        motif = _MOTIF_COMPTE.fullmatch(texte.strip())
        if motif is None and re.search(r"\d|[x×]", texte, re.IGNORECASE):
            image = cv2.cvtColor(self._masque_niveaux(droite, 120), cv2.COLOR_GRAY2BGR)
            texte, confiance = self._moteur.texte(image, ligne=True)
            motif = _MOTIF_COMPTE.fullmatch(texte.strip())
        if motif is not None:
            multiplicateur = int(motif[1])
            if qualite is None:
                score = confiance

        if len(self._cache_tuiles) >= 64:
            self._cache_tuiles.clear()
        resultat = (qualite, multiplicateur, score) if qualite is not None or motif else None
        self._cache_tuiles[cle] = resultat
        return resultat


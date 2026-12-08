"""Collecte des lectures d'infobulle et export JSON.

Le format produit reprend celui attendu par l'outil de statistiques :

    [
      {"cls": "glacosite", "q": 724, "qty": 99},
      {"cls": "feynmaline", "q": 965}
    ]

La quantité est omise lorsqu'elle est inconnue.
"""

from __future__ import annotations

import json
import math
import re
from collections import Counter
from collections.abc import Iterable
from dataclasses import dataclass

from .infobulle import LectureInfobulle


@dataclass(frozen=True)
class Entree:
    """Une ligne de la collecte."""

    cls: str | None
    text: str
    q: int | None
    qty: float | None
    score: float | None
    en_unites: bool
    multiplicateur: int | None = None

    def vers_dict(self) -> dict[str, object]:
        """Représentation JSON du minerai, de sa qualité et de sa quantité."""
        donnees: dict[str, object] = {"cls": self.cls, "q": self.q}
        if self.qty is not None:
            quantite = round(self.qty, 3)
            # 99 reste 99, 0.018 reste 0.018 : on n'ajoute pas de ".0" inutile.
            donnees["qty"] = int(quantite) if quantite == int(quantite) else quantite
        return donnees


def formater_json_collecte(lignes: Iterable[dict[str, object]]) -> str:
    """Un objet par ligne, dans l'ordre de la collecte."""
    objets = ["  " + json.dumps(ligne, ensure_ascii=False, allow_nan=False) for ligne in lignes]
    return "[\n" + ",\n".join(objets) + "\n]" if objets else "[]"


def _nombre_json(texte: str) -> float:
    nombre = float(texte)
    if not math.isfinite(nombre):
        raise ValueError(f"Nombre JSON invalide : {texte}")
    return nombre


def lire_json_collecte(contenu: str) -> list[dict[str, object]]:
    try:
        lignes = json.loads(contenu, parse_float=_nombre_json, parse_constant=_nombre_json)
    except json.JSONDecodeError as exc:
        raise ValueError(f"JSON invalide, ligne {exc.lineno}, colonne {exc.colno}.") from exc
    except RecursionError as exc:
        raise ValueError("Le JSON contient trop de niveaux imbriqués.") from exc
    if not isinstance(lignes, list) or not all(isinstance(ligne, dict) for ligne in lignes):
        raise ValueError("Le JSON doit être une liste d’objets.")
    return lignes


def fusionner_json_collecte(
    contenu: str, precedentes: dict[int, Entree], courantes: dict[int, Entree],
) -> str:
    """Applique les changements OCR à un document que l'utilisateur a modifié."""
    lignes = lire_json_collecte(contenu)
    retraits = precedentes.keys() - courantes.keys()
    uniques: set[str] = set()
    if retraits:
        # Comparer les valeurs JSON sans confondre `true` et `1`.
        avant = {
            numero: json.dumps(entree.vers_dict(), sort_keys=True)
            for numero, entree in precedentes.items()
        }
        modifiees = [json.dumps(ligne, sort_keys=True) for ligne in lignes]
        occurrences_avant, occurrences_modifiees = Counter(avant.values()), Counter(modifiees)
        uniques = {
            avant[numero] for numero in retraits
            if occurrences_avant[avant[numero]] == occurrences_modifiees[avant[numero]] == 1
        }
        # Si une ligne a été modifiée ou se confond avec une autre, la conserver.
        lignes = [ligne for ligne, cle in zip(lignes, modifiees) if cle not in uniques]
    nouvelles = [
        entree.vers_dict() for numero, entree in courantes.items() if numero not in precedentes
    ]
    return formater_json_collecte(lignes + nouvelles) if nouvelles or uniques else contenu


def construire_entree(lecture: LectureInfobulle) -> Entree:
    """Traduit une lecture d'infobulle en ligne de collecte.

    La quantité reste un flottant : le jeu affiche aussi bien ``99`` que
    ``0.018 SCU``, et un arrondi à l'entier ferait perdre l'information.
    """
    quantite = lecture.quantite if (lecture.quantite or 0) > 0 else None

    if lecture.qualite is not None:
        texte = f"{lecture.qualite}Q"
        if quantite is not None:
            texte += f"{quantite:g}"
        if lecture.marque_x:
            texte += "x"
    else:
        # Pas de qualité lue : on garde au moins une trace exploitable.
        texte = " ".join(lecture.texte.split())[:32]

    return Entree(
        cls=lecture.cls,
        text=texte,
        q=lecture.qualite,
        qty=quantite,
        score=lecture.score if lecture.score > 0 else None,
        en_unites=lecture.marque_x,
        multiplicateur=lecture.multiplicateur,
    )


def saisir_entree(
    nom: str, qualite: str, quantite: str, en_unites: bool, multiplicateur: str,
) -> Entree:
    """Valide les valeurs de la fiche et utilise le même format que l'OCR."""
    classe = " ".join(nom.lower().split())
    if not classe:
        raise ValueError("Renseigne le nom du minerai.")
    try:
        q = int(qualite)
    except ValueError:
        q = -1
    if not 0 <= q <= 1000:
        raise ValueError("La qualité doit être un entier de 0 à 1000.")

    volume = quantite.strip().replace(",", ".")
    if not re.fullmatch(r"[0-9]+(?:\.[0-9]+)?", volume):
        raise ValueError("Renseigne une quantité positive.")
    qty = float(volume)
    if not math.isfinite(qty) or round(qty, 3) <= 0:
        raise ValueError("Renseigne une quantité positive à la précision du JSON (0,001).")

    pile = None
    if en_unites:
        if not qty.is_integer():
            raise ValueError("Le nombre d’unités doit être entier.")
        pile = int(qty)
    elif multiplicateur.strip():
        try:
            pile = int(multiplicateur)
        except ValueError:
            pile = 0
        if pile <= 0:
            raise ValueError("Le multiplicateur doit être un entier positif.")

    return construire_entree(LectureInfobulle(classe, q, qty, en_unites, 0.0, "", pile))


class Collecte:
    """Liste ordonnée des entrées à exporter."""

    def __init__(self) -> None:
        self._entrees: list[Entree] = []

    @property
    def taille(self) -> int:
        return len(self._entrees)

    def ajouter(self, entree: Entree) -> int:
        self._entrees.append(entree)
        return len(self._entrees)

    def retirer(self) -> bool:
        """Retire la dernière entrée ; ``False`` si la liste est vide."""
        if not self._entrees:
            return False
        self._entrees.pop()
        return True

    def vider(self) -> None:
        self._entrees.clear()

    def vers_json(self) -> str:
        """JSON indenté, un objet par ligne, lisible tel quel."""
        return formater_json_collecte(entree.vers_dict() for entree in self._entrees)

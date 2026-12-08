"""Paramètres centralisés de la lecture d'infobulle.

La configuration est un ``dataclass`` gelé : pour la modifier à
l'exécution, on crée une copie avec ``dataclasses.replace(cfg, ...)``.
"""


from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class Config:
    """Configuration de l'application (mode infobulle, le seul mode)."""

    # ------------------------------------------------------------------
    # Teintes (HSV OpenCV, H sur 0-180) des deux valeurs lues : la qualité
    # est écrite en bleu clair, la quantité en jaune.
    # Teintes volontairement larges : selon l'éclairage, le jaune monte
    # vers H~45 et le bleu descend vers S~40. Ce qui distingue la ligne
    # [qualité][quantité], c'est la géométrie (pastille violette + case
    # encadrée), pas la teinte exacte.
    # ------------------------------------------------------------------
    qualite_hsv_min: tuple[int, int, int] = (88, 25, 55)
    qualite_hsv_max: tuple[int, int, int] = (130, 255, 255)
    quantite_hsv_min: tuple[int, int, int] = (12, 35, 50)
    quantite_hsv_max: tuple[int, int, int] = (50, 255, 255)

    # Le texte de l'infobulle est petit : on l'agrandit avant OCR.
    infobulle_upscale: float = 4.0
    # ------------------------------------------------------------------
    # Overlay
    # ------------------------------------------------------------------
    opacite_overlay: float = 0.82
    # Mode debug : aperçu de la zone lue et des masques après la collecte.
    debug: bool = False

    # Fichier écrit par le bouton JSON de l'overlay.
    fichier_collecte: str = "collecte.json"
    sortie_corpo: Path | None = None

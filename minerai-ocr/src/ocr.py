"""Moteur OCR (``rapidocr_onnxruntime``).

Le chargement des modèles ONNX prend quelques secondes : il est encapsulé
dans :class:`MoteurOCR`. Chaque thread d'analyse possède son propre moteur,
chargé une seule fois.
"""


from __future__ import annotations

import os
import re

import numpy as np

# Nombre éventuellement suivi d'un multiplicateur (k / M) et de séparateurs
# de milliers usuels (espace insécable, espace fine, apostrophe, point).
_MOTIF_NOMBRE = re.compile(r"\d[\d\s\u00a0\u202f.,']*[kKmM]?")


def analyser_decimal(texte: str) -> float | None:
    """Extrait la première valeur décimale d'un texte OCR.

    Utilisé pour les quantités (``0.018 SCU``) : la virgule est acceptée
    comme séparateur décimal.
    """
    for brut in _MOTIF_NOMBRE.findall(texte):
        jeton = brut.strip().replace(",", ".")
        jeton = re.sub(r"[^\d.]", "", jeton)
        if not jeton or jeton.count(".") > 1:
            continue
        jeton = jeton.rstrip(".")
        try:
            return float(jeton)
        except ValueError:
            continue
    return None


class MoteurOCR:
    """Accès à RapidOCR depuis son thread propriétaire."""

    def __init__(self) -> None:
        self._moteur = None

    def charger(self) -> None:
        if self._moteur is not None:
            return
        try:
            from rapidocr_onnxruntime import RapidOCR
        except ImportError as exc:
            raise RuntimeError(f"Import RapidOCR impossible : {exc}") from exc
        try:
            # RapidOCR ouvre plusieurs sessions ONNX. Limiter leurs équipes
            # évite qu'elles se disputent le CPU avec la capture et le jeu.
            self._moteur = RapidOCR(
                intra_op_num_threads=min(2, os.cpu_count() or 1),
                inter_op_num_threads=1,
                # Les bandes OCR sont déjà agrandies. Borner le côté long
                # évite de gonfler une bande entière pour relever son côté court.
                det_limit_type="max",
            )
        except Exception as exc:
            raise RuntimeError(f"Chargement RapidOCR impossible : {exc}") from exc

    def texte(self, image_bgr: np.ndarray, ligne: bool = False) -> tuple[str, float]:
        """Lit une image BGR et retourne (texte, score moyen).

        ``ligne=True`` saute l'étape de **détection** de texte et donne
        l'image entière au reconnaisseur : l'image doit donc ne contenir
        qu'une seule ligne. C'est le cas des vignettes de l'infobulle
        (un nombre isolé), et cela divise le coût d'un appel par vingt-cinq.
        """
        self.charger()
        assert self._moteur is not None
        if ligne:
            try:
                brut = self._moteur(
                    image_bgr, use_det=False, use_cls=False, use_rec=True
                )
            except TypeError as exc:
                # Compatibilité avec les versions sans arguments de sélection.
                if "unexpected keyword argument" not in str(exc):
                    raise
                brut = self._moteur(image_bgr)
        else:
            brut = self._moteur(image_bgr)
        return _extraire_texte(brut)


def _extraire_texte(brut: object) -> tuple[str, float]:
    """Normalise la sortie de RapidOCR entre ses différentes versions.

    - 1.x (``rapidocr_onnxruntime``) : ``(résultats, élapsed)`` où chaque
      résultat vaut ``[boîte, texte, score]`` ;
    - 2.x : objet exposant ``txts`` et ``scores``.
    """
    textes: list[str] = []
    scores: list[float] = []

    if isinstance(brut, tuple):
        elements = brut[0] if brut else None
    elif hasattr(brut, "txts"):
        txts = getattr(brut, "txts") or []
        scs = getattr(brut, "scores", None) or []
        for index, texte in enumerate(txts):
            textes.append(str(texte))
            scores.append(float(scs[index]) if index < len(scs) else 0.0)
        elements = None
    else:
        elements = brut

    if elements:
        for element in elements:  # type: ignore[union-attr]
            if not isinstance(element, (list, tuple)) or not element:
                continue
            if isinstance(element[0], str):
                # Reconnaissance seule : ``[texte, score]``, sans boîte.
                textes.append(element[0])
                if len(element) >= 2:
                    scores.append(float(element[1]))
            elif len(element) >= 3:
                textes.append(str(element[1]))
                scores.append(float(element[2]))

    texte = " ".join(t for t in textes if t.strip())
    score = float(np.mean(scores)) if scores else 0.0
    return texte, score

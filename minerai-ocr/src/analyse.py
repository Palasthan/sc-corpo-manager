"""Collecte des captures à la demande et distribue leur OCR à trois threads."""

from __future__ import annotations

import json
import math
import os
import tempfile
import threading
import traceback
import winsound
from collections import deque
from dataclasses import dataclass
from enum import Enum, auto
from pathlib import Path
from typing import Callable

import cv2
import numpy as np

from .capture import CaptureEcran, CaptureIndisponible, CibleCapture, cibler_capture
from .collecte import Collecte, Entree, construire_entree, lire_json_collecte
from .config import Config
from .infobulle import LecteurInfobulle, LectureInfobulle
from .ocr import MoteurOCR
from .raccourcis import ecouter_raccourcis
from .utils import dossier_application


_SON_CAPTURE = Path(__file__).resolve().parents[1] / "assets" / "phenix_3_notes.wav"


class Phase(Enum):
    DEMARRAGE = auto()
    COLLECTE = auto()
    TRAITEMENT = auto()
    CORRECTION = auto()
    EXPORT = auto()
    ECHEC = auto()


@dataclass(frozen=True)
class Etat:
    phase: Phase
    total: int
    traitees: int
    a_corriger: int
    note: str


@dataclass(frozen=True)
class Correction:
    numero: int
    chemin: Path
    lecture: LectureInfobulle | None


@dataclass(frozen=True)
class Prise:
    numero: int
    cible: CibleCapture


class Statut(Enum):
    EN_ATTENTE = auto()
    EN_COURS = auto()
    A_CORRIGER = auto()
    VALIDEE = auto()


@dataclass
class Capture:
    chemin: Path
    statut: Statut = Statut.EN_ATTENTE
    lecture: LectureInfobulle | None = None
    entree: Entree | None = None


def _jouer_note(chemin: Path) -> None:
    winsound.PlaySound(str(chemin), winsound.SND_FILENAME | winsound.SND_ASYNC
                      | winsound.SND_NODEFAULT)


def _complete(lecture: LectureInfobulle | None) -> bool:
    return (
        lecture is not None
        and bool(lecture.cls and lecture.cls.strip())
        and lecture.qualite is not None
        and 0 <= lecture.qualite <= 1000
        and lecture.quantite is not None
        and math.isfinite(lecture.quantite)
        and round(lecture.quantite, 3) > 0
        and (not lecture.marque_x or lecture.quantite % 1 == 0)
    )


class Analyseur:
    """Les threads partagent les états, chaque ressource native a un propriétaire."""

    NOMBRE_ANALYSEURS = 3

    def __init__(self, cfg: Config, journaliser: Callable[[str], None]) -> None:
        self._cfg = cfg
        self._journaliser = journaliser
        self._condition = threading.Condition()
        self._arret = threading.Event()
        self._threads: list[threading.Thread] = []
        self._temporaire: tempfile.TemporaryDirectory[str] | None = None
        self._capture_prete = False
        self._analyseurs_prets = 0
        self._terminee = False
        self._echec = ""
        self._note = ""
        self._numero = 0
        self._prise: Prise | None = None
        self._prise_annulee = False
        self._file: deque[int] = deque()
        self._captures: dict[int, Capture] = {}
        self._diagnostic: tuple[int, np.ndarray] | None = None

    def demarrer(self) -> None:
        try:
            self._temporaire = tempfile.TemporaryDirectory(prefix="minerai-ocr-")
            self._lancer_thread("Capture", self._capturer)
            for i in range(self.NOMBRE_ANALYSEURS):
                self._lancer_thread(f"OCR {i + 1}", self._analyser)
            self._lancer_thread("Raccourcis clavier", self._ecouter_raccourcis)
        except Exception as exc:
            self._echouer("Démarrage", exc)

    def _lancer_thread(self, nom: str, boucle: Callable[[], None]) -> None:
        thread = threading.Thread(target=self._surveiller, args=(nom, boucle), name=nom)
        thread.start()
        self._threads.append(thread)

    def _surveiller(self, nom: str, boucle: Callable[[], None]) -> None:
        try:
            boucle()
            if not self._arret.is_set():
                raise RuntimeError("Arrêt inattendu du thread")
        except Exception as exc:
            self._echouer(nom, exc)

    def _echouer(self, etape: str, exc: Exception) -> None:
        with self._condition:
            if not self._arret.is_set():
                self._echec = f"{etape} : {exc}. Voir minerai_ocr.log."
                self.demander_arret()
        self._journaliser(f"Échec — {etape}\n{traceback.format_exc()}")

    def demander_arret(self) -> None:
        with self._condition:
            self._arret.set()
            self._condition.notify_all()

    def arreter(self) -> None:
        self.demander_arret()
        for thread in self._threads:
            thread.join()
        if self._temporaire is not None:
            try:
                self._temporaire.cleanup()
            except OSError as exc:
                self._journaliser(f"Nettoyage des captures temporaires : {exc}")
            self._temporaire = None

    def _pret(self) -> bool:
        return self._capture_prete and self._analyseurs_prets == self.NOMBRE_ANALYSEURS

    def _etat(self) -> Etat:
        """Instantané calculé sous le verrou, y compris pour les garde-fous."""
        prise = int(self._prise is not None and not self._prise_annulee)
        total = len(self._captures) + prise
        restantes = prise + sum(
            c.statut in (Statut.EN_ATTENTE, Statut.EN_COURS) for c in self._captures.values()
        )
        a_corriger = sum(c.statut is Statut.A_CORRIGER for c in self._captures.values())
        if self._echec:
            phase = Phase.ECHEC
        elif not self._pret():
            phase = Phase.DEMARRAGE
        elif not self._terminee:
            phase = Phase.COLLECTE
        elif restantes:
            phase = Phase.TRAITEMENT
        elif a_corriger:
            phase = Phase.CORRECTION
        else:
            phase = Phase.EXPORT
        return Etat(phase, total, total - restantes, a_corriger, self._echec or self._note)

    def lire_etat(self) -> Etat:
        with self._condition:
            return self._etat()

    def _ecouter_raccourcis(self) -> None:
        ecouter_raccourcis(self._arret, self._sur_raccourci)

    def _sur_raccourci(self, symbole: str, premier_plan: int | None) -> None:
        if symbole == "+":
            self.demander_capture(premier_plan)
        elif symbole == "-":
            self.retirer_capture()

    def demander_capture(self, premier_plan: int | None) -> None:
        with self._condition:
            if self._arret.is_set() or self._terminee:
                return
            if not self._pret():
                self._note = "Préparation de la capture et de l’OCR…"
                return
            if self._prise is not None:
                self._note = "Appui ignoré pendant une autre capture."
                return
            try:
                cible = cibler_capture(premier_plan)
            except CaptureIndisponible as exc:
                self._note = str(exc)
                return
            self._numero += 1
            self._prise = Prise(self._numero, cible)
            self._prise_annulee = False
            self._note = ""
            self._condition.notify_all()

    def _capturer(self) -> None:
        assert self._temporaire is not None
        dossier = Path(self._temporaire.name)
        with self._condition:
            self._capture_prete = True
            self._effacer_attente_demarrage()

        while True:
            with self._condition:
                self._condition.wait_for(lambda: self._arret.is_set() or self._prise is not None)
                if self._arret.is_set():
                    return
                prise = self._prise
                assert prise is not None

            numero = prise.numero
            chemin = dossier / f"{numero}.png"
            try:
                self._enregistrer_capture(chemin, prise.cible)
            except Exception as exc:
                if not isinstance(exc, CaptureIndisponible):
                    self._journaliser(f"Échec — capture {numero}\n{traceback.format_exc()}")
                with self._condition:
                    if not self._prise_annulee:
                        self._note = f"Capture impossible : {exc}"
                    self._prise = None
                    if not self._captures:
                        self._terminee = False
                self._supprimer(chemin)
                continue

            with self._condition:
                accepte = not self._prise_annulee and not self._arret.is_set()
                if accepte:
                    self._captures[numero] = Capture(chemin)
                    self._file.append(numero)
                    try:
                        _jouer_note(_SON_CAPTURE)
                    except (OSError, RuntimeError) as exc:
                        self._journaliser(f"Son de capture indisponible : {exc}")
                self._prise = None
                self._condition.notify_all()
            if not accepte:
                self._supprimer(chemin)

    @staticmethod
    def _enregistrer_capture(chemin: Path, cible: CibleCapture) -> None:
        with CaptureEcran(cible) as capture:
            pixels = capture.capturer()
        ok, png = cv2.imencode(".png", pixels, [cv2.IMWRITE_PNG_COMPRESSION, 1])
        if not ok:
            raise OSError("Encodage PNG impossible")
        with chemin.open("wb") as fichier:
            fichier.write(png)

    def _effacer_attente_demarrage(self) -> None:
        if self._pret() and self._note.startswith("Préparation"):
            self._note = ""

    def _analyser(self) -> None:
        lecteur = LecteurInfobulle(self._cfg, MoteurOCR())
        lecteur.charger_ocr()
        with self._condition:
            self._analyseurs_prets += 1
            self._effacer_attente_demarrage()

        while True:
            with self._condition:
                self._condition.wait_for(lambda: self._arret.is_set() or self._file)
                if self._arret.is_set():
                    return
                numero = self._file.popleft()
                capture = self._captures[numero]
                capture.statut = Statut.EN_COURS

            lecture = None
            entree = None
            diagnostic = None
            try:
                pixels = cv2.imdecode(np.frombuffer(capture.chemin.read_bytes(), np.uint8),
                                      cv2.IMREAD_COLOR)
                if pixels is None:
                    raise OSError("Lecture de la capture impossible")
                lecture = lecteur.lire_ecran(pixels)
                if _complete(lecture):
                    assert lecture is not None
                    entree = construire_entree(lecture)
            except Exception:
                self._journaliser(f"Échec OCR — capture {numero}\n{traceback.format_exc()}")
            else:
                if self._cfg.debug:
                    try:
                        diagnostic = self._creer_diagnostic(lecteur)
                    except Exception:
                        self._journaliser(f"Échec du diagnostic — capture {numero}\n{traceback.format_exc()}")
            finally:
                # Ne pas retenir une image plein écran une fois l'OCR terminé.
                pixels = None

            with self._condition:
                active = numero in self._captures and not self._arret.is_set()
                if active:
                    capture.lecture = lecture
                    capture.entree = entree
                    capture.statut = Statut.VALIDEE if entree is not None else Statut.A_CORRIGER
                    if diagnostic is not None and (self._diagnostic is None or numero > self._diagnostic[0]):
                        self._diagnostic = (numero, diagnostic)
            if not active or entree is not None:
                self._supprimer(capture.chemin)

    def _supprimer(self, chemin: Path) -> None:
        try:
            chemin.unlink(missing_ok=True)
        except OSError as exc:
            self._journaliser(f"Suppression de {chemin.name} : {exc}")

    def retirer_capture(self) -> None:
        with self._condition:
            if self._arret.is_set() or self._terminee or not self._pret():
                return
            if self._prise is not None and not self._prise_annulee:
                self._prise_annulee = True
                self._note = "Dernière capture retirée."
                return
            if not self._captures:
                self._note = "Aucune capture à retirer."
                return
            numero, capture = self._captures.popitem()
            if self._diagnostic is not None and self._diagnostic[0] == numero:
                self._diagnostic = None
            if capture.statut is Statut.EN_ATTENTE:
                self._file.remove(numero)
            self._note = "Dernière capture retirée."
        if capture.statut is not Statut.EN_COURS:
            self._supprimer(capture.chemin)

    def terminer(self) -> None:
        with self._condition:
            if not self._arret.is_set() and self._pret() and self._etat().total:
                self._terminee = True
                self._note = ""

    def correction_suivante(self) -> Correction | None:
        with self._condition:
            if self._etat().phase is not Phase.CORRECTION or self._arret.is_set():
                return None
            for numero, capture in self._captures.items():
                if capture.statut is Statut.A_CORRIGER:
                    return Correction(numero, capture.chemin, capture.lecture)
        return None

    def terminer_correction(self, numero: int, entree: Entree | None) -> None:
        with self._condition:
            correction = self.correction_suivante()
            if correction is None or correction.numero != numero:
                return
            capture = self._captures[numero]
            capture.statut = Statut.VALIDEE
            capture.entree = entree
        self._supprimer(correction.chemin)

    @staticmethod
    def _creer_diagnostic(lecteur: LecteurInfobulle) -> np.ndarray | None:
        zone = lecteur.derniere_zone
        if zone is None or zone.size == 0:
            return None
        images = (zone, *lecteur.masques(zone))
        hauteur = max(image.shape[0] for image in images)
        return np.hstack([
            cv2.resize(image, (max(1, image.shape[1] * hauteur // image.shape[0]), hauteur))
            if image.shape[0] != hauteur else image
            for image in images
        ])

    def lire_diagnostic(self) -> np.ndarray | None:
        with self._condition:
            if not self._terminee or self._diagnostic is None:
                return None
            return self._diagnostic[1]

    def lire_entrees(self) -> dict[int, Entree]:
        """Snapshot des lectures prêtes, dans l'ordre des captures."""
        with self._condition:
            return {
                numero: capture.entree
                for numero, capture in self._captures.items()
                if capture.entree is not None
            }

    def generer_collecte(self, contenu: str | None = None) -> str:
        with self._condition:
            if self._etat().phase is not Phase.EXPORT or self._arret.is_set():
                raise RuntimeError("La collecte n’est pas prête à exporter.")
            if self._cfg.sortie_corpo is not None:
                lots = [
                    {**entree.vers_dict(), "unit": "u" if entree.en_unites else "scu"}
                    for entree in self.lire_entrees().values()
                ]
                contenu = json.dumps({"version": 1, "lots": lots}, ensure_ascii=False, allow_nan=False)
            elif contenu is None:
                collecte = Collecte()
                for entree in self.lire_entrees().values():
                    collecte.ajouter(entree)
                contenu = collecte.vers_json()
            else:
                lire_json_collecte(contenu)

        chemin = self._cfg.sortie_corpo or Path(dossier_application()) / self._cfg.fichier_collecte
        # Un échec d'écriture préserve le fichier issu d'une collecte précédente.
        temporaire = None
        try:
            with tempfile.NamedTemporaryFile(
                dir=chemin.parent, prefix=f".{chemin.name}-", delete=False,
                mode="w", encoding="utf-8", newline="\n",
            ) as fichier:
                temporaire = Path(fichier.name)
                fichier.write(contenu + "\n")
            if self._cfg.sortie_corpo is not None:
                # Sous Windows, rename publie atomiquement et refuse une destination existante.
                os.rename(temporaire, chemin)
            else:
                os.replace(temporaire, chemin)
        finally:
            if temporaire is not None:
                self._supprimer(temporaire)
        return contenu

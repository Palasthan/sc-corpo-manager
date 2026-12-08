"""Minerai OCR - lecture externe des infobulles d'inventaire de Star Citizen.

100 % externe : aucune injection DLL, aucun accès mémoire au jeu, donc
compatible Easy Anti-Cheat. L'outil ne fait que lire l'écran.

Survoler une tuile et appuyer sur + pour capturer son infobulle. Terminer
clôt la collecte, puis l'overlay propose les corrections et l'export JSON.

Lancement :
    python main.py
    python main.py --debug              # diagnostic OCR après la collecte

Tkinter reste sur le thread principal. Un thread prend les captures à la
demande et trois threads réalisent l'OCR.
"""


from __future__ import annotations

import argparse
import ctypes
from functools import partial
from pathlib import Path
from collections.abc import Callable
import threading
import time
import traceback

from src.utils import activer_dpi_awareness, dossier_application, reserver_capture


_VERROU_JOURNAL = threading.Lock()


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Minerai OCR - lit l'infobulle d'inventaire de Star Citizen "
        "(lecture externe de l'écran, compatible EAC)"
    )
    parser.add_argument("--fps", type=float, default=None, help="ancien réglage accepté et ignoré")
    parser.add_argument(
        "--corpo-output", type=Path, metavar="FICHIER",
        help="remettre la collecte à Corpo Manager dans un nouveau fichier de session",
    )
    parser.add_argument(
        "--debug", action="store_true", help="diagnostic de la zone lue et des masques après Terminer"
    )
    parser.add_argument(
        "--infobulle",
        action="store_true",
        help="accepté pour compatibilité des anciens raccourcis (mode unique)",
    )
    return parser


def _journaliser(chemin: Path, message: str) -> None:
    try:
        with _VERROU_JOURNAL, open(chemin, "a", encoding="utf-8") as journal:
            journal.write(f"{time.strftime('%Y-%m-%d %H:%M:%S')}  {message}\n")
    except OSError:
        pass


def _alerter(message: str) -> None:
    """Boîte de dialogue Windows, pour une erreur qu'on ne peut pas ignorer."""
    try:
        ctypes.windll.user32.MessageBoxW(None, message, "Minerai OCR", 0x10)
    except Exception:
        print(message)


def _capturer(args: argparse.Namespace, journaliser: Callable[[str], None]) -> int:
    from src.analyse import Analyseur
    from src.config import Config
    from src.overlay import Overlay

    cfg = Config(debug=args.debug, sortie_corpo=args.corpo_output)
    journaliser("Démarrage de la capture")

    # À faire AVANT toute création de fenêtre Tk ou OpenCV : sinon Windows
    # applique un zoom logiciel et les coordonnées ne correspondent plus
    # à ce que voit le joueur.
    if not activer_dpi_awareness():
        journaliser("DPI awareness non activée, la capture à 125 % ou 150 % peut être décalée.")

    analyseur = Analyseur(cfg, journaliser)

    try:
        overlay = Overlay(cfg, analyseur)
        analyseur.demarrer()
        return overlay.lancer()
    except KeyboardInterrupt:
        return 2 if args.corpo_output is not None else 0
    finally:
        analyseur.arreter()


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    sortie = args.corpo_output
    if sortie is not None and (not sortie.is_absolute() or not sortie.parent.is_dir()):
        return 1
    dossier = sortie.parent if sortie is not None else Path(dossier_application())
    journal = dossier / "minerai_ocr.log"
    journaliser = partial(_journaliser, journal)
    try:
        with reserver_capture() as disponible:
            if not disponible:
                if sortie is None:
                    _alerter("Une capture Minerai OCR est déjà ouverte.")
                return 3
            if sortie is not None and sortie.exists():
                journaliser("Le fichier de destination existe déjà.")
                return 1
            return _capturer(args, journaliser)
    except Exception:
        trace = traceback.format_exc()
        journaliser("Échec\n" + trace)
        if sortie is None:
            _alerter(f"Minerai OCR a rencontré une erreur.\n\nJournal : {journal}\n\n{trace[-700:]}")
        return 1


if __name__ == "__main__":
    raise SystemExit(main())

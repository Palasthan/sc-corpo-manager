"""Sélection Win32 et capture MSS du moniteur de la fenêtre au premier plan."""

from __future__ import annotations

import ctypes
import os
from ctypes import wintypes
from dataclasses import dataclass
from functools import lru_cache

import mss
import numpy as np


class CaptureIndisponible(RuntimeError):
    """L'utilisateur doit replacer le jeu au premier plan et reprendre l'image."""


@dataclass(frozen=True)
class CibleCapture:
    fenetre: int
    moniteur: int
    zone: tuple[int, int, int, int]  # gauche, haut, largeur, hauteur en pixels


class _MonitorInfo(ctypes.Structure):
    _fields_ = [
        ("taille", wintypes.DWORD),
        ("moniteur", wintypes.RECT),
        ("travail", wintypes.RECT),
        ("flags", wintypes.DWORD),
    ]


@lru_cache(maxsize=1)
def _charger_user32() -> ctypes.WinDLL:
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    signatures = (
        ("GetForegroundWindow", wintypes.HWND, ()),
        ("GetDesktopWindow", wintypes.HWND, ()),
        ("GetShellWindow", wintypes.HWND, ()),
        ("IsIconic", wintypes.BOOL, (wintypes.HWND,)),
        ("GetWindowThreadProcessId", wintypes.DWORD, (
            wintypes.HWND, ctypes.POINTER(wintypes.DWORD),
        )),
        ("MonitorFromWindow", wintypes.HMONITOR, (wintypes.HWND, wintypes.DWORD)),
        ("GetMonitorInfoW", wintypes.BOOL, (
            wintypes.HMONITOR, ctypes.POINTER(_MonitorInfo),
        )),
    )
    for nom, resultat, arguments in signatures:
        fonction = getattr(user32, nom)
        fonction.restype = resultat
        fonction.argtypes = arguments
    return user32


def cibler_capture(fenetre: int | None) -> CibleCapture:
    """Fige le moniteur qui contient la plus grande partie de la fenêtre."""
    user32 = _charger_user32()
    if (
        not fenetre
        or fenetre in (user32.GetDesktopWindow(), user32.GetShellWindow())
        or user32.IsIconic(fenetre)
    ):
        raise CaptureIndisponible("Remets le jeu au premier plan puis appuie sur +.")

    pid = wintypes.DWORD()
    if not user32.GetWindowThreadProcessId(fenetre, ctypes.byref(pid)) or pid.value == os.getpid():
        raise CaptureIndisponible("Remets le jeu au premier plan puis appuie sur +.")

    moniteur = user32.MonitorFromWindow(fenetre, 0)  # MONITOR_DEFAULTTONULL
    info = _MonitorInfo()
    info.taille = ctypes.sizeof(info)
    if not moniteur or not user32.GetMonitorInfoW(moniteur, ctypes.byref(info)):
        raise CaptureIndisponible("Écran du jeu introuvable. Vérifie l’affichage puis réessaie.")
    zone = info.moniteur
    largeur, hauteur = zone.right - zone.left, zone.bottom - zone.top
    if largeur <= 0 or hauteur <= 0:
        raise CaptureIndisponible("Écran du jeu introuvable. Vérifie l’affichage puis réessaie.")
    return CibleCapture(fenetre, moniteur, (zone.left, zone.top, largeur, hauteur))


class CaptureEcran:
    """Contexte MSS créé, utilisé et fermé par le thread de capture."""

    def __init__(self, cible: CibleCapture) -> None:
        self._cible = cible
        self._sct: mss.mss | None = None

    def __enter__(self) -> CaptureEcran:
        self._sct = mss.mss()
        return self

    def __exit__(self, *_exc: object) -> None:
        sct, self._sct = self._sct, None
        if sct is not None:
            sct.close()

    def capturer(self) -> np.ndarray:
        """Capture l'écran entier, après avoir vérifié la cible de l'appui."""
        if self._sct is None:
            raise RuntimeError("CaptureEcran utilisée hors du bloc 'with'")
        if _charger_user32().GetForegroundWindow() != self._cible.fenetre:
            raise CaptureIndisponible("La fenêtre active a changé. Appuie à nouveau sur + dans le jeu.")
        if cibler_capture(self._cible.fenetre) != self._cible:
            raise CaptureIndisponible("L’écran du jeu a changé. Appuie à nouveau sur +.")

        gauche, haut, largeur, hauteur = self._cible.zone
        brut = np.asarray(self._sct.grab(
            {"left": gauche, "top": haut, "width": largeur, "height": hauteur}
        ))
        # MSS renvoie BGRA. Copier les trois canaux BGR pour OpenCV.
        return np.ascontiguousarray(brut[:, :, :3])

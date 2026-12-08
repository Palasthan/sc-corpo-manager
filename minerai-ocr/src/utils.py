"""Utilitaires transverses : chemins PyInstaller, DPI Windows, écran.

Rien ici ne dépend d'OpenCV : ce module est volontairement léger pour
pouvoir être importé tôt (avant la création de la moindre fenêtre).
"""

from __future__ import annotations

import ctypes
from ctypes import wintypes
from contextlib import contextmanager
import os
import sys


@contextmanager
def reserver_capture():
    """Un seul lecteur de raccourcis par session Windows, dans les deux modes."""
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.CreateMutexW.argtypes = (wintypes.LPVOID, wintypes.BOOL, wintypes.LPCWSTR)
    kernel32.CreateMutexW.restype = wintypes.HANDLE
    kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
    kernel32.CloseHandle.restype = wintypes.BOOL
    ctypes.set_last_error(0)
    handle = kernel32.CreateMutexW(None, False, r"Local\CorpoManagerMineraiOCR")
    erreur = ctypes.get_last_error()
    if not handle:
        raise ctypes.WinError(erreur)
    try:
        yield erreur != 183  # ERROR_ALREADY_EXISTS
    finally:
        kernel32.CloseHandle(handle)


def copier_texte_windows(hwnd: int, texte: str) -> None:
    """Transfère les données au système pour qu'elles survivent à la fenêtre."""
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    user32.OpenClipboard.argtypes = [wintypes.HWND]
    user32.OpenClipboard.restype = wintypes.BOOL
    user32.EmptyClipboard.argtypes = []
    user32.EmptyClipboard.restype = wintypes.BOOL
    user32.SetClipboardData.argtypes = [wintypes.UINT, wintypes.HANDLE]
    user32.SetClipboardData.restype = wintypes.HANDLE
    user32.CloseClipboard.argtypes = []
    user32.CloseClipboard.restype = wintypes.BOOL
    kernel32.GlobalAlloc.argtypes = [wintypes.UINT, ctypes.c_size_t]
    kernel32.GlobalAlloc.restype = wintypes.HGLOBAL
    kernel32.GlobalLock.argtypes = [wintypes.HGLOBAL]
    kernel32.GlobalLock.restype = ctypes.c_void_p
    kernel32.GlobalUnlock.argtypes = [wintypes.HGLOBAL]
    kernel32.GlobalUnlock.restype = wintypes.BOOL
    kernel32.GlobalFree.argtypes = [wintypes.HGLOBAL]
    kernel32.GlobalFree.restype = wintypes.HGLOBAL

    donnees = texte.encode("utf-16-le") + b"\x00\x00"
    bloc = kernel32.GlobalAlloc(0x0002, len(donnees))  # GMEM_MOVEABLE
    if not bloc:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        adresse = kernel32.GlobalLock(bloc)
        if not adresse:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            ctypes.memmove(adresse, donnees, len(donnees))
        finally:
            kernel32.GlobalUnlock(bloc)

        if not user32.OpenClipboard(hwnd):
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            if not user32.EmptyClipboard() or not user32.SetClipboardData(13, bloc):  # CF_UNICODETEXT
                raise ctypes.WinError(ctypes.get_last_error())
            bloc = None  # Le système possède maintenant les données.
        finally:
            user32.CloseClipboard()
    finally:
        if bloc is not None:
            kernel32.GlobalFree(bloc)


def dossier_application() -> str:
    """Dossier de référence des ressources externes.

    - en source : racine du projet (le dossier qui contient ``main.py``) ;
    - une fois gelé par PyInstaller : dossier de l'exécutable.
    """
    if getattr(sys, "frozen", False):
        return os.path.dirname(os.path.abspath(sys.executable))
    return os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def activer_dpi_awareness() -> bool:
    """Déclare le processus « DPI aware » pour éviter tout décalage.

    Sans cet appel, Windows applique un zoom logiciel aux applications
    non conscientes du DPI : à 125 % ou 150 %, les coordonnées rendues
    par ``mss`` et celles de ``tkinter`` divergent, et la ROI ne
    correspond plus à ce que le joueur voit.

    Retourne ``True`` si les coordonnées sont conscientes du DPI par écran.
    """
    if not sys.platform.startswith("win"):
        return False
    user32 = ctypes.windll.user32
    try:
        definir = user32.SetProcessDpiAwarenessContext
        definir.argtypes = (ctypes.c_void_p,)
        definir.restype = wintypes.BOOL
        if definir(ctypes.c_void_p(-4)):  # PER_MONITOR_AWARE_V2
            return True
    except (AttributeError, OSError):
        pass
    try:
        if ctypes.windll.shcore.SetProcessDpiAwareness(2) == 0:  # S_OK, per-monitor v1
            return True
    except (AttributeError, OSError):
        pass
    try:
        # Le manifeste de l'exécutable peut avoir fixé le contexte avant Python.
        contexte = user32.GetThreadDpiAwarenessContext
        contexte.argtypes = ()
        contexte.restype = ctypes.c_void_p
        niveau = user32.GetAwarenessFromDpiAwarenessContext
        niveau.argtypes = (ctypes.c_void_p,)
        niveau.restype = ctypes.c_int
        return niveau(contexte()) == 2  # DPI_AWARENESS_PER_MONITOR_AWARE
    except (AttributeError, OSError):
        return False


def taille_ecran() -> tuple[int, int]:
    """Retourne (largeur, hauteur) du moniteur principal en pixels réels."""
    import mss  # import local : mss ouvre des handles système au chargement

    with mss.mss() as sct:
        moniteur = sct.monitors[1] if len(sct.monitors) > 1 else sct.monitors[0]
        return int(moniteur["width"]), int(moniteur["height"])



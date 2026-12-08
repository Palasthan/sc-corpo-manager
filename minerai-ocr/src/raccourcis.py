"""Reçoit les touches de collecte via Windows Raw Input, même en arrière-plan."""

from __future__ import annotations

import ctypes
import os
import threading
from ctypes import wintypes
from typing import Callable


_WM_INPUT = 0x00FF
_WM_INPUT_DEVICE_CHANGE = 0x00FE
_GIDC_REMOVAL = 2
_RIM_TYPEKEYBOARD = 1
_RI_KEY_BREAK = 1
_RI_KEY_PREFIXES = 6  # E0 et E1 distinguent les touches étendues.
_RID_INPUT = 0x10000003
_RIDEV_REMOVE = 0x0001
_RIDEV_INPUTSINK = 0x0100
_RIDEV_DEVNOTIFY = 0x2000
_VK_ADD = 0x6B
_VK_SUBTRACT = 0x6D

# Bits de VkKeyScanExW : Maj, Ctrl, Alt. Windows est traité séparément.
_MODIFICATEURS = {
    0x10: 1, 0xA0: 1, 0xA1: 1,
    0x11: 2, 0xA2: 2, 0xA3: 2,
    0x12: 4, 0xA4: 4, 0xA5: 4,
    0x5B: 8, 0x5C: 8,
}


class _Peripherique(ctypes.Structure):
    _fields_ = [
        ("page", wintypes.USHORT),
        ("usage", wintypes.USHORT),
        ("flags", wintypes.DWORD),
        ("fenetre", wintypes.HWND),
    ]


class _Entete(ctypes.Structure):
    _fields_ = [
        ("type", wintypes.DWORD),
        ("taille", wintypes.DWORD),
        ("peripherique", wintypes.HANDLE),
        ("parametre", wintypes.WPARAM),
    ]


class _Clavier(ctypes.Structure):
    _fields_ = [
        ("scan", wintypes.USHORT),
        ("flags", wintypes.USHORT),
        ("reserve", wintypes.USHORT),
        ("touche", wintypes.USHORT),
        ("message", wintypes.UINT),
        ("extra", wintypes.ULONG),
    ]


class _Touches:
    def __init__(self) -> None:
        self._enfoncees: dict[tuple[int | None, int, int], int] = {}

    def retirer_peripherique(self, peripherique: int) -> None:
        self._enfoncees = {
            cle: modificateur
            for cle, modificateur in self._enfoncees.items()
            if cle[0] != peripherique
        }

    def appui(
        self, peripherique: int | None, clavier: _Clavier
    ) -> tuple[int, int] | None:
        touche = clavier.touche
        if clavier.scan == 0xFF or touche >= 0xFF:
            return None
        # Le scancode reste identique entre l'appui et le relâchement, même
        # si Windows a changé de disposition entre les deux événements.
        scan = clavier.scan or (0x100 + touche)
        cle = (peripherique, scan, clavier.flags & _RI_KEY_PREFIXES)
        if clavier.flags & _RI_KEY_BREAK:
            self._enfoncees.pop(cle, None)
            return None
        if cle in self._enfoncees:
            return None
        modificateur = _MODIFICATEURS.get(touche, 0)
        self._enfoncees[cle] = modificateur
        if modificateur:
            return None
        masque = 0
        for modificateur in self._enfoncees.values():
            masque |= modificateur
        return touche, masque


def _charger_user32() -> ctypes.WinDLL:
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    msg = ctypes.POINTER(wintypes.MSG)
    signatures = (
        ("CreateWindowExW", wintypes.HWND, (
            wintypes.DWORD, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.DWORD,
            ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
            wintypes.HWND, wintypes.HMENU, wintypes.HINSTANCE, wintypes.LPVOID,
        )),
        ("DestroyWindow", wintypes.BOOL, (wintypes.HWND,)),
        ("RegisterRawInputDevices", wintypes.BOOL, (
            ctypes.POINTER(_Peripherique), wintypes.UINT, wintypes.UINT,
        )),
        ("GetRawInputData", wintypes.UINT, (
            wintypes.HANDLE, wintypes.UINT, wintypes.LPVOID,
            ctypes.POINTER(wintypes.UINT), wintypes.UINT,
        )),
        ("PeekMessageW", wintypes.BOOL, (
            msg, wintypes.HWND, wintypes.UINT, wintypes.UINT, wintypes.UINT,
        )),
        ("DispatchMessageW", ctypes.c_ssize_t, (msg,)),
        ("GetForegroundWindow", wintypes.HWND, ()),
        ("GetWindowThreadProcessId", wintypes.DWORD, (
            wintypes.HWND, ctypes.POINTER(wintypes.DWORD),
        )),
        ("GetKeyboardLayout", wintypes.HANDLE, (wintypes.DWORD,)),
        ("VkKeyScanExW", ctypes.c_short, (wintypes.WCHAR, wintypes.HANDLE)),
    )
    for nom, resultat, arguments in signatures:
        fonction = getattr(user32, nom)
        fonction.restype = resultat
        fonction.argtypes = arguments
    return user32


def _raccourcis_disposition(user32, disposition: int) -> dict[tuple[int, int], str]:
    raccourcis = {(_VK_ADD, 0): "+", (_VK_SUBTRACT, 0): "-"}
    for symbole in ("+", "-"):
        combinaison = user32.VkKeyScanExW(symbole, disposition)
        if combinaison != -1:
            raccourcis[(combinaison & 0xFF, combinaison >> 8)] = symbole
    return raccourcis


def ecouter_raccourcis(
    arret: threading.Event, sur_appui: Callable[[str, int | None], None]
) -> None:
    """Transmet le raccourci et la fenêtre au premier plan lors de sa réception."""
    user32 = _charger_user32()
    hwnd_message = -3
    fenetre = user32.CreateWindowExW(
        0, "STATIC", "", 0, 0, 0, 0, 0, hwnd_message, None, None, None
    )
    if not fenetre:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        # Generic Desktop / Keyboard. Les événements clavier ordinaires
        # restent disponibles pour la fenêtre au premier plan.
        peripherique = _Peripherique(1, 6, _RIDEV_INPUTSINK | _RIDEV_DEVNOTIFY, fenetre)
        if not user32.RegisterRawInputDevices(
            ctypes.byref(peripherique), 1, ctypes.sizeof(peripherique)
        ):
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            _lire_messages(user32, fenetre, arret, sur_appui)
        finally:
            peripherique.flags = _RIDEV_REMOVE
            peripherique.fenetre = None
            if not user32.RegisterRawInputDevices(
                ctypes.byref(peripherique), 1, ctypes.sizeof(peripherique)
            ):
                raise ctypes.WinError(ctypes.get_last_error())
    finally:
        user32.DestroyWindow(fenetre)


def _lire_messages(
    user32: ctypes.WinDLL,
    fenetre: int,
    arret: threading.Event,
    sur_appui: Callable[[str, int | None], None],
) -> None:
    touches = _Touches()
    raccourcis: dict[tuple[int, int], str] = {}
    derniere_disposition = None
    message = wintypes.MSG()
    pid_actuel = os.getpid()
    pid = wintypes.DWORD()
    taille_entete = ctypes.sizeof(_Entete)
    taille_clavier = taille_entete + ctypes.sizeof(_Clavier)
    # Assez grand aussi pour l'union RAWINPUT complète (RAWINPUTHEADER + RAWMOUSE).
    tampon = ctypes.create_string_buffer(taille_entete + 24)
    entete = _Entete.from_buffer(tampon)
    clavier = _Clavier.from_buffer(tampon, taille_entete)
    while not arret.is_set():
        if not user32.PeekMessageW(ctypes.byref(message), fenetre, 0, 0, 1):
            arret.wait(0.01)
            continue
        try:
            if message.message == _WM_INPUT_DEVICE_CHANGE and message.wParam == _GIDC_REMOVAL:
                touches.retirer_peripherique(message.lParam)
            elif message.message == _WM_INPUT:
                taille = wintypes.UINT(len(tampon))
                lus = user32.GetRawInputData(
                    message.lParam, _RID_INPUT, tampon, ctypes.byref(taille), taille_entete
                )
                if (
                    lus == wintypes.UINT(-1).value
                    or lus < taille_clavier
                    or entete.type != _RIM_TYPEKEYBOARD
                ):
                    continue
                appui = touches.appui(entete.peripherique, clavier)
                if appui is None:
                    continue
                premier_plan = user32.GetForegroundWindow()
                pid.value = 0
                thread = user32.GetWindowThreadProcessId(premier_plan, ctypes.byref(pid)) if premier_plan else 0
                if pid.value == pid_actuel:
                    continue
                disposition = user32.GetKeyboardLayout(thread)
                if disposition != derniere_disposition:
                    raccourcis = _raccourcis_disposition(user32, disposition)
                    derniere_disposition = disposition
                symbole = raccourcis.get(appui)
                if symbole is not None:
                    sur_appui(symbole, premier_plan)
        finally:
            # La procédure par défaut libère les données des WM_INPUT reçus au premier plan.
            user32.DispatchMessageW(ctypes.byref(message))

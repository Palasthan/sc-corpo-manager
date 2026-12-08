"""Vérifie le choix du moniteur et les coordonnées passées à MSS."""

import ctypes
import os
import unittest
from unittest.mock import Mock, patch

import numpy as np

from src.capture import CaptureEcran, CaptureIndisponible, cibler_capture


class CaptureTest(unittest.TestCase):
    def setUp(self):
        self.user32 = self.enterContext(patch("src.capture._charger_user32")).return_value
        self.user32.GetDesktopWindow.return_value = 10
        self.user32.GetShellWindow.return_value = 20
        self.user32.GetForegroundWindow.return_value = 123
        self.user32.MonitorFromWindow.return_value = 456
        self.user32.IsIconic.return_value = False
        self.user32.GetWindowThreadProcessId.side_effect = self._attribuer_pid
        self.pid = os.getpid() + 1
        self.origine = (-2560, -1440)
        self.dimensions = (2560, 1440)
        self.user32.GetMonitorInfoW.side_effect = self._attribuer_zone
        self.mss = self.enterContext(patch("src.capture.mss.mss")).return_value

    def _attribuer_pid(self, _fenetre, pid):
        pid._obj.value = self.pid
        return 42

    def _attribuer_zone(self, _moniteur, info):
        x, y = self.origine
        l, h = self.dimensions
        moniteur = info._obj.moniteur
        moniteur.left, moniteur.top, moniteur.right, moniteur.bottom = x, y, x + l, y + h
        return True

    def test_capture_plein_moniteur_avec_origine_negative_et_coordonnees_physiques(self):
        # La géométrie physique vient de Windows, à gauche ou au-dessus du
        # principal. La capture la transmet telle quelle à MSS.
        self.mss.grab.return_value = np.array([[[12, 34, 56, 255]]], dtype=np.uint8)
        for self.origine, self.dimensions in (
            ((-2560, 0), (2560, 1440)),
            ((0, -1080), (1920, 1080)),
            ((3840, 0), (2560, 1600)),
        ):
            with self.subTest(origine=self.origine, dimensions=self.dimensions):
                cible = cibler_capture(123)
                self.user32.MonitorFromWindow.assert_called_with(123, 0)
                with CaptureEcran(cible) as capture:
                    self.assertEqual(capture.capturer().tolist(), [[[12, 34, 56]]])
                x, y = self.origine
                l, h = self.dimensions
                self.mss.grab.assert_called_with(dict(left=x, top=y, width=l, height=h))

    def test_fenetre_active_changee_avant_prise(self):
        cible = cibler_capture(123)
        self.user32.GetForegroundWindow.return_value = 124
        with self.assertRaisesRegex(CaptureIndisponible, "fenêtre active a changé"):
            with CaptureEcran(cible) as capture:
                capture.capturer()
        self.mss.grab.assert_not_called()
        self.mss.close.assert_called_once()

    def test_moniteur_change_ou_deconnecte_avant_prise(self):
        cible = cibler_capture(123)
        for moniteur in (None, 457):
            with self.subTest(moniteur=moniteur):
                self.user32.MonitorFromWindow.return_value = moniteur
                with self.assertRaises(CaptureIndisponible):
                    with CaptureEcran(cible) as capture:
                        capture.capturer()
        self.mss.grab.assert_not_called()

    def test_pas_de_capture_du_bureau_de_l_overlay_ou_d_une_fenetre_minimisee(self):
        for fenetre in (None, 10, 20):
            with self.subTest(fenetre=fenetre), self.assertRaises(CaptureIndisponible):
                cibler_capture(fenetre)
        self.pid = os.getpid()
        with self.assertRaises(CaptureIndisponible):
            cibler_capture(123)
        self.user32.IsIconic = Mock(return_value=True)
        self.pid = os.getpid() + 1
        with self.assertRaises(CaptureIndisponible):
            cibler_capture(123)
        self.user32.MonitorFromWindow.assert_not_called()

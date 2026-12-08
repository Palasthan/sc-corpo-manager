"""Vérifie le lancement du compagnon et ses résultats avant toute écriture de stock."""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import main
from src.utils import reserver_capture


class LancementCorpoTest(unittest.TestCase):
    def setUp(self):
        self.dossier = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.resultat = self.dossier / "résultat.json"
        self.arguments = ["--corpo-output", str(self.resultat)]

    def test_mutex_commun_aux_deux_modes(self):
        with reserver_capture() as disponible:
            self.assertTrue(disponible)
            with patch("main._capturer") as capturer, patch("main._alerter") as alerter:
                self.assertEqual(main.main([]), 3)
                self.assertEqual(main.main(self.arguments), 3)
                alerter.assert_called_once()
                capturer.assert_not_called()
        with reserver_capture() as disponible:
            self.assertTrue(disponible)
        self.assertFalse(self.resultat.exists())

    def test_destination_deja_publiee_preservee(self):
        self.resultat.write_bytes(b"precedent")
        with patch("main._capturer") as capturer:
            self.assertEqual(main.main(self.arguments), 1)
            capturer.assert_not_called()
        self.assertEqual(self.resultat.read_bytes(), b"precedent")

    def test_annulation_et_erreur_sans_resultat(self):
        with patch("main._capturer", return_value=2):
            self.assertEqual(main.main(self.arguments), 2)
        self.assertFalse(self.resultat.exists())
        with patch("main._capturer", side_effect=RuntimeError("incident simulé")):
            self.assertEqual(main.main(self.arguments), 1)
        self.assertFalse(self.resultat.exists())
        self.assertIn("incident simulé", (self.dossier / "minerai_ocr.log").read_text(encoding="utf-8"))

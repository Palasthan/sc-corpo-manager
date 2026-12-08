"""Tests de la collecte par captures fixes et du traitement concurrent."""

import json
import tempfile
import threading
import time
import unittest
from dataclasses import replace
from pathlib import Path
from unittest.mock import patch

import numpy as np

from src.analyse import Analyseur, Phase
from src.capture import CaptureIndisponible, CibleCapture
from src.collecte import construire_entree, fusionner_json_collecte, saisir_entree
from src.config import Config
from src.infobulle import LectureInfobulle
from src.ocr import MoteurOCR


LECTURE = LectureInfobulle("beryl", 677, 0.675, False, 0.95, "")
CIBLE = CibleCapture(123, 456, (-8, 0, 8, 8))


class CaptureSimulee:
    def __init__(self):
        self.numero = 0
        self.threads = set()

    def __enter__(self):
        self.threads.add(threading.current_thread())
        return self

    def __exit__(self, *_exc):
        self.threads.add(threading.current_thread())

    def capturer(self):
        self.numero += 1
        return np.full((8, 8, 3), self.numero, dtype=np.uint8)


class LecteurSimule:
    def __init__(self, lire, charger):
        self._lire = lire
        self.charger_ocr = charger

    def lire_ecran(self, pixels):
        return self._lire(self, int(pixels[0, 0, 0]))


class AnalyseTest(unittest.TestCase):
    def lancer(self, capture=None, lire=lambda *_: LECTURE, charger=lambda: None, integre=False):
        self.capture = capture or CaptureSimulee()
        self.journal = []
        self.dossier = Path(self.enterContext(tempfile.TemporaryDirectory()))
        cfg = Config(sortie_corpo=self.dossier / "résultat.json" if integre else None)
        self.analyseur = Analyseur(cfg, self.journal.append)
        self.son = self.enterContext(patch("src.analyse._jouer_note"))
        self.enterContext(patch("src.analyse.dossier_application", return_value=self.dossier))
        self.cibler = self.enterContext(patch("src.analyse.cibler_capture", return_value=CIBLE))
        self.ouvrir_capture = self.enterContext(patch("src.analyse.CaptureEcran", return_value=self.capture))
        self.enterContext(patch(
            "src.analyse.LecteurInfobulle", side_effect=lambda *_: LecteurSimule(lire, charger),
        ))

        def faux_raccourcis(arret, sur_appui):
            self.raccourci = sur_appui
            arret.wait()

        self.raccourci = None
        self.enterContext(patch("src.analyse.ecouter_raccourcis", side_effect=faux_raccourcis))
        self.addCleanup(self.analyseur.arreter)
        self.analyseur.demarrer()
        self.attendre(lambda: self.raccourci is not None)

    def attendre(self, condition):
        limite = time.monotonic() + 4
        while not condition():
            if time.monotonic() >= limite:
                self.fail(f"État attendu. Dernier état : {self.analyseur.lire_etat()}")
            time.sleep(0.005)

    def phase(self, phase):
        self.attendre(lambda: self.analyseur.lire_etat().phase is phase)

    def appuyer_plus(self, nombre):
        self.raccourci("+", CIBLE.fenetre)
        self.attendre(lambda: self.son.call_count == nombre)

    def test_remise_corpo_conserve_unites_lues_doublons_et_corrections(self):
        lectures = [
            replace(LECTURE, quantite=4), replace(LECTURE, quantite=4),
            None, replace(LECTURE, cls="glacosite", quantite=0.001),
            replace(LECTURE, cls="janalite", quantite=3, marque_x=True),
        ]
        self.lancer(lire=lambda _lecteur, numero: lectures[numero - 1], integre=True)
        self.phase(Phase.COLLECTE)
        for numero in range(1, len(lectures) + 1):
            self.appuyer_plus(numero)
        self.analyseur.terminer()
        self.phase(Phase.CORRECTION)
        self.assertEqual(self.analyseur.correction_suivante().numero, 3)
        self.analyseur.terminer_correction(3, saisir_entree("Béryl", "0", "7", True, ""))
        self.phase(Phase.EXPORT)
        fichier = self.dossier / "résultat.json"
        self.assertFalse(fichier.exists())
        self.analyseur.generer_collecte()
        self.assertEqual(json.loads(fichier.read_text(encoding="utf-8")), {
            "version": 1,
            "lots": [
                {"cls": "beryl", "q": 677, "qty": 4, "unit": "scu"},
                {"cls": "beryl", "q": 677, "qty": 4, "unit": "scu"},
                {"cls": "béryl", "q": 0, "qty": 7, "unit": "u"},
                {"cls": "glacosite", "q": 677, "qty": 0.001, "unit": "scu"},
                {"cls": "janalite", "q": 677, "qty": 3, "unit": "u"},
            ],
        })
        avant = fichier.read_bytes()
        with self.assertRaises(FileExistsError):
            self.analyseur.generer_collecte()
        self.assertEqual(fichier.read_bytes(), avant)
        self.assertEqual(list(self.dossier.iterdir()), [fichier])

    def test_remise_corpo_vide_quand_toutes_les_captures_sont_ignorees(self):
        self.lancer(lire=lambda *_: None, integre=True)
        self.phase(Phase.COLLECTE)
        self.appuyer_plus(1)
        self.analyseur.terminer()
        self.phase(Phase.CORRECTION)
        self.analyseur.terminer_correction(1, None)
        self.phase(Phase.EXPORT)
        self.assertEqual(json.loads(self.analyseur.generer_collecte()), {"version": 1, "lots": []})

    def test_trois_analyses_paralleles_et_export_dans_ordre_des_prises(self):
        lectures = {}
        demarrage = threading.Lock()
        libera = {i: threading.Event() for i in (1, 2, 3, 4)}

        def lire(lecteur, numero):
            with demarrage:
                lectures[numero] = (lecteur, threading.current_thread())
            if not libera[numero].wait(8):
                raise TimeoutError("OCR simulé bloqué")
            return replace(LECTURE, qualite=numero)

        self.lancer(lire=lire)
        for signal in libera.values():
            self.addCleanup(signal.set)
        self.phase(Phase.COLLECTE)
        self.assertEqual(self.capture.numero, 0)
        for numero in (1, 2, 3, 4):
            self.appuyer_plus(numero)

        self.attendre(lambda: set(lectures) == {1, 2, 3})
        self.cibler.assert_called_with(CIBLE.fenetre)
        self.ouvrir_capture.assert_called_with(CIBLE)
        self.assertEqual(len({lecteur for lecteur, _ in lectures.values()}), 3)
        self.assertEqual(len({thread for _, thread in lectures.values()}), 3)
        self.assertEqual(len(self.capture.threads), 1)
        self.analyseur.terminer()
        self.phase(Phase.TRAITEMENT)
        self.assertEqual(self.analyseur.lire_etat().total, 4)
        self.assertEqual(self.analyseur.lire_etat().traitees, 0)
        with self.assertRaises(RuntimeError):
            self.analyseur.generer_collecte()
        self.assertFalse((self.dossier / "collecte.json").exists())
        self.raccourci("+", CIBLE.fenetre)
        self.raccourci("-", CIBLE.fenetre)

        libera[2].set()
        self.attendre(lambda: 4 in lectures)
        self.assertEqual(self.analyseur.lire_etat().traitees, 1)
        self.assertEqual(list(self.analyseur.lire_entrees()), [2])
        libera[4].set()
        libera[3].set()
        self.attendre(lambda: self.analyseur.lire_etat().traitees == 3)
        libera[1].set()
        self.phase(Phase.EXPORT)
        self.assertEqual(self.capture.numero, 4)
        contenu = self.analyseur.generer_collecte()
        self.assertEqual([ligne["q"] for ligne in json.loads(contenu)], [1, 2, 3, 4])
        self.assertEqual((self.dossier / "collecte.json").read_text(encoding="utf-8"), contenu + "\n")

    def test_retrait_pendant_ocr_et_fermeture_de_la_prise_en_cours(self):
        entre_capture = threading.Event()
        reprendre_capture = threading.Event()
        entre_ocr = threading.Event()
        reprendre_ocr = threading.Event()

        class CaptureLente(CaptureSimulee):
            def capturer(self):
                pixels = super().capturer()
                if self.numero == 3:
                    entre_capture.set()
                    if not reprendre_capture.wait(8):
                        raise TimeoutError("Capture simulée bloquée")
                return pixels

        def lire(_lecteur, numero):
            if numero == 2:
                entre_ocr.set()
                reprendre_ocr.wait(8)
                return None
            return replace(LECTURE, qualite=numero)

        self.lancer(capture=CaptureLente(), lire=lire)
        self.addCleanup(reprendre_capture.set)
        self.addCleanup(reprendre_ocr.set)
        self.phase(Phase.COLLECTE)
        self.appuyer_plus(1)
        self.appuyer_plus(2)
        self.assertTrue(entre_ocr.wait(4))
        self.raccourci("-", CIBLE.fenetre)
        self.raccourci("+", CIBLE.fenetre)
        self.assertTrue(entre_capture.wait(4))
        self.raccourci("+", CIBLE.fenetre)
        self.assertIn("Appui ignoré", self.analyseur.lire_etat().note)
        self.analyseur.terminer()
        self.phase(Phase.TRAITEMENT)
        reprendre_capture.set()
        self.phase(Phase.EXPORT)
        reprendre_ocr.set()
        self.assertEqual([ligne["q"] for ligne in json.loads(self.analyseur.generer_collecte())],
                         [1, 3])
        self.assertEqual(self.son.call_count, 3)
        self.assertEqual(self.capture.numero, 3)

    def test_correction_image_fixe_et_omission_des_captures_ignorees(self):
        partielle = replace(LECTURE, qualite=None)

        def lire(_lecteur, numero):
            if numero == 1:
                return partielle
            if numero == 2:
                raise RuntimeError("échec OCR simulé")
            return None

        self.lancer(lire=lire)
        self.phase(Phase.COLLECTE)
        for numero in (1, 2, 3):
            self.appuyer_plus(numero)
        self.analyseur.terminer()
        self.phase(Phase.CORRECTION)
        with self.assertRaises(RuntimeError):
            self.analyseur.generer_collecte()
        fiche = self.analyseur.correction_suivante()
        self.assertEqual(fiche.lecture, partielle)
        self.assertTrue(fiche.chemin.is_file())
        dossier_captures = fiche.chemin.parent

        entree = saisir_entree(" Béryl ", "677", "0,675", False, "3")
        self.analyseur.terminer_correction(fiche.numero, entree)
        self.assertFalse(fiche.chemin.exists())
        for numero in (2, 3):
            fiche = self.analyseur.correction_suivante()
            self.assertEqual(fiche.numero, numero)
            self.assertIsNone(fiche.lecture)
            self.assertTrue(fiche.chemin.is_file())
            self.analyseur.terminer_correction(fiche.numero, None)

        self.phase(Phase.EXPORT)
        self.assertEqual(json.loads(self.analyseur.generer_collecte()), [
            {"cls": "béryl", "q": 677, "qty": 0.675},
        ])
        self.assertTrue(any("échec OCR simulé" in ligne for ligne in self.journal))
        self.analyseur.arreter()
        self.assertFalse(dossier_captures.exists())

    def test_prise_ratee_sans_confirmation_et_reprise(self):
        class CaptureQuiEchoueUneFois(CaptureSimulee):
            def capturer(self):
                pixels = super().capturer()
                if self.numero == 1:
                    raise OSError("capture simulée impossible")
                return pixels

        self.lancer(capture=CaptureQuiEchoueUneFois())
        self.phase(Phase.COLLECTE)
        self.raccourci("+", CIBLE.fenetre)
        self.attendre(lambda: "Capture impossible" in self.analyseur.lire_etat().note)
        self.assertEqual(self.son.call_count, 0)
        self.assertEqual(self.analyseur.lire_etat().total, 0)
        self.appuyer_plus(1)
        self.analyseur.terminer()
        self.phase(Phase.EXPORT)

    def test_echec_du_chargement(self):
        def charger():
            raise RuntimeError("modèle invalide")

        # Le thread clavier peut s'arrêter avant d'entrer dans son faux écouteur.
        self.lancer(charger=charger)
        self.phase(Phase.ECHEC)
        self.assertIn("modèle invalide", self.analyseur.lire_etat().note)

    def test_validation_manuelle(self):
        entree = saisir_entree("Copper", "359", "20", True, "")
        self.assertEqual(entree.vers_dict(),
                         {"cls": "copper", "q": 359, "qty": 20})
        for saisie in [
            ("", "12", "1", False, ""),
            ("fer", "1001", "3", False, ""),
            ("fer", "12", "0", False, ""),
            ("fer", "12", "3,5", True, ""),
            ("fer", "12", "2", False, "-1"),
        ]:
            with self.subTest(saisie=saisie), self.assertRaises(ValueError):
                saisir_entree(*saisie)

    def test_exporte_le_json_edite_et_refuse_un_json_invalide(self):
        self.lancer()
        self.phase(Phase.COLLECTE)
        self.appuyer_plus(1)
        self.analyseur.terminer()
        self.phase(Phase.EXPORT)
        chemin = self.dossier / "collecte.json"
        chemin.write_text("[]\n", encoding="utf-8")
        for invalide in ('[{"q":', "{}", "[null]", '[{"q":NaN}]'):
            with self.subTest(invalide=invalide), self.assertRaises(ValueError):
                self.analyseur.generer_collecte(invalide)
        self.assertEqual(chemin.read_text(encoding="utf-8"), "[]\n")
        edite = '[{"cls": "béryl", "q": 700, "note": "relue"}]'
        self.assertEqual(self.analyseur.generer_collecte(edite), edite)
        self.assertEqual(chemin.read_text(encoding="utf-8"), edite + "\n")

    def test_fusion_ocr_preserve_les_modifications_et_ajoute_les_nouvelles_lectures(self):
        premiere = construire_entree(LECTURE)
        retiree = construire_entree(replace(LECTURE, cls="silicon"))
        ajoutee = construire_entree(replace(LECTURE, cls="copper"))
        editee = dict(premiere.vers_dict(), q=700, note="relue")
        contenu = json.dumps([editee, retiree.vers_dict()])
        fusion = fusionner_json_collecte(contenu, {1: premiere, 2: retiree}, {1: premiere, 3: ajoutee})
        self.assertEqual(json.loads(fusion), [editee, ajoutee.vers_dict()])

    def test_pas_de_capture_si_la_fenetre_au_premier_plan_est_invalide(self):
        self.lancer()
        self.phase(Phase.COLLECTE)
        self.cibler.side_effect = CaptureIndisponible("Remets le jeu au premier plan.")
        self.raccourci("+", None)
        self.assertIn("premier plan", self.analyseur.lire_etat().note)
        self.assertEqual(self.analyseur.lire_etat().total, 0)
        self.ouvrir_capture.assert_not_called()
        self.son.assert_not_called()

    def test_ocr_sans_texte_et_exception_distincts(self):
        moteur = MoteurOCR()
        with patch.object(moteur, "_moteur", lambda *_args, **_kwargs: (None, None)):
            self.assertEqual(moteur.texte(np.zeros((8, 8, 3), np.uint8)), ("", 0.0))

        def echouer(*_args, **_kwargs):
            raise ValueError("inférence refusée")

        with patch.object(moteur, "_moteur", echouer):
            with self.assertRaisesRegex(ValueError, "inférence refusée"):
                moteur.texte(np.zeros((8, 8, 3), np.uint8), ligne=True)


if __name__ == "__main__":
    unittest.main()

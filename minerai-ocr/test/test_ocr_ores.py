"""Vérifie la lecture OCR des captures annotées de l'inventaire."""

import json
import re
import unittest
import unicodedata
from decimal import Decimal
from pathlib import Path
from unittest.mock import patch

import cv2
import numpy as np

from src.config import Config
from src.collecte import construire_entree
from src.infobulle import LecteurInfobulle
from src.ocr import MoteurOCR


CAPTURES = Path(__file__).resolve().parent / "screenshots"
EVALUATION = CAPTURES.parent / "evaluation"
FORMAT_CAPTURE = re.compile(
    r"(?P<minerai>\S+(?: \S+)*) (?P<qualite>[0-9]+)q "
    r"(?P<quantite>[0-9]+(?:\.[0-9]+)?)qty\s*\.(?:png|jpg)",
    re.IGNORECASE,
)
PILES_ORES = {
    "Copper 359q 20qty.png": 5,
    "Ouratite 310q 8qty.png": 2,
    "Silicon 310q 8qty.png": 2,
}


def sans_accents(nom: str | None) -> str | None:
    if nom is None:
        return None
    return "".join(c for c in unicodedata.normalize("NFD", nom) if not unicodedata.combining(c))


class TestReconnaissanceMinerais(unittest.TestCase):
    def test_confusions_du_i_initial_dans_le_nom(self):
        image = np.zeros((200, 300, 3), dtype=np.uint8)
        moteur = MoteurOCR()
        cas = (
            ([("Pressurized lce", 0.99)], "pressurized ice"),
            ([("Pressurized Lce", 0.99)], "pressurized ice"),
            ([("]ron", 0.99)], "iron"),
            ([("[ron", 0.99)], "iron"),
            ([("in", 0.99)], "tin"),
            ([("", 0.0), ("Pressurized ]ce Volume: 1000000", 0.99)], "pressurized ice"),
            ([("Laranite", 0.99)], "laranite"),
        )
        for lectures, attendu in cas:
            with self.subTest(lectures=lectures):
                lecteur = LecteurInfobulle(Config(), moteur)
                with patch.object(moteur, "texte", side_effect=lectures):
                    nom, _ = lecteur._lire_nom(image, 100, 140, 50, 20, 220, 0)
                self.assertEqual(nom, attendu)

    def test_vote_des_lectures_de_volume(self):
        case = np.zeros((33, 97, 3), dtype=np.uint8)
        moteur = MoteurOCR()
        lecteur = LecteurInfobulle(Config(), moteur)
        absent = ("", 0.0)
        huit = ("0.008 SCU", 0.90)
        neuf = ("0,009SCU", 0.89)
        cas = (
            ("chemin rapide", [("4 SCU", 0.92)], 4),
            ("correction", [huit, neuf, neuf, absent, absent], 0.009),
            ("égalité", [huit, huit, neuf, neuf, absent], None),
            ("lecture isolée peu fiable", [huit, absent, absent, absent, absent], None),
            ("lecture isolée fiable", [absent, ("0.043 SCU", 0.97), absent, absent, absent], 0.043),
            ("ponctuation malformée", [(".0.9", 0.97)] * 5, None),
            ("unité déformée seule", [("0.001 5CL", 0.95)] * 5, None),
            ("unité déformée corroborée", [("0.001 5CL", 0.75), ("0.001 SCU", 0.88),
                                          absent, absent, absent], 0.001),
        )
        for scenario, lectures, attendu in cas:
            with self.subTest(scenario=scenario):
                with patch.object(moteur, "texte", side_effect=lectures) as ocr:
                    volume, _, _ = lecteur._lire_quantite(case, decalage=0)
                self.assertEqual(volume, attendu)
                self.assertEqual(ocr.call_count, len(lectures))

    def test_seul_le_volume_0_001_scu_declenche_la_lecture_en_unites(self):
        capture = CAPTURES / "Ores" / "Copper 359q 20qty.png"
        image = cv2.imdecode(np.frombuffer(capture.read_bytes(), np.uint8), cv2.IMREAD_COLOR)
        self.assertIsNotNone(image)
        moteur = MoteurOCR()
        for volume, quantite, en_unites in (
            (0.001, 5, True),
            (0.009, 0.045, False),
            (0.0009, 0.0045, False),
            (None, None, False),
        ):
            with self.subTest(volume=volume):
                lecteur = LecteurInfobulle(Config(), moteur)
                with patch.object(lecteur, "_lire_quantite", return_value=(volume, "", 0.0)):
                    lecture = lecteur.lire_ecran(image)
                self.assertIsNotNone(lecture)
                self.assertEqual(lecture.multiplicateur, 5)
                self.assertEqual(lecture.quantite, quantite)
                self.assertEqual(lecture.marque_x, en_unites)
                if volume is None:
                    self.assertNotIn("qty", construire_entree(lecture).vers_dict())

    def test_evaluation(self):
        attendus = json.loads((EVALUATION / "expected.json").read_text(encoding="utf-8"))
        captures = sorted(EVALUATION.glob("*.jpg"))
        self.assertEqual(len(captures), len(attendus))
        lecteur = LecteurInfobulle(Config(), MoteurOCR())

        for capture, attendu in zip(captures, attendus, strict=True):
            with self.subTest(capture=capture.name):
                octets = np.frombuffer(capture.read_bytes(), dtype=np.uint8)
                image = cv2.imdecode(octets, cv2.IMREAD_COLOR)
                self.assertIsNotNone(image)
                lecture = lecteur.lire_ecran(image)
                self.assertIsNotNone(lecture)
                entree = construire_entree(lecture).vers_dict()
                self.assertEqual(entree, {cle: attendu[cle] for cle in ("cls", "q", "qty")})
                self.assertEqual(lecture.multiplicateur, attendu["multiplicateur"])

    def test_variations_de_teinte(self):
        lecteur = LecteurInfobulle(Config(), MoteurOCR())
        cas = (
            ("Gems/Aphorite 523q 2qty.png", ("aphorite", 523, 2.0, 2)),
            ("Gems/Dolivine 500q 20qty.png", ("dolivine", 500, 20.0, 20)),
            ("Ores/Copper 359q 20qty.png", ("copper", 359, 20.0, 5)),
        )
        for chemin, attendu in cas:
            octets = np.frombuffer((CAPTURES / chemin).read_bytes(), dtype=np.uint8)
            image = cv2.imdecode(octets, cv2.IMREAD_COLOR)
            hsv = cv2.cvtColor(image, cv2.COLOR_BGR2HSV)
            teinte = hsv[:, :, 0].astype(np.int16)
            for decalage in (-16, 16):
                with self.subTest(capture=chemin, decalage=decalage):
                    hsv[:, :, 0] = (teinte + decalage) % 180
                    lecture = lecteur.lire_ecran(cv2.cvtColor(hsv, cv2.COLOR_HSV2BGR))
                    self.assertIsNotNone(lecture)
                    self.assertEqual(
                        (lecture.cls, lecture.qualite, lecture.quantite, lecture.multiplicateur),
                        attendu,
                    )

    def test_captures_annotees(self):
        captures = sorted(
            fichier
            for fichier in CAPTURES.glob("*/*")
            if fichier.is_file()
            and fichier.suffix.lower() in {".png", ".jpg"}
        )
        self.assertTrue(captures, f"Aucune capture annotée dans {CAPTURES}")

        cfg = Config()
        lecteur = LecteurInfobulle(cfg, MoteurOCR())
        try:
            lecteur.charger_ocr()
        except RuntimeError as exc:
            self.fail(f"Démarrage OCR impossible : {exc}")

        for capture in captures:
            with self.subTest(capture=capture.relative_to(CAPTURES)):
                annotation = FORMAT_CAPTURE.fullmatch(capture.name)
                self.assertIsNotNone(annotation, "Nom de capture hors format")
                minerai = annotation["minerai"].lower()
                qualite = int(annotation["qualite"])
                quantite = Decimal(annotation["quantite"])
                gemme = capture.parent.name == "Gems"
                pile = int(quantite) if gemme else PILES_ORES.get(capture.name, 1)
                attendu = f"minerai={minerai}, qualité={qualite}, quantité={quantite}, pile={pile}x"

                try:
                    octets = np.frombuffer(capture.read_bytes(), dtype=np.uint8)
                    image = cv2.imdecode(octets, cv2.IMREAD_COLOR)
                except (OSError, cv2.error) as exc:
                    self.fail(f"Image illisible ({exc}). Attendu : {attendu}")
                self.assertIsNotNone(image, f"Image illisible. Attendu : {attendu}")
                lecture = lecteur.lire_ecran(image)
                self.assertIsNotNone(lecture, f"Aucune lecture OCR. Attendu : {attendu}")

                quantite_lue = (
                    Decimal(str(lecture.quantite)) if lecture.quantite is not None else None
                )
                diagnostic = (
                    f"Attendu : {attendu}. "
                    f"Lu : minerai={lecture.cls}, qualité={lecture.qualite}, "
                    f"quantité={lecture.quantite}, pile={lecture.multiplicateur}x, "
                    f"texte OCR={lecture.texte!r}"
                )
                self.assertEqual(
                    (sans_accents(lecture.cls), lecture.qualite, quantite_lue, lecture.multiplicateur),
                    (sans_accents(minerai), qualite, quantite, pile),
                    diagnostic,
                )
                self.assertEqual(lecture.marque_x, gemme, diagnostic)
                entree = construire_entree(lecture).vers_dict()
                self.assertEqual(Decimal(str(entree["qty"])), quantite)

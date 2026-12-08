"""Fiche de correction d'une lecture OCR à partir de sa capture."""

from __future__ import annotations

import tkinter as tk
from tkinter import ttk
from typing import Callable

from PIL import Image, ImageTk

from .analyse import Correction
from .collecte import Entree, saisir_entree


class FenetreCorrection:
    def __init__(
        self, parent: tk.Tk, correction: Correction, restantes: int,
        terminer: Callable[[int, Entree | None], None],
    ) -> None:
        self.numero = correction.numero
        self._terminer = terminer
        self._fenetre = fenetre = tk.Toplevel(parent)
        fenetre.title(f"Capture {self.numero} | {restantes} à vérifier")
        fenetre.transient(parent)
        fenetre.attributes("-topmost", True)
        fenetre.protocol("WM_DELETE_WINDOW", self._demander_resolution)

        self._image: Image.Image | None = None
        self._photo: ImageTk.PhotoImage | None = None
        try:
            with Image.open(correction.chemin) as image:
                self._image = image.convert("RGB")
        except OSError:
            pass

        cadre = ttk.Frame(fenetre, padding=12)
        cadre.pack(fill="both", expand=True)
        cadre.columnconfigure(0, weight=1)
        cadre.rowconfigure(0, weight=1)

        largeur = min(1050, max(320, fenetre.winfo_screenwidth() - 112))
        hauteur = min(530, max(180, fenetre.winfo_screenheight() - 290))
        self._toile = toile = tk.Canvas(
            cadre, width=largeur, height=hauteur, bg="#0d1117", highlightthickness=0,
        )
        toile.grid(row=0, column=0, sticky="nsew")
        verticale = ttk.Scrollbar(cadre, orient="vertical", command=toile.yview)
        horizontale = ttk.Scrollbar(cadre, orient="horizontal", command=toile.xview)
        verticale.grid(row=0, column=1, sticky="ns")
        horizontale.grid(row=1, column=0, sticky="ew")
        toile.configure(xscrollcommand=horizontale.set, yscrollcommand=verticale.set)
        toile.bind("<Configure>", self._afficher_image)
        self._zoom = tk.BooleanVar(fenetre)
        ttk.Checkbutton(
            cadre, text="Zoom 100 %", variable=self._zoom, command=self._afficher_image,
        ).grid(row=2, column=0, sticky="w", pady=6)

        lecture = correction.lecture
        self._nom = tk.StringVar(fenetre, (lecture.cls or "") if lecture else "")
        self._qualite = tk.StringVar(
            fenetre, str(lecture.qualite) if lecture and lecture.qualite is not None else "",
        )
        self._quantite = tk.StringVar(
            fenetre, str(lecture.quantite) if lecture and lecture.quantite is not None else "",
        )
        self._unite = tk.StringVar(fenetre, "Unités" if lecture and lecture.marque_x else "SCU")
        self._pile = tk.StringVar(
            fenetre, str(lecture.multiplicateur) if lecture and lecture.multiplicateur else "",
        )
        self._message = tk.StringVar(fenetre)
        self._construire_formulaire(cadre)

    def _construire_formulaire(self, parent: ttk.Frame) -> None:
        fiche = ttk.Frame(parent)
        fiche.grid(row=3, column=0, sticky="ew")
        fiche.columnconfigure(0, weight=1)
        champs = (
            ("Minerai", self._nom, 24),
            ("Qualité", self._qualite, 8),
            ("Quantité totale", self._quantite, 14),
        )
        for colonne, (label, variable, largeur) in enumerate(champs):
            ttk.Label(fiche, text=label).grid(row=0, column=colonne, sticky="w", padx=(0, 8))
            ttk.Entry(fiche, textvariable=variable, width=largeur).grid(
                row=1, column=colonne, sticky="ew", padx=(0, 8),
            )
        ttk.Label(fiche, text="Mesure").grid(row=0, column=3, sticky="w", padx=(0, 8))
        unite = ttk.Combobox(
            fiche, values=("SCU", "Unités"), textvariable=self._unite, width=8, state="readonly",
        )
        unite.grid(row=1, column=3, sticky="w", padx=(0, 8))
        unite.bind("<<ComboboxSelected>>", self._actualiser_pile)
        ttk.Label(fiche, text="Multiplicateur (facultatif)").grid(row=0, column=4, sticky="w")
        self._champ_pile = ttk.Entry(fiche, textvariable=self._pile, width=12)
        self._champ_pile.grid(row=1, column=4, sticky="ew")
        self._actualiser_pile()

        actions = ttk.Frame(parent)
        actions.grid(row=4, column=0, sticky="ew", pady=(8, 0))
        ttk.Label(actions, foreground="#a13719", textvariable=self._message).pack(side="left")
        ttk.Button(actions, text="Valider", command=self._valider).pack(side="right")
        ttk.Button(actions, text="Ignorer", command=self._ignorer).pack(side="right", padx=(0, 8))
        self._fenetre.bind("<Return>", self._valider)

    def _actualiser_pile(self, _event: tk.Event | None = None) -> None:
        self._champ_pile.state(["disabled"] if self._unite.get() == "Unités" else ["!disabled"])

    def _afficher_image(self, _event: tk.Event | None = None) -> None:
        self._toile.delete("all")
        if self._image is None:
            self._toile.create_text(16, 16, anchor="nw", text="Capture indisponible.", fill="white")
            return
        image = self._image
        if not self._zoom.get():
            image = image.copy()
            image.thumbnail((self._toile.winfo_width(), self._toile.winfo_height()),
                            Image.Resampling.LANCZOS)
        self._photo = ImageTk.PhotoImage(image, master=self._fenetre)
        self._toile.create_image(0, 0, image=self._photo, anchor="nw")
        self._toile.configure(scrollregion=(0, 0, *image.size))

    def _valider(self, _event: tk.Event | None = None) -> None:
        try:
            entree = saisir_entree(
                self._nom.get(), self._qualite.get(), self._quantite.get(),
                self._unite.get() == "Unités", self._pile.get(),
            )
        except ValueError as exc:
            self._message.set(str(exc))
            return
        self._terminer(self.numero, entree)

    def _ignorer(self) -> None:
        self._terminer(self.numero, None)

    def _demander_resolution(self) -> None:
        self._message.set("Valide ou ignore cette capture pour poursuivre.")

    def fermer(self) -> None:
        self._fenetre.destroy()

"""Panneau flottant et présentation de l'état de la collecte, sur le thread Tk."""

from __future__ import annotations

import ctypes
import tkinter as tk
from ctypes import wintypes
from tkinter import ttk

from PIL import Image, ImageTk

from .analyse import Analyseur, Phase
from .collecte import Entree, formater_json_collecte, fusionner_json_collecte
from .config import Config
from .correction import FenetreCorrection
from .utils import copier_texte_windows


_GWL_EXSTYLE = -20
_WS_EX_TOOLWINDOW = 0x00000080
_WS_EX_NOACTIVATE = 0x08000000


class Overlay:
    def __init__(self, cfg: Config, analyseur: Analyseur) -> None:
        self._analyseur = analyseur
        self._debug = cfg.debug
        self._integre = cfg.sortie_corpo is not None
        self._code_sortie = 2 if self._integre else 0
        self._ferme = False
        self._exception_interface: BaseException | None = None
        self._drag: tuple[int, int] | None = None
        self._fiche: FenetreCorrection | None = None
        self._erreur_export = ""
        self._entrees_json: dict[int, Entree] = {}
        self._json_calcule = "[]"
        self._diagnostic: tk.Toplevel | None = None
        self._image_debug: ImageTk.PhotoImage | None = None

        self._root = root = tk.Tk()
        if self._integre:
            root.report_callback_exception = self._echec_interface
        root.title("Minerai OCR")
        root.overrideredirect(True)
        root.attributes("-topmost", True)
        root.attributes("-alpha", cfg.opacite_overlay)
        root.geometry("+40+40")
        root.protocol("WM_DELETE_WINDOW", self.fermer)

        fond = "#0d1117"
        cadre = tk.Frame(root, bg=fond, padx=10, pady=8)
        cadre.pack(fill="both", expand=True)
        entete = tk.Frame(cadre, bg=fond)
        entete.pack(fill="x")
        titre = tk.Label(
            entete, text="MINERAI OCR", bg=fond, fg="#7ef0d0", font=("Segoe UI", 9, "bold"),
        )
        titre.pack(side="left")
        ttk.Button(entete, text="×", width=3, command=self.fermer).pack(side="right")

        self._statut = tk.Label(
            cadre, width=44, anchor="w", justify="left", wraplength=320,
            bg=fond, fg="#e6edf3", font=("Segoe UI", 10),
        )
        self._statut.pack(fill="x", pady=(4, 0))
        self._instruction = tk.Label(
            cadre, anchor="w", justify="left", wraplength=320,
            bg=fond, fg="#aeb7c2", font=("Segoe UI", 9),
        )
        self._instruction.pack(fill="x")
        self._progression = ttk.Progressbar(cadre, mode="determinate")

        ttk.Style(root).configure("Overlay.TFrame", background=fond)
        actions = ttk.Frame(cadre, style="Overlay.TFrame")
        actions.pack(fill="x", pady=(6, 0))
        self._terminer = ttk.Button(actions, text="Terminer", command=self._clore_collecte)
        self._terminer.pack(side="right")
        self._retirer = ttk.Button(actions, text="-", width=3, command=self._retirer_capture)
        self._retirer.pack(side="right", padx=(0, 6))
        self._copier = ttk.Button(actions, text="Copier le JSON", command=self._exporter)
        self._bouton_debug = ttk.Button(actions, text="Diagnostic OCR", command=self._afficher_debug)

        self._note = tk.Label(
            cadre, anchor="w", justify="left", wraplength=320,
            bg=fond, fg="#f0a35e", font=("Segoe UI", 8),
        )
        self._note.pack(fill="x")
        if not self._integre:
            self._construire_editeur_json(cadre, fond)

        for widget in (cadre, entete, titre, self._statut, self._instruction):
            widget.bind("<Button-1>", self._debut_deplacement)
            widget.bind("<B1-Motion>", self._deplacement)
        self._actualiser()
        self._configurer_fenetre_windows()
        root.after(100, self._rafraichir)

    def _construire_editeur_json(self, cadre: tk.Frame, fond: str) -> None:
        json_entete = tk.Frame(cadre, bg=fond)
        json_entete.pack(fill="x", pady=(6, 3))
        tk.Label(json_entete, text="JSON", bg=fond, fg="#7ef0d0", font=("Segoe UI", 9)).pack(side="left")
        self._etat_json = tk.Label(json_entete, bg=fond, fg="#aeb7c2", font=("Segoe UI", 8))
        self._etat_json.pack(side="right")
        editeur = tk.Frame(cadre, bg=fond)
        editeur.pack(fill="both", expand=True)
        self._json = tk.Text(
            editeur, width=1, height=8, wrap="word", undo=True, font=("Consolas", 9),
            bg="#161b22", fg="#e6edf3", insertbackground="#e6edf3",
            relief="flat", padx=6, pady=4,
        )
        barre = ttk.Scrollbar(editeur, orient="vertical", command=self._json.yview)
        barre.pack(side="right", fill="y")
        self._json.configure(yscrollcommand=barre.set)
        self._json.pack(side="left", fill="both", expand=True)
        self._json.insert("1.0", self._json_calcule)
        self._json.edit_reset()
        self._json.bind("<Button-1>", self._activer_editeur_json)
        self._json.bind("<Control-a>", self._selectionner_json)

    def _configurer_fenetre_windows(self) -> None:
        # Tk crée le cadre natif au premier affichage. C'est lui qui reçoit
        # les demandes d'activation de Windows lors d'un clic.
        self._root.update_idletasks()
        hwnd = int(self._root.wm_frame(), 16)
        user32 = ctypes.WinDLL("user32", use_last_error=True)
        user32.GetWindowLongW.argtypes = (wintypes.HWND, ctypes.c_int)
        user32.GetWindowLongW.restype = wintypes.LONG
        user32.SetWindowLongW.argtypes = (wintypes.HWND, ctypes.c_int, wintypes.LONG)
        user32.SetWindowLongW.restype = wintypes.LONG
        style = user32.GetWindowLongW(hwnd, _GWL_EXSTYLE)
        ctypes.set_last_error(0)
        precedent = user32.SetWindowLongW(
            hwnd, _GWL_EXSTYLE, style | _WS_EX_TOOLWINDOW | _WS_EX_NOACTIVATE,
        )
        if not precedent and ctypes.get_last_error():
            raise ctypes.WinError(ctypes.get_last_error())

    def _debut_deplacement(self, event: tk.Event) -> None:
        self._drag = (event.x_root - self._root.winfo_x(), event.y_root - self._root.winfo_y())

    def _deplacement(self, event: tk.Event) -> None:
        if self._drag is not None:
            dx, dy = self._drag
            self._root.geometry(f"+{event.x_root - dx}+{event.y_root - dy}")

    def _clore_collecte(self) -> None:
        self._analyseur.terminer()
        self._actualiser()

    def _retirer_capture(self) -> None:
        self._analyseur.retirer_capture()
        self._actualiser()

    def _terminer_fiche(self, numero: int, entree: Entree | None) -> None:
        self._analyseur.terminer_correction(numero, entree)
        self._actualiser()

    def _exporter(self) -> None:
        try:
            self._actualiser_json(forcer=True)
            contenu = self._analyseur.generer_collecte(self._json.get("1.0", "end-1c"))
            copier_texte_windows(self._root.winfo_id(), contenu)
        except (OSError, RuntimeError, ValueError) as exc:
            self._erreur_export = f"Export impossible : {exc}"
            self._actualiser()
        else:
            self.fermer()

    def _activer_editeur_json(self, _event: tk.Event) -> None:
        if self._root.focus_get() != self._json:
            self._json.focus_force()

    def _selectionner_json(self, _event: tk.Event) -> str:
        self._json.tag_add("sel", "1.0", "end-1c")
        return "break"

    def _actualiser_json(self, *, forcer: bool = False) -> None:
        entrees = self._analyseur.lire_entrees()
        if entrees == self._entrees_json:
            return

        contenu = self._json.get("1.0", "end-1c")
        if contenu != self._json_calcule and not forcer and self._root.focus_get() == self._json:
            self._etat_json.configure(text="Résultats en attente pendant la saisie")
            return
        calcule = formater_json_collecte(entree.vers_dict() for entree in entrees.values())
        try:
            nouveau = (
                calcule if contenu == self._json_calcule
                else fusionner_json_collecte(contenu, self._entrees_json, entrees)
            )
        except ValueError:
            self._etat_json.configure(text="Résultats en attente · corrige le JSON")
            if forcer:
                raise
            return
        self._entrees_json = entrees
        self._json_calcule = calcule
        self._etat_json.configure(text="")
        if nouveau != contenu:
            self._json.replace("1.0", "end-1c", nouveau)
            self._json.edit_reset()
            self._json.after_idle(self._json.yview_moveto, 1.0)

    def _rafraichir(self) -> None:
        self._actualiser()
        if not self._ferme:
            self._root.after(100, self._rafraichir)

    def _actualiser(self) -> None:
        etat = self._analyseur.lire_etat()
        if self._integre:
            if etat.phase is Phase.EXPORT:
                self._analyseur.generer_collecte()
                self._code_sortie = 0
                self.fermer()
                return
            if etat.phase is Phase.ECHEC:
                self._code_sortie = 1
                self.fermer()
                return
        else:
            self._actualiser_json()
        statuts = {
            Phase.DEMARRAGE: ("Préparation de la capture et de l’OCR…", ""),
            Phase.COLLECTE: (f"Captures retenues : {etat.total}", "Survole l’infobulle puis appuie sur +."),
            Phase.TRAITEMENT: (
                f"{etat.traitees} / {etat.total} captures traitées",
                f"Captures restantes : {etat.total - etat.traitees}",
            ),
            Phase.CORRECTION: (
                f"Captures à vérifier : {etat.a_corriger}",
                "Complète les lectures incomplètes ou ignore les captures illisibles.",
            ),
            Phase.EXPORT: ("Collecte prête", "Copie le JSON pour fermer l’application."),
            Phase.ECHEC: ("Analyse arrêtée", ""),
        }
        statut, instruction = statuts[etat.phase]
        self._statut.configure(text=statut)
        self._instruction.configure(text=instruction)
        self._note.configure(text=self._erreur_export or etat.note)

        if etat.phase in (Phase.DEMARRAGE, Phase.COLLECTE):
            if not self._terminer.winfo_manager():
                self._terminer.pack(side="right")
                self._retirer.pack(side="right", padx=(0, 6))
            etat_bouton = "normal" if etat.phase is Phase.COLLECTE and etat.total else "disabled"
            self._terminer.configure(state=etat_bouton)
            self._retirer.configure(state=etat_bouton)
        else:
            self._terminer.pack_forget()
            self._retirer.pack_forget()

        if etat.phase is Phase.TRAITEMENT:
            self._progression.configure(maximum=etat.total, value=etat.traitees)
            if not self._progression.winfo_manager():
                self._progression.pack(fill="x", pady=(6, 0), after=self._instruction)
        else:
            self._progression.pack_forget()

        if etat.phase is Phase.EXPORT and not self._copier.winfo_manager():
            self._copier.pack(side="right")
        if self._debug and self._analyseur.lire_diagnostic() is not None:
            if not self._bouton_debug.winfo_manager():
                self._bouton_debug.pack(side="left")
        self._actualiser_fiche(etat.a_corriger)

    def _actualiser_fiche(self, restantes: int) -> None:
        correction = self._analyseur.correction_suivante()
        if self._fiche is not None and (correction is None or self._fiche.numero != correction.numero):
            self._fiche.fermer()
            self._fiche = None
        if correction is not None and self._fiche is None:
            self._fiche = FenetreCorrection(
                self._root, correction, restantes, self._terminer_fiche,
            )

    def _afficher_debug(self) -> None:
        diagnostic = self._analyseur.lire_diagnostic()
        if diagnostic is None:
            return
        if self._diagnostic is not None and self._diagnostic.winfo_exists():
            self._diagnostic.destroy()
        self._diagnostic = fenetre = tk.Toplevel(self._root)
        fenetre.title("Diagnostic OCR — zone, qualité et quantité")
        fenetre.attributes("-topmost", True)
        image = Image.fromarray(diagnostic[:, :, ::-1])
        image.thumbnail((self._root.winfo_screenwidth() - 64, self._root.winfo_screenheight() - 96))
        self._image_debug = ImageTk.PhotoImage(image, master=fenetre)
        ttk.Label(fenetre, image=self._image_debug).pack()

    def _echec_interface(self, _type: type, exc: BaseException, trace) -> None:
        self._exception_interface = exc.with_traceback(trace)
        self.fermer()

    def lancer(self) -> int:
        self._root.mainloop()
        if self._exception_interface is not None:
            raise self._exception_interface
        return self._code_sortie

    def fermer(self) -> None:
        self._ferme = True
        self._analyseur.demander_arret()
        self._root.destroy()

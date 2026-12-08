"""Minerai OCR - lecture externe des infobulles d'inventaire Star Citizen.

Le paquet est découpé par responsabilité :

- ``config``    : toutes les constantes réglables ;
- ``utils``     : chemins PyInstaller, DPI Windows, taille d'écran ;
- ``capture``   : capture d'écran plein écran ``mss`` ;
- ``ocr``       : moteur RapidOCR partagé (chargé une seule fois) ;
- ``infobulle`` : localisation automatique de l'infobulle et lecture
                  (nom, qualité, quantité) ;
- ``collecte``  : empilement des lectures et export JSON ;
- ``overlay``   : panneau ``tkinter`` transparent toujours au premier plan.
"""


__all__ = [
    "capture",
    "collecte",
    "config",
    "infobulle",
    "ocr",
    "overlay",
    "utils",
]

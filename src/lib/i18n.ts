// Traduction FR des noms de ressources Star Citizen (affichage uniquement)
const METALS: Record<string, string> = {
  Gold: 'Or',
  Silver: 'Argent',
  Copper: 'Cuivre',
  Iron: 'Fer',
  Titanium: 'Titane',
  Aluminum: 'Aluminium',
  Tungsten: 'Tungstène',
  Tin: 'Étain',
  Lead: 'Plomb',
  Zinc: 'Zinc',
  Nickel: 'Nickel',
  Silicon: 'Silicium',
  Quartz: 'Quartz',
  Diamond: 'Diamant',
  Corundum: 'Corindon',
  Fluorine: 'Fluor',
  Beryllium: 'Béryllium',
  Boron: 'Bore',
  Agricium: 'Agricium',
  Hadanite: 'Hadanite',
  Dolivine: 'Dolivine',
  Laranite: 'Laranite',
  Aphorite: 'Aphorite',
  Beradom: 'Béradom',
  Carinite: 'Carinite',
  'Revenant Tree Pollen': 'Pollen d’arbre revenant',
  'Agricultural Supplies': 'Fournitures agricoles',
  Ammonia: 'Ammoniac',
};

// traductions exactes prioritaires
const EXACT: Record<string, string> = {
  'Raw Ore': 'Minerai brut',
};

export function tr(name: string): string {
  if (!name) return name;
  if (EXACT[name]) return EXACT[name];
  let out = name;
  out = out.replace(/\(Ore\)/g, '(Minerai)').replace(/\(Raw\)/g, '(Brut)').replace(/\(Refined\)/g, '(Raffiné)');
  out = out.replace(/^Raw\s+/i, 'Brut ');
  // traduit le nom du métal de tête si connu : "Gold (Ore)" -> "Or (Minerai)"
  for (const [en, fr] of Object.entries(METALS)) {
    if (out === en || out.startsWith(en + ' ') || out.startsWith(en + '(')) {
      out = fr + out.slice(en.length);
      break;
    }
  }
  return out;
}

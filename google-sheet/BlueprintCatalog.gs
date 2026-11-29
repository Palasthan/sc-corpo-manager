const IMPORT_TAB = "Imports";
const CATALOG_TAB = "Blueprints";
const HEADERS = ["Catégorie", "Recette", "Nombre de détenteurs", "Détenteurs"];
const LEGACY_HEADERS = ["Recette", "Variante", ...HEADERS.slice(2)];
const IMPORT_HEADERS = ["Inventaire JSON", "Importer", "Résultat"];
const FIRST_RECIPE = 5;
const FIRST_IMPORT = 4;
const UNCLASSIFIED = "Non classée";
const BLUEPRINTS_URL = "https://api.star-citizen.wiki/api/blueprints?page%5Bsize%5D=200";
const COMPONENT_CLASSES = ["civilian", "competition", "industrial", "military", "stealth"];
const GRADED_COMPONENT_TYPES = new Set(["Cooler", "PowerPlant", "QuantumDrive", "Radar", "Shield"]);

function onOpen() {
  SpreadsheetApp.getUi().createMenu("OrgaBlueprint")
    .addItem("Importer la ligne sélectionnée", "importSelectedInventory")
    .addItem("Dédoublonner les détenteurs", "repairCatalogHolders")
    .addItem("Normaliser les noms depuis le Wiki", "normalizeCatalogRecipeNames")
    .addSeparator()
    .addItem("Configurer les onglets", "setupOrgaBlueprint")
    .addToUi();
}

function setupOrgaBlueprint() {
  const book = SpreadsheetApp.getActiveSpreadsheet();
  const lock = LockService.getScriptLock();
  lock.waitLock(5000);
  try {
    const existingCatalog = book.getSheetByName(CATALOG_TAB);
    const existingImports = book.getSheetByName(IMPORT_TAB);
    const legacyCatalog = hasHeaders(existingCatalog, 4, LEGACY_HEADERS);
    if (!legacyCatalog) assertCompatible(existingCatalog, 4, HEADERS);
    assertCompatible(existingImports, 3, IMPORT_HEADERS);
    const catalog = existingCatalog || book.insertSheet(CATALOG_TAB);
    const imports = existingImports || book.insertSheet(IMPORT_TAB);
    if (catalog.getLastRow() === 0) setupCatalog(catalog);
    if (legacyCatalog) migrateCatalog(catalog);
    if (imports.getLastRow() === 0) setupImports(imports);
    SpreadsheetApp.flush();
    book.toast("Colle un inventaire JSON dans Imports.");
  } finally {
    lock.releaseLock();
  }
}

function assertCompatible(sheet, headerRow, headers) {
  if (!sheet || sheet.getLastRow() === 0) return;
  if (!hasHeaders(sheet, headerRow, headers)) {
    throw new Error("L’onglet " + sheet.getName() + " contient déjà des données dans un autre format.");
  }
}

function hasHeaders(sheet, row, headers) {
  return Boolean(sheet) && sheet.getRange(row, 1, 1, headers.length).getValues()[0]
    .every((value, index) => value === headers[index]);
}

function setupCatalog(sheet) {
  sheet.setHiddenGridlines(true).setTabColor("#177e82");
  sheet.setFrozenRows(4);
  sheet.setColumnWidth(1, 190).setColumnWidth(2, 330).setColumnWidth(3, 170).setColumnWidth(4, 440);
  sheet.setRowHeight(1, 48).setRowHeight(2, 31).setRowHeight(4, 34);
  sheet.getRange("A1:D1").merge().setValue("Référentiel des blueprints")
    .setBackground("#102139").setFontColor("#ffffff").setFontSize(22).setFontWeight("bold").setVerticalAlignment("middle");
  sheet.getRange("A2:D2").setBackground("#d9efed").setFontColor("#154c54").setVerticalAlignment("middle");
  sheet.getRange("A2").setValue("Recettes recensées");
  sheet.getRange("B2").setFormula("=COUNTA(B5:B)").setFontWeight("bold");
  sheet.getRange("C2").setValue("Possessions déclarées");
  sheet.getRange("D2").setFormula("=SUM(C5:C)").setFontWeight("bold");
  sheet.getRange("A4:D4").setValues([HEADERS]).setBackground("#17676e").setFontColor("#ffffff")
    .setFontWeight("bold").setVerticalAlignment("middle");
  sheet.getRange(4, 1, sheet.getMaxRows() - 3, 4).createFilter();
}

function migrateCatalog(sheet) {
  const height = Math.max(sheet.getLastRow() - FIRST_RECIPE + 1, 0);
  const oldRows = height ? sheet.getRange(FIRST_RECIPE, 1, height, 4).getValues() : [];
  const categories = oldRows.some(([name]) => name !== "") ? fetchCategories() : new Map();
  const migrated = oldRows.map(([name, variant, count, holders]) => {
    if (name === "" && variant === "" && count === "" && holders === "") return ["", "", "", ""];
    const recipe = legacyName(name, variant);
    const category = categories.get(recipeKey(recipe)) || "";
    return [category, recipe, count, holders];
  });
  const {rows} = mergeInventory(migrated, {recipes: new Map()});
  writeCatalog(sheet, height, rows, true);
  sheet.setColumnWidth(1, 190).setColumnWidth(2, 330);
  sheet.getRange("B2").setFormula("=COUNTA(B5:B)");
  const filter = sheet.getFilter();
  if (filter) {
    const recipeFilter = filter.getColumnFilterCriteria(1);
    filter.removeColumnFilterCriteria(1);
    filter.removeColumnFilterCriteria(2);
    if (recipeFilter) filter.setColumnFilterCriteria(2, recipeFilter);
  }
}

function fetchCategories() {
  const {categories, componentAliases} = fetchBlueprintReference();
  return new Map([...componentAliases, ...categories]);
}

function fetchBlueprintReference() {
  const names = new Map();
  const aliases = new Map();
  const categories = new Map();
  const componentAliases = new Map();
  const visited = new Set();
  function register(index, key, category) {
    if (!index.has(key)) index.set(key, category);
    else if (index.get(key) !== category) index.set(key, "");
  }
  let url = BLUEPRINTS_URL;
  while (url) {
    if (!/^https:\/\/api\.star-citizen\.wiki\/api\/blueprints\?/u.test(url) || visited.has(url)) {
      throw new Error("Pagination invalide dans le référentiel de blueprints.");
    }
    visited.add(url);
    const page = JSON.parse(UrlFetchApp.fetch(url, {escaping: false, headers: {Accept: "application/json"}}).getContentText());
    for (const blueprint of page.data) {
      const name = blueprint.output_name;
      const category = blueprint.output?.type_label;
      if (!name) continue;
      const key = recipeKey(name);
      if (!names.has(key)) names.set(key, cleanText(recipeName(name), 240, true));
      if (!category) continue;
      register(categories, key, category);
      const grade = String(blueprint.output.grade);
      if (GRADED_COMPONENT_TYPES.has(blueprint.output.type) && /^[1-4]$/u.test(grade)) {
        const letter = "abcd"[Number(grade) - 1];
        for (const componentClass of COMPONENT_CLASSES) {
          const alias = key + " " + componentClass + " " + letter;
          register(componentAliases, alias, category);
          register(aliases, alias, key);
        }
      }
    }
    url = page.links.next;
  }
  if (!names.size) throw new Error("Le référentiel de blueprints est vide.");
  return {names, aliases, categories, componentAliases};
}

function normalizeRecipeRows(rows, reference) {
  const {names, aliases, categories} = reference;
  let renamed = 0;
  const normalized = rows.map(([category, name, count, holders]) => {
    if (typeof name !== "string" || !name) return [category, name, count, holders];
    const key = recipeKey(name);
    const canonicalKey = names.has(key) ? key : aliases.get(key);
    const canonicalName = names.get(canonicalKey);
    if (!canonicalName || canonicalName === name) return [category, name, count, holders];
    renamed++;
    return [categories.get(canonicalKey) || category, canonicalName, count, holders];
  });
  if (!renamed) return {renamed, rows};
  return {renamed, rows: mergeInventory(normalized, {recipes: new Map()}).rows};
}

function normalizeCatalogRecipeNames() {
  const reference = fetchBlueprintReference();
  const book = openOrgaSpreadsheet();
  const lock = LockService.getScriptLock();
  lock.waitLock(5000);
  try {
    const catalog = getBlueprintCatalog(book);
    const oldRows = readCatalogRows(catalog);
    const result = normalizeRecipeRows(oldRows, reference);
    if (result.renamed) {
      writeCatalog(catalog, oldRows.length, result.rows);
      SpreadsheetApp.flush();
    }
    book.toast(result.renamed + " ligne(s) renommée(s) selon le Wiki. Les détenteurs ont été conservés.");
  } finally {
    lock.releaseLock();
  }
}

function setupImports(sheet) {
  sheet.setHiddenGridlines(true).setTabColor("#4d769d");
  sheet.setFrozenRows(3);
  sheet.setColumnWidth(1, 520).setColumnWidth(2, 100).setColumnWidth(3, 430);
  sheet.setRowHeight(1, 44).setRowHeight(2, 28).setRowHeight(3, 33);
  sheet.getRange("A1:C1").merge().setValue("Importer un inventaire")
    .setBackground("#102139").setFontColor("#ffffff").setFontSize(22).setFontWeight("bold").setVerticalAlignment("middle");
  sheet.getRange("A2:C2").merge().setValue("Colle le JSON sur une ligne libre, puis coche Importer sur cette ligne.")
    .setBackground("#d9efed").setFontColor("#154c54").setVerticalAlignment("middle");
  sheet.getRange("A3:C3").setValues([IMPORT_HEADERS]).setBackground("#17676e").setFontColor("#ffffff").setFontWeight("bold");
  sheet.getRange("A4:A").setNumberFormat("@").setWrapStrategy(SpreadsheetApp.WrapStrategy.CLIP);
  sheet.getRange("B4:B").insertCheckboxes().setHorizontalAlignment("center");
  sheet.getRange("C4:C").setFontColor("#154c54").setWrap(true);
}

function onEdit(event) {
  const cell = event.range;
  if (cell.getNumRows() !== 1 || cell.getNumColumns() !== 1 || event.value !== "TRUE") {
    return;
  }

  const sheet = cell.getSheet();
  const sheetName = sheet.getName();
  const row = cell.getRow();
  const col = cell.getColumn();

  if (sheetName === IMPORT_TAB && row >= FIRST_IMPORT && col === 2) {
    runImport(sheet, row);
  } else if (sheetName === "Salvage Tracker" && row >= 9 && row <= 30 && col === 1) {
    clearSalvageRow(sheet, row);
  }
}

function clearSalvageRow(sheet, row) {
  // Efface uniquement les colonnes de saisie pour préserver les formules (G, J, O, Q:U)
  sheet.getRangeList([
    `B${row}:F${row}`,
    `H${row}:I${row}`,
    `K${row}:N${row}`,
    `P${row}`
  ]).clearContent();

  // Décoche automatiquement la case
  sheet.getRange(row, 1).setValue(false);
}


function importSelectedInventory() {
  const range = SpreadsheetApp.getActiveRange();
  if (!range || range.getSheet().getName() !== IMPORT_TAB || range.getRow() < FIRST_IMPORT || range.getNumRows() !== 1) {
    SpreadsheetApp.getUi().alert("Sélectionne une ligne de l’onglet Imports.");
    return;
  }
  runImport(range.getSheet(), range.getRow());
}

function readCatalogRows(catalog) {
  const height = Math.max(catalog.getLastRow() - FIRST_RECIPE + 1, 0);
  return height ? catalog.getRange(FIRST_RECIPE, 1, height, 4).getValues() : [];
}

function repairCatalogHolders() {
  const book = SpreadsheetApp.getActiveSpreadsheet();
  const lock = LockService.getScriptLock();
  lock.waitLock(5000);
  try {
    const catalog = book.getSheetByName(CATALOG_TAB);
    if (!hasHeaders(catalog, 4, HEADERS)) throw new Error("Lance OrgaBlueprint → Configurer les onglets.");
    const existing = readCatalogRows(catalog);
    const result = mergeInventory(existing, {recipes: new Map()});
    if (result.changed) writeCatalog(catalog, existing.length, result.rows);
    SpreadsheetApp.flush();
    book.toast(result.changed ? "Listes et compteurs des détenteurs corrigés." : "Listes des détenteurs déjà à jour.");
  } finally {
    lock.releaseLock();
  }
}

function runImport(inbox, row) {
  const lock = LockService.getScriptLock();
  const state = inbox.getRange(row, 2, 1, 2);
  if (!lock.tryLock(3500)) {
    state.setValues([[false, "Import déjà en cours. Réessaie dans quelques secondes."]]);
    return;
  }
  try {
    const catalog = inbox.getParent().getSheetByName(CATALOG_TAB);
    if (!hasHeaders(catalog, 4, HEADERS) || !hasHeaders(inbox, 3, IMPORT_HEADERS)) {
      throw new Error("Lance OrgaBlueprint → Configurer les onglets.");
    }
    const cell = inbox.getRange(row, 1);
    if (cell.getFormula()) throw new Error("Colle le JSON en texte brut dans la colonne A.");
    const batch = parseInventory(cell.getValue());
    const result = applyInventory(catalog, batch);
    state.setValues([[false, result.added + " possession(s) ajoutée(s) · " + result.existing +
      " déjà présente(s) · Détenteurs vérifiés."]]);
    SpreadsheetApp.flush();
  } catch (error) {
    state.setValues([[false, "Import refusé · " + error.message]]);
    SpreadsheetApp.flush();
  } finally {
    lock.releaseLock();
  }
}

function applyInventory(catalog, batch) {
  const existing = readCatalogRows(catalog);
  const result = mergeInventory(existing, batch);
  if (result.changed) writeCatalog(catalog, existing.length, result.rows);
  return result;
}

function cleanText(value, maximum, required) {
  if (typeof value !== "string") throw new Error("Champ texte invalide.");
  const text = value.trim().normalize("NFC");
  if ((required && !text) || text.length > maximum || /[\u0000-\u001f\u007f-\u009f\ufffd]/u.test(text)) {
    throw new Error("Un nom, un pseudo ou une catégorie est invalide.");
  }
  return text;
}

function recipeName(name) {
  return name.replace(/\s*\[BP\]\s*$/iu, "");
}

function recipeKey(name) {
  return recipeName(name.normalize("NFC")).trim().replace(/\s+/gu, " ").toLowerCase();
}

function legacyName(name, variant) {
  const recipe = cleanText(recipeName(cleanText(name, 240, true)), 240, true);
  const suffix = cleanText(variant ?? "", 120, false);
  return suffix ? recipe + " " + suffix : recipe;
}

function parseInventory(raw) {
  if (typeof raw !== "string" || !raw.trim() || raw.length > 49000) {
    throw new Error("Colle un inventaire JSON d’une seule cellule.");
  }
  let decoded;
  try {
    decoded = JSON.parse(raw);
  } catch (_) {
    throw new Error("JSON invalide ou incomplet.");
  }
  if (!decoded || ![1, 2].includes(decoded.version) || !Array.isArray(decoded.blueprints) || !decoded.blueprints.length) {
    throw new Error("Ce JSON ne correspond pas à un inventaire OrgaBlueprint.");
  }
  const recipes = new Map();
  for (const entry of decoded.blueprints) {
    if (!entry || typeof entry !== "object") throw new Error("Recette invalide.");
    const name = decoded.version === 1 ? legacyName(entry.name, entry.variant) :
      cleanText(recipeName(cleanText(entry.name, 240, true)), 240, true);
    const category = decoded.version === 2 ? cleanText(entry.category ?? "", 120, false) : "";
    const key = recipeKey(name);
    if (!recipes.has(key) || (category && !recipes.get(key).category)) recipes.set(key, {name, category});
  }
  const player = cleanText(decoded.player, 100, true);
  if (player.includes(",")) throw new Error("Le pseudo ne peut pas contenir de virgule.");
  return {player, recipes};
}

function mergeInventory(existing, batch) {
  const recipes = new Map();
  let holdersChanged = false;
  for (const [category, name, count, players] of existing) {
    if (category === "" && name === "" && count === "" && players === "") continue;
    if (typeof name !== "string" || !name || typeof category !== "string" || typeof players !== "string" || !players) {
      throw new Error("Une ligne du catalogue est invalide. Rétablis son format avant de réimporter.");
    }
    const key = recipeKey(name);
    if (!recipes.has(key)) recipes.set(key, {name, category: "", holders: new Map()});
    const recipe = recipes.get(key);
    if (category && category !== UNCLASSIFIED) recipe.category = category;
    const names = players.split(/[,\r\n]+/u).map(player => player.trim()).filter(Boolean);
    if (!names.length) throw new Error("Une recette ne contient aucun détenteur valide.");
    holdersChanged = holdersChanged || players !== names.join(", ") || count !== names.length;
    for (const player of names) {
      const canonical = cleanText(player, 100, true);
      const playerKey = canonical.toLowerCase();
      if (recipe.holders.has(playerKey)) {
        holdersChanged = true;
      } else {
        recipe.holders.set(playerKey, canonical);
      }
    }
  }
  let added = 0;
  let categoryChanged = false;
  for (const [key, entry] of batch.recipes) {
    if (!recipes.has(key)) recipes.set(key, {...entry, holders: new Map()});
    const recipe = recipes.get(key);
    if (entry.category && entry.category !== UNCLASSIFIED && recipe.category !== entry.category) {
      recipe.category = entry.category;
      categoryChanged = true;
    }
    if (!recipe.holders.has(batch.player.toLowerCase())) {
      recipe.holders.set(batch.player.toLowerCase(), batch.player);
      added++;
    }
  }
  const collator = new Intl.Collator("fr", {numeric: true, sensitivity: "accent"});
  const rows = [...recipes.values()]
    .map(({name, category, holders}) =>
      [category || UNCLASSIFIED, name, holders.size, [...holders.values()].sort(collator.compare).join(", ")])
    .sort((a, b) => collator.compare(a[0], b[0]) || collator.compare(a[1], b[1]));
  return {added, existing: batch.recipes.size - added, changed: added > 0 || categoryChanged || holdersChanged, rows};
}

function writeCatalog(sheet, previousHeight, rows, migrating = false) {
  const height = Math.max(previousHeight, rows.length);
  const lastRow = FIRST_RECIPE + height - 1;
  if (lastRow > sheet.getMaxRows()) {
    const filter = sheet.getFilter();
    const criteria = HEADERS.map((_, i) => filter && filter.getColumnFilterCriteria(i + 1));
    if (filter) filter.remove();
    sheet.insertRowsAfter(sheet.getMaxRows(), lastRow - sheet.getMaxRows());
    const expanded = sheet.getRange(4, 1, sheet.getMaxRows() - 3, 4).createFilter();
    criteria.forEach((value, i) => { if (value) expanded.setColumnFilterCriteria(i + 1, value); });
  }
  const values = rows.map(([category, name, count, holders]) =>
    [sheetText(category), sheetText(name), count, sheetText(holders)]);
  while (values.length < height) values.push(["", "", "", ""]);
  if (migrating) sheet.getRange(FIRST_RECIPE - 1, 1, height + 1, 4).setValues([HEADERS, ...values]);
  if (!height) return;
  const range = sheet.getRange(FIRST_RECIPE, 1, height, 4);
  if (!migrating) range.setValues(values);
  range.setVerticalAlignment("middle").setFontColor("#19334c");
  sheet.getRange(FIRST_RECIPE, 1, height, 1).setFontWeight("normal");
  sheet.getRange(FIRST_RECIPE, 2, height, 1).setFontWeight("bold");
  sheet.getRange(FIRST_RECIPE, 3, height, 1).setHorizontalAlignment("center");
  sheet.getRange(FIRST_RECIPE, 4, height, 1).setWrapStrategy(SpreadsheetApp.WrapStrategy.CLIP);
  range.setBackgrounds(values.map((_, i) => Array(4).fill(i % 2 ? "#eaf4f7" : "#ffffff")));
  sheet.autoResizeRows(FIRST_RECIPE, height);
}

function sheetText(value) {
  // Preserve an original apostrophe and prevent formula interpretation.
  return /^[=']/u.test(value) ? "'" + value : value;
}

function GET_REFINERIES() {
  const url = "https://api.uexcorp.uk/2.0/space_stations";
  const response = UrlFetchApp.fetch(url);
  const json = JSON.parse(response.getContentText());

  return json.data
    .filter(s =>
      Number(s.has_refinery) === 1 &&
      Number(s.is_available_live) === 1
    )
    .sort((a, b) => a.name.localeCompare(b.name))
    .map(s => [
      s.name,
      s.star_system_name,
      s.planet_name
    ]);
}

function updateRefineriesList() {
  const ss = SpreadsheetApp.getActiveSpreadsheet();
  const sheet = ss.getSheetByName("Raffineries");
  if (!sheet) return;

  // Appelle votre fonction existante GET_REFINERIES()
  const data = GET_REFINERIES();
  if (!data || data.length === 0) return;

  // Normalise en tableau 2D pour setValues
  const rows = Array.isArray(data[0]) ? data : data.map(item => [item]);
  const numCols = rows[0].length;

  // Efface l'ancien contenu (à partir de A2 sur toutes les colonnes concernées)
  const lastRow = Math.max(sheet.getLastRow(), 2);
  const lastCol = Math.max(sheet.getLastColumn(), numCols);
  sheet.getRange(2, 1, lastRow - 1, lastCol).clearContent();

  // Écrit la nouvelle liste avec le bon nombre de colonnes
  sheet.getRange(2, 1, rows.length, numCols).setValues(rows);
}



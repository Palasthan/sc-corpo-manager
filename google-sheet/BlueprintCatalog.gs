const CATALOG_TAB = "Blueprints";
const HEADERS = ["Catégorie", "Recette", "Nombre de détenteurs", "Détenteurs"];
const LEGACY_HEADERS = ["Recette", "Variante", ...HEADERS.slice(2)];
const FIRST_RECIPE = 5;
const MAX_INVENTORY_LENGTH = 49000;
const UNCLASSIFIED = "Non classée";
const BLUEPRINTS_URL = "https://api.star-citizen.wiki/api/blueprints?page%5Bsize%5D=200";
const COMPONENT_CLASSES = ["civilian", "competition", "industrial", "military", "stealth"];
const GRADED_COMPONENT_TYPES = new Set(["Cooler", "PowerPlant", "QuantumDrive", "Radar", "Shield"]);

function onOpen() {
  SpreadsheetApp.getUi().createMenu("Corpo Manager")
    .addItem("Dédoublonner les détenteurs", "repairCatalogHolders")
    .addItem("Normaliser les noms depuis le Wiki", "normalizeCatalogRecipeNames")
    .addSeparator()
    .addItem("Configurer le catalogue Blueprints", "setupBlueprintCatalog")
    .addToUi();
}

function setupBlueprintCatalog() {
  const book = openCorpoSpreadsheet();
  const lock = LockService.getScriptLock();
  lock.waitLock(5000);
  try {
    const existingCatalog = book.getSheetByName(CATALOG_TAB);
    const legacyCatalog = hasHeaders(existingCatalog, 4, LEGACY_HEADERS);
    if (existingCatalog?.getLastRow() && !legacyCatalog && !hasHeaders(existingCatalog, 4, HEADERS)) {
      throw new Error("L’onglet Blueprints contient déjà des données dans un autre format.");
    }
    const catalog = existingCatalog || book.insertSheet(CATALOG_TAB);
    if (catalog.getLastRow() === 0) setupCatalog(catalog);
    if (legacyCatalog) migrateCatalog(catalog);
    SpreadsheetApp.flush();
    book.toast("Catalogue Blueprints configuré.");
  } finally {
    lock.releaseLock();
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
    const recipe = recipeNameWithVariant(name, variant);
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
  const book = openCorpoSpreadsheet();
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

function getBlueprintCatalog(book) {
  const catalog = book.getSheetByName(CATALOG_TAB);
  if (!hasHeaders(catalog, 4, HEADERS)) throw new Error("Le catalogue Blueprints reste à configurer.");
  return catalog;
}

function readCatalogRows(catalog) {
  const height = Math.max(catalog.getLastRow() - FIRST_RECIPE + 1, 0);
  return height ? catalog.getRange(FIRST_RECIPE, 1, height, 4).getValues() : [];
}

function repairCatalogHolders() {
  const book = openCorpoSpreadsheet();
  const lock = LockService.getScriptLock();
  lock.waitLock(5000);
  try {
    const catalog = getBlueprintCatalog(book);
    const existing = readCatalogRows(catalog);
    const result = mergeInventory(existing, {recipes: new Map()});
    if (result.changed) writeCatalog(catalog, existing.length, result.rows);
    SpreadsheetApp.flush();
    book.toast(result.changed ? "Listes et compteurs des détenteurs corrigés." : "Listes des détenteurs déjà à jour.");
  } finally {
    lock.releaseLock();
  }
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

function recipeNameWithVariant(name, variant) {
  const recipe = cleanText(recipeName(cleanText(name, 240, true)), 240, true);
  const suffix = cleanText(variant ?? "", 120, false);
  return suffix ? recipe + " " + suffix : recipe;
}

function readBlueprintInventory(player, version, blueprints) {
  if (version !== 2 || !Array.isArray(blueprints) || !blueprints.length) {
    throw new Error("Format d’inventaire Blueprints invalide.");
  }
  if (JSON.stringify({version, player, blueprints}).length > MAX_INVENTORY_LENGTH) {
    throw new Error("Inventaire Blueprints trop volumineux.");
  }
  player = cleanText(player, 100, true);
  if (player.includes(",")) throw new Error("Le pseudo ne peut pas contenir de virgule.");
  const recipes = new Map();
  for (const entry of blueprints) {
    if (!entry || typeof entry !== "object") throw new Error("Recette invalide.");
    const name = cleanText(recipeName(cleanText(entry.name, 240, true)), 240, true);
    const category = cleanText(entry.category ?? "", 120, false);
    const key = recipeKey(name);
    if (!recipes.has(key) || (category && !recipes.get(key).category)) recipes.set(key, {name, category});
  }
  return {player, recipes};
}

function persistBlueprintInventory(book, sheet, rows, member, version, blueprints) {
  let batch;
  try {
    batch = readBlueprintInventory(member.handle, version, blueprints);
  } catch (error) {
    return {ok: false, message: error.message, error: error.message};
  }
  const catalog = getBlueprintCatalog(book);
  const existing = readCatalogRows(catalog);
  const result = mergeInventory(existing, batch);
  if (result.changed) writeCatalog(catalog, existing.length, result.rows);
  // The import identifies recipes by their canonical name, including when a retry finds them already owned.
  const fulfilled = rows.filter(({table, data}) =>
    table === WISHLIST_BP && data.owner_id === member.id &&
    typeof data.name === 'string' && batch.recipes.has(recipeKey(data.name)));
  for (const wish of fulfilled.sort((a, b) => b.row - a.row)) sheet.deleteRow(wish.row);
  return {
    ok: true, added: result.added, existing: result.existing,
    player: batch.player, wishlist_removed: fulfilled.length,
  };
}

function verifyBlueprintImportSetup() {
  const rows = readCatalogRows(getBlueprintCatalog(openCorpoSpreadsheet()));
  mergeInventory(rows, {recipes: new Map()});
  console.log("Accès au catalogue vérifié. Lignes lues : " + rows.length);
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

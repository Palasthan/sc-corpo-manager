const MEMBER_TOKEN_PROPERTY = "ORGABLUEPRINT_MEMBERS";
const MEMBER_TOKEN_FORMAT = /^[a-zA-Z0-9_-]{32,128}$/;
const MEMBER_HASH_FORMAT = /^sha256:[a-f0-9]{64}$/;

function importLegacyBlueprints(request, size) {
  if (size > 51000) {
    return blueprintImportResponse({ok: false, message: "Inventaire vide ou trop volumineux."});
  }
  let player;
  try {
    player = orgaMemberHandle(orgaMemberTokens(), request.token);
  } catch (error) {
    return blueprintImportResponse({ok: false, message: error.message});
  }
  if (!player) {
    return blueprintImportResponse({ok: false, code: "invalid_token", message: "Jeton membre invalide."});
  }

  const lock = LockService.getScriptLock();
  if (!lock.tryLock(5000)) {
    return blueprintImportResponse({ok: false, message: "Un autre import est en cours. Réessaie dans quelques secondes."});
  }
  try {
    const result = persistBlueprintInventory(openOrgaSpreadsheet(), player, request.version, request.blueprints);
    SpreadsheetApp.flush();
    return blueprintImportResponse(result);
  } catch (error) {
    console.error("OrgaBlueprint : échec de l’accès au catalogue ou de l’import : " + error.message);
    return blueprintImportResponse({ok: false, message: "Impossible d’enregistrer l’inventaire dans le classeur."});
  } finally {
    lock.releaseLock();
  }
}

function readMemberTokenRegistry(properties) {
  try {
    const members = JSON.parse(properties.getProperty(MEMBER_TOKEN_PROPERTY) ?? "{}");
    if (members && typeof members === "object" && !Array.isArray(members)) {
      if (!Object.prototype.hasOwnProperty.call(members, "version")) return { entries: members, legacy: true };
      if (members.version === 1 && members.hashes && typeof members.hashes === "object" && !Array.isArray(members.hashes)) {
        return { entries: members.hashes, legacy: false };
      }
    }
  } catch (_) {
    // A malformed configuration must not invalidate tokens stored on clients.
  }
  throw new Error("La liste des membres est mal configurée.");
}

function memberTokenHash(token) {
  const bytes = Utilities.computeDigest(Utilities.DigestAlgorithm.SHA_256, token, Utilities.Charset.UTF_8);
  return "sha256:" + bytes.map((byte) => (byte & 255).toString(16).padStart(2, "0")).join("");
}

function hashMemberTokenRegistry({ entries, legacy }) {
  const hashes = Object.create(null);
  let migrated = 0;
  for (const [key, handle] of Object.entries(entries)) {
    const isHash = MEMBER_HASH_FORMAT.test(key);
    if (typeof handle !== "string" || !handle.trim() || (!isHash && (!legacy || !MEMBER_TOKEN_FORMAT.test(key)))) {
      throw new Error("Une entrée du registre des jetons est invalide.");
    }
    const hash = isHash ? key : memberTokenHash(key);
    if (Object.prototype.hasOwnProperty.call(hashes, hash) && hashes[hash] !== handle) {
      throw new Error("Un même jeton est associé à plusieurs pseudos.");
    }
    hashes[hash] = handle;
    if (!isHash) migrated++;
  }
  return { hashes, migrated };
}

function orgaMemberTokens() {
  const properties = PropertiesService.getScriptProperties();
  return hashMemberTokenRegistry(readMemberTokenRegistry(properties)).hashes;
}

function orgaMemberHandle(members, token) {
  if (typeof token !== "string" || !MEMBER_TOKEN_FORMAT.test(token)) return null;
  const hash = memberTokenHash(token);
  if (!Object.prototype.hasOwnProperty.call(members, hash)) return null;
  const handle = members[hash];
  if (typeof handle !== "string" || !handle.trim()) throw new Error("Le pseudo associé au jeton est invalide.");
  return cleanText(handle, 100, true);
}

// Run from the Apps Script editor after publishing the compatible web app.
function migrateMemberTokensToHashes() {
  const lock = LockService.getScriptLock();
  lock.waitLock(5000);
  try {
    const properties = PropertiesService.getScriptProperties();
    const registry = readMemberTokenRegistry(properties);
    const { hashes, migrated } = hashMemberTokenRegistry(registry);
    if (registry.legacy) properties.setProperty(MEMBER_TOKEN_PROPERTY, JSON.stringify({version: 1, hashes}));
    console.log(migrated + " jeton(s) converti(s) en empreintes SHA-256.");
    return migrated;
  } finally {
    lock.releaseLock();
  }
}

function openOrgaSpreadsheet() {
  const spreadsheetId = PropertiesService.getScriptProperties().getProperty("ORGABLUEPRINT_SPREADSHEET_ID");
  if (spreadsheetId) return SpreadsheetApp.openById(spreadsheetId);
  const book = SpreadsheetApp.getActiveSpreadsheet();
  if (!book) throw new Error("La propriété ORGABLUEPRINT_SPREADSHEET_ID est absente.");
  return book;
}

function getBlueprintCatalog(book) {
  const catalog = book.getSheetByName(CATALOG_TAB);
  if (!hasHeaders(catalog, 4, HEADERS)) throw new Error("Le catalogue Blueprints reste à configurer.");
  return catalog;
}

// Les deux chemins HTTP appellent cette fonction sous le verrou du script.
function persistBlueprintInventory(book, player, version, blueprints) {
  let batch;
  try {
    batch = parseInventory(JSON.stringify({version, player, blueprints}));
  } catch (error) {
    return {ok: false, message: error.message, error: error.message};
  }
  const result = applyInventory(getBlueprintCatalog(book), batch);
  return {ok: true, added: result.added, existing: result.existing, player: batch.player};
}

function verifyBlueprintImportSetup() {
  const rows = readCatalogRows(getBlueprintCatalog(openOrgaSpreadsheet()));
  mergeInventory(rows, {recipes: new Map()});
  console.log("Accès au catalogue vérifié. Lignes lues : " + rows.length);
}

function blueprintImportResponse(result) {
  return ContentService.createTextOutput(JSON.stringify(result)).setMimeType(ContentService.MimeType.JSON);
}

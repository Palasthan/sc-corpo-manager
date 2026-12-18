/**
 * Fonction one-shot à exécuter une seule fois dans l’éditeur Apps Script
 * (dans le même projet que Code.gs, BlueprintCatalog.gs et CorpoConfig.gs)
 * pour exporter toutes les données du classeur au format attendu par POST /v1/admin/import.
 *
 * Étapes :
 * 1. Vérifie que migrateMemberTokensToHashes() et applyStockQuantityMigration() ont déjà été exécutées.
 * 2. Exécute exportCorpoMigrationSnapshot() depuis l’éditeur Apps Script.
 * 3. Télécharge le fichier `corpo-export-YYYY-MM-DD.json` créé à la racine de ton Google Drive.
 * 4. Importe-le via POST /v1/admin/import puis supprime le fichier JSON temporaire.
 */
function exportCorpoMigrationSnapshot() {
  const lock = LockService.getScriptLock();
  lock.waitLock(10000);
  try {
    const book = openCorpoSpreadsheet();
    const tokens = readMemberTokens();
    const sheet = ensureCorpoSheet(book);
    const corpoRows = readCorpoRows(sheet).map(({ table, id, data }) => ({ table, id, data }));

    const blueprints = [];
    const catalog = book.getSheetByName(CATALOG_TAB);
    if (catalog && hasHeaders(catalog, 4, HEADERS)) {
      for (const [category, name, _count, holders] of readCatalogRows(catalog)) {
        if (!name) continue;
        blueprints.push({
          category: String(category || ""),
          name: String(name),
          holders: String(holders || "")
            .split(/[,\r\n]+/u)
            .map((h) => h.trim())
            .filter(Boolean),
        });
      }
    }

    const presence = [];
    const presenceSheet = book.getSheetByName(MEMBER_PRESENCE_SHEET);
    if (presenceSheet && presenceSheet.getLastRow() > 1) {
      const values = presenceSheet.getRange(2, 1, presenceSheet.getLastRow() - 1, 5).getValues();
      for (const [member_id, handle, shard, location, updated_at] of values) {
        if (!member_id && !handle) continue;
        presence.push({
          member_id: String(member_id || ""),
          handle: String(handle || ""),
          shard: String(shard || ""),
          location: String(location || ""),
          updated_at: updated_at instanceof Date ? updated_at.toISOString() : String(updated_at || ""),
        });
      }
    }

    const operationMessages = [];
    const msgSheet = book.getSheetByName(OPERATION_MESSAGES);
    if (msgSheet && msgSheet.getLastRow() > 1) {
      const values = msgSheet.getRange(2, 1, msgSheet.getLastRow() - 1, 4).getValues();
      for (const [operation_id, visible, message_id, json] of values) {
        if (!operation_id || !message_id) continue;
        let data = {};
        try {
          data = JSON.parse(json || "{}");
        } catch (_e) {
          data = {};
        }
        operationMessages.push({
          operation_id: String(operation_id),
          visible: Boolean(visible),
          message_id: String(message_id),
          data,
        });
      }
    }

    const snapshot = {
      schemaVersion: 1,
      exportedAt: new Date().toISOString(),
      tokens,
      corpoRows,
      blueprints,
      presence,
      operationMessages,
    };

    const fileName = "corpo-export-" + new Date().toISOString().slice(0, 10) + ".json";
    const file = DriveApp.createFile(fileName, JSON.stringify(snapshot, null, 2), MimeType.PLAIN_TEXT);
    console.log("Export créé dans Google Drive : " + fileName + " (id=" + file.getId() + ")");
    console.log("Révision Tricount actuelle : " + corpoExpenseLedger(readCorpoRows(sheet)).revision);
    return { fileName, fileId: file.getId(), corpoRows: corpoRows.length, blueprints: blueprints.length };
  } finally {
    lock.releaseLock();
  }
}

// Point d'entrée commun pour Corpo Manager et les anciens clients OrgaBlueprint.
const SHEET = 'corpo';
const CORPO_TABLES = new Set(['members', 'ships', 'operations', 'participants', 'expenses', 'refinery', 'stock', 'salvage']);
const CREATE_ONLY_TABLES = new Set(['ships', 'expenses', 'refinery', 'salvage']);

function ensureSheet() {
  const book = openOrgaSpreadsheet();
  const existing = book.getSheetByName(SHEET);
  if (existing) return existing;
  const sheet = book.insertSheet(SHEET);
  sheet.appendRow(['table', 'id', 'json']);
  return sheet;
}

function readCorpoRows(sheet) {
  return sheet.getDataRange().getValues().slice(1).flatMap(([table, id, json], index) => {
    if (!table) return [];
    let data;
    try {
      data = JSON.parse(json || '{}');
    } catch (_error) {
      data = {};
    }
    return [{ table: String(table), id: String(id), data: data || {}, row: index + 2 }];
  });
}

function writeCorpoRow(sheet, table, id, data, previous) {
  const values = [table, id, JSON.stringify(data)];
  if (previous) sheet.getRange(previous.row, 1, 1, 3).setValues([values]);
  else sheet.appendRow(values);
}

function corpoMember(handle, rows) {
  const key = handle.normalize('NFC').trim().toLowerCase();
  const sameHandle = (value) => typeof value === 'string' && value.normalize('NFC').trim().toLowerCase() === key;
  const saved = rows.find((r) => r.table === 'members' && sameHandle(r.data.handle));
  // Reuse old account IDs so fleet, operation and expense references still resolve.
  const old = saved ? null : rows.find((r) => r.table === 'users' && sameHandle(r.data.username));
  const id = saved?.id || old?.id || 'm_' + Utilities.computeDigest(Utilities.DigestAlgorithm.SHA_256, key)
    .map((byte) => (byte & 255).toString(16).padStart(2, '0')).join('');
  return publicCorpoMember(id, handle, saved?.data, old?.data.display_name);
}

function publicCorpoMember(id, handle, data = {}, displayName) {
  return {
    id, handle,
    display_name: data.display_name || displayName || handle,
    rank: data.rank || '',
    status: ['active', 'away', 'inactive'].includes(data.status) ? data.status : 'active',
    joined_at: data.joined_at || '',
    notes: data.notes || '',
    created_at: data.created_at || '',
  };
}

function jsonOut(obj) {
  return ContentService.createTextOutput(JSON.stringify(obj)).setMimeType(ContentService.MimeType.JSON);
}

function doGet() {
  return jsonOut({ ok: true, app: 'Corpo Manager API', version: 3 });
}

function doPost(e) {
  const scriptStart = Date.now();
  const raw = e && e.postData && e.postData.contents;
  let body;
  try {
    body = JSON.parse(raw || 'null');
  } catch (_error) {
    return jsonOut({ ok: false, error: 'JSON invalide', message: 'JSON invalide.' });
  }
  if (!body || typeof body !== 'object' || Array.isArray(body)) {
    return jsonOut({ ok: false, error: 'Requête invalide', message: 'Requête invalide.' });
  }
  if (!Object.prototype.hasOwnProperty.call(body, 'action')) return importLegacyBlueprints(body, raw.length);
  if (body.action === 'ping') return doGet();

  let members;
  let handle;
  try {
    members = orgaMemberTokens();
    handle = orgaMemberHandle(members, body.token);
  } catch (error) {
    return jsonOut({ ok: false, error: error.message });
  }
  if (!handle) return jsonOut({ ok: false, code: 'invalid_token', error: 'Jeton membre invalide ou révoqué.' });

  const lock = LockService.getScriptLock();
  const lockStart = Date.now();
  if (!lock.tryLock(5000)) {
    return jsonOut({ ok: false, code: 'busy', error: 'Le classeur est occupé. Réessaie dans quelques secondes.' });
  }
  try {
    const readStart = Date.now();
    const sheet = ensureSheet();
    const rows = readCorpoRows(sheet);
    const sheetReadMs = Date.now() - readStart;
    const response = handleCorpoRequest(body, sheet, rows, corpoMember(handle, rows), members);
    if (response.ok && ['upsert', 'del', 'blueprints_import', 'stock_deposit'].includes(body.action)) SpreadsheetApp.flush();
    if (body.metrics === true) {
      response.metrics = { scriptMs: Date.now() - scriptStart, sheetReadMs, lockWaitMs: readStart - lockStart, rowsRead: rows.length };
    }
    return jsonOut(response);
  } catch (_error) {
    return jsonOut({ ok: false, error: 'Impossible de traiter la requête dans le classeur.' });
  } finally {
    lock.releaseLock();
  }
}

function handleCorpoRequest(body, sheet, rows, member, tokens) {
  const { action, table } = body;
  switch (action) {
    case 'me':
      return { ok: true, member };
    case 'blueprints_list': {
      const blueprints = readCatalogRows(getBlueprintCatalog(openOrgaSpreadsheet()))
        .filter((row) => row[1])
        .map(([category, name, count, holders]) => ({ category, name, count, holders }));
      return { ok: true, blueprints };
    }
    case 'blueprints_import':
      return persistBlueprintInventory(openOrgaSpreadsheet(), member.handle, body.version, body.blueprints);
    case 'stock_deposit':
      return depositCorpoStock(body, sheet, rows, member);
    case 'list': {
      if (!CORPO_TABLES.has(table)) return { ok: false, error: 'Table inconnue' };
      return { ok: true, items: corpoTableItems(table, rows, tokens) };
    }
    case 'list_many': {
      if (!Array.isArray(body.tables) || !body.tables.length || body.tables.length > CORPO_TABLES.size ||
          body.tables.some((name) => !CORPO_TABLES.has(name))) return { ok: false, error: 'Tables inconnues' };
      const tables = [...new Set(body.tables)].map((name) => [name, corpoTableItems(name, rows, tokens)]);
      return { ok: true, tables: Object.fromEntries(tables) };
    }
    case 'upsert':
    case 'del': {
      if (!CORPO_TABLES.has(table)) return { ok: false, error: 'Table inconnue' };
      const id = body.id ? String(body.id) : 'id_' + Utilities.getUuid();
      if (!/^[a-zA-Z0-9_.-]{1,160}$/.test(id)) return { ok: false, error: 'Identifiant invalide' };
      const previous = rows.find((r) => r.table === table && r.id === id);
      if (action === 'del' && !previous) return { ok: true };
      if (action === 'upsert' && (!body.data || typeof body.data !== 'object' || Array.isArray(body.data))) {
        return { ok: false, error: 'Données invalides' };
      }
      const next = action === 'del' ? null : { ...previous?.data, ...body.data };
      if (table === 'stock' ? !ownsCorpoStock(previous?.data, member) || (next && !ownsCorpoStock(next, member))
          : !canWriteCorpoRow(table, id, member.id, previous?.data, next, rows)) {
        return { ok: false, error: 'Accès refusé' };
      }
      if (action === 'upsert' && CREATE_ONLY_TABLES.has(table) && body.createOnly === true && previous) {
        return { ok: true, id, item: { ...previous.data, id } };
      }
      if (next) {
        delete next.id;
        const data = table === 'members'
          ? publicCorpoMember(member.id, member.handle, {
              ...member, display_name: next.display_name ?? member.display_name,
              status: next.status ?? member.status, notes: next.notes ?? member.notes,
            })
          : next;
        delete data.id;
        if (table === 'stock') {
          delete data._deposits;
          if (previous?.data._deposits) data._deposits = previous.data._deposits;
          data.owner = member.handle;
          data.owner_id = member.id;
        }
        writeCorpoRow(sheet, table, id, data, previous);
        return { ok: true, id, item: table === 'stock' ? publicStockLot(id, data) : { ...data, id } };
      } else {
        if (table === 'stock' && previous.data._deposits?.length) {
          writeCorpoRow(sheet, 'stock_receipts', id, { owner_id: member.id, _deposits: previous.data._deposits }, previous);
        } else {
          sheet.deleteRow(previous.row);
        }
      }
      return { ok: true, id };
    }
    default:
      return { ok: false, error: 'Action inconnue' };
  }
}

function stockKeyPart(value) {
  return typeof value === 'string' ? value.normalize('NFC').trim().toLowerCase() : '';
}

function ownsCorpoStock(lot, member) {
  return !lot || (lot.owner_id ? lot.owner_id === member.id : stockKeyPart(lot.owner) === stockKeyPart(member.handle));
}

function publicStockLot(id, data) {
  const { _deposits, ...lot } = data;
  return { ...lot, id };
}

function depositCorpoStock(body, sheet, rows, member) {
  const { requestId, data } = body;
  if (typeof requestId !== 'string' || !/^st_[a-f0-9-]{36}$/.test(requestId)) {
    return { ok: false, error: 'Identifiant de dépôt invalide.' };
  }
  const replay = rows.find((r) => (r.table === 'stock' || r.table === 'stock_receipts') &&
    ownsCorpoStock(r.data, member) && r.data._deposits?.includes(requestId));
  if (replay) return replay.table === 'stock'
    ? { ok: true, item: publicStockLot(replay.id, replay.data) }
    : { ok: true, item: null, removedId: replay.id };

  const { commodity_uuid, name, location, quality = null, scu, note = '' } = data || {};
  const milli = Math.round(scu * 1000);
  if (typeof commodity_uuid !== 'string' || !commodity_uuid.trim() || typeof name !== 'string' || !name.trim() ||
      typeof location !== 'string' || !location.trim() || typeof note !== 'string' ||
      (quality !== null && (!Number.isFinite(quality) || quality < 0)) ||
      typeof scu !== 'number' || !Number.isSafeInteger(milli) || milli <= 0 || milli / 1000 !== scu) {
    return { ok: false, error: 'Dépôt invalide. Vérifie la quantité, le lieu et la marchandise.' };
  }
  const previous = rows.find((r) => r.table === 'stock' && ownsCorpoStock(r.data, member) &&
    r.data.commodity_uuid === commodity_uuid && stockKeyPart(r.data.location) === stockKeyPart(location) &&
    (r.data.quality ?? null) === quality);
  const total = Math.round((previous?.data.scu ?? 0) * 1000) + milli;
  if (!Number.isSafeInteger(total)) return { ok: false, error: 'Quantité de stock trop élevée.' };
  const now = new Date().toISOString();
  const id = previous?.id ?? 'id_' + Utilities.getUuid();
  const lot = {
    owner_id: member.id, owner: member.handle, commodity_uuid, name: name.trim(),
    location: previous?.data.location ?? location.trim(), quality, scu: total / 1000,
    deposited_at: now, created_at: previous?.data.created_at ?? now,
    note: note.trim() || previous?.data.note || '',
    _deposits: [...(previous?.data._deposits ?? []), requestId],
  };
  // The receipt and quantity are committed together in one row write.
  writeCorpoRow(sheet, 'stock', id, lot, previous);
  return { ok: true, item: publicStockLot(id, lot) };
}

function corpoTableItems(table, rows, tokens) {
  if (table === 'stock') return rows.filter((r) => r.table === table).map((r) => publicStockLot(r.id, r.data));
  if (table !== 'members') return rows.filter((r) => r.table === table).map((r) => ({ ...r.data, id: r.id }));
  const items = new Map();
  for (const row of rows.filter((r) => r.table === 'members' && r.data.handle)) {
    items.set(row.id, publicCorpoMember(row.id, row.data.handle, row.data));
  }
  for (const handle of new Set(Object.values(tokens))) {
    if (typeof handle !== 'string' || !handle.trim()) continue;
    const profile = corpoMember(handle.trim(), rows);
    items.set(profile.id, profile);
  }
  return [...items.values()];
}

function canWriteCorpoRow(table, id, memberId, previous, next, rows) {
  switch (table) {
    case 'members':
      return id === memberId && Boolean(next);
    case 'ships':
      return (!previous || previous.owner_id === memberId) && (!next || next.owner_id === memberId);
    case 'operations':
      return (!previous || previous.created_by === memberId) && (!next || next.created_by === memberId);
    case 'participants': {
      const record = next || previous;
      if (id !== record.operation_id + '__' + record.member_id) return false;
      const op = rows.find((r) => r.table === 'operations' && r.id === record.operation_id);
      return (!next || Boolean(op)) && (record.member_id === memberId || op?.data.created_by === memberId);
    }
    default:
      return true;
  }
}

// API de Corpo Manager.
const SHEET = 'corpo';
const OPERATION_MESSAGES = 'operation_messages';
const WISHLIST_BP = 'wishlist_bp';
const COMPONENT_STOCK = 'component_stock';
const CORPO_TABLES = new Set(['members', 'ships', 'operations', 'participants', 'expenses', 'refinery', 'stock', 'salvage', WISHLIST_BP, COMPONENT_STOCK]);
const CREATE_ONLY_TABLES = new Set(['ships', 'expenses', 'refinery', 'salvage']);
const EXPENSE_RECEIPTS = 'expense_receipts';
const SALVAGE_OPEN = ['En vol', 'En cours de raffinage', 'Prêt pour vente', 'Vente incomplète'];
const SALVAGE_CLOSED = 'Clôturé';
const SALVAGE_GAIN_PREFIX = 'salvage_gain_';

function ensureCorpoSheet(book) {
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
  if (typeof body.action !== 'string' || !body.action) {
    return jsonOut({ ok: false, error: 'Action inconnue' });
  }
  if (body.action === 'ping') return doGet();

  let members;
  let handle;
  try {
    members = readMemberTokens();
    handle = memberHandleForToken(members, body.token);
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
    const book = openCorpoSpreadsheet();
    const sheet = ensureCorpoSheet(book);
    const rows = readCorpoRows(sheet);
    const sheetReadMs = Date.now() - readStart;
    const response = handleCorpoRequest(body, book, sheet, rows, corpoMember(handle, rows), members);
    if (response.ok && ['member_presence', 'upsert', 'del', 'operation_create', 'participation_change', 'blueprints_import', 'stock_deposit', 'stock_edit', 'stock_move', 'component_stock_edit', 'component_stock_delete', 'expense_receive', 'refinery_status', 'salvage_update', 'salvage_close'].includes(body.action)) SpreadsheetApp.flush();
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

function handleCorpoRequest(body, book, sheet, rows, member, tokens) {
  const { action, table } = body;
  if (action === 'member_presence') return writeMemberPresence(book, member, body);
  if ((action.startsWith('stock_') || table === 'stock' ||
      (action === 'list_many' && Array.isArray(body.tables) && body.tables.includes('stock'))) &&
      rows.some((row) => row.table === 'stock' && Object.hasOwn(row.data, 'scu'))) {
    return { ok: false, code: 'stock_migration_required', error: 'Le stock doit être migré vers les quantités avec unité.' };
  }
  if ((action === 'stock_move' || (action === 'del' && table === 'stock')) && body.stockQuantityVersion !== 1) {
    return { ok: false, code: 'stock_client_outdated', error: 'Mets à jour Corpo Manager pour modifier le stock.' };
  }
  switch (action) {
    case 'message_counts':
    case 'message_list':
    case 'message_send':
    case 'message_edit':
    case 'message_delete':
      return operationDiscussion(body, book, rows, member);
    case 'operation_create':
      return createCorpoOperation(body, sheet, rows, member, tokens);
    case 'participation_change':
      return changeCorpoParticipation(body, sheet, rows, member, tokens);
    case 'me':
      return { ok: true, member };
    case 'blueprints_list': {
      const blueprints = readCatalogRows(getBlueprintCatalog(book))
        .filter((row) => row[1])
        .map(([category, name, count, holders]) => ({ category, name, count, holders }));
      return { ok: true, blueprints };
    }
    case 'blueprints_import':
      return persistBlueprintInventory(book, sheet, rows, member, body.version, body.blueprints);
    case 'stock_deposit':
      return depositCorpoStock(body, sheet, rows, member);
    case 'stock_deposit_many':
      return depositCorpoStockMany(body, sheet, rows, member);
    case 'stock_edit':
      return editCorpoStock(body, sheet, rows, member);
    case 'stock_move':
      return moveCorpoStock(body, sheet, rows, member);
    case 'component_stock_deposit_many':
      return depositComponentStock(body, sheet, rows, member);
    case 'component_stock_edit':
    case 'component_stock_delete':
      return changeComponentStock(body, sheet, rows, member);
    case 'expense_receive':
      return receiveCorpoExpense(body, sheet, rows, member);
    case 'refinery_status': {
      if (typeof body.id !== 'string' || !['running', 'done'].includes(body.status)) {
        return { ok: false, error: 'Statut de fonderie invalide.' };
      }
      const previous = rows.find((row) => row.table === 'refinery' && row.id === body.id);
      if (!previous) return { ok: true, item: null };
      const data = { ...previous.data, status: body.status };
      writeCorpoRow(sheet, 'refinery', previous.id, data, previous);
      return { ok: true, item: { ...data, id: previous.id } };
    }
    case 'salvage_update':
      return updateCorpoSalvage(body, sheet, rows, member, tokens);
    case 'salvage_close':
      return closeCorpoSalvage(body, sheet, rows, member, tokens);
    case 'list': {
      if (!CORPO_TABLES.has(table)) return { ok: false, error: 'Table inconnue' };
      return { ok: true, items: corpoTableItems(table, rows, tokens, body.expenseLedger === true, book) };
    }
    case 'list_many': {
      if (!Array.isArray(body.tables) || !body.tables.length || body.tables.length > CORPO_TABLES.size ||
          body.tables.some((name) => !CORPO_TABLES.has(name))) return { ok: false, error: 'Tables inconnues' };
      const tables = [...new Set(body.tables)].map((name) => [name, corpoTableItems(name, rows, tokens, body.expenseLedger === true, book)]);
      return { ok: true, tables: Object.fromEntries(tables) };
    }
    case 'upsert':
    case 'del': {
      if (!CORPO_TABLES.has(table)) return { ok: false, error: 'Table inconnue' };
      if (table === 'participants') {
        const previous = rows.find((row) => row.table === table && row.id === body.id);
        const record = action === 'del' ? previous?.data : body.data;
        if (!record && action === 'del') return { ok: true };
        if (!record || body.id !== record.operation_id + '__' + record.member_id) return { ok: false, error: 'Participation invalide.' };
        return changeCorpoParticipation({
          operation_id: record.operation_id, member_id: record.member_id,
          status: action === 'del' ? null : record.status,
        }, sheet, rows, member, tokens);
      }
      if (table === WISHLIST_BP) return writeBlueprintWish(body, sheet, rows, member);
      if (table === COMPONENT_STOCK || (action === 'upsert' && table === 'stock')) {
        return { ok: false, error: 'Action inconnue' };
      }
      const id = body.id ? String(body.id) : 'id_' + Utilities.getUuid();
      if (!/^[a-zA-Z0-9_.-]{1,160}$/.test(id)) return { ok: false, error: 'Identifiant invalide' };
      const previous = rows.find((r) => r.table === table && r.id === id);
      if (table === 'expenses' && id.startsWith(SALVAGE_GAIN_PREFIX)) {
        return { ok: false, error: 'Le gain est lié à une session de salvage clôturée.' };
      }
      if (table === 'salvage') {
        if (action === 'upsert') return updateCorpoSalvage({ ...body, id }, sheet, rows, member, tokens, true);
        if (previous?.data.status === SALVAGE_CLOSED) return salvageClosedError();
      }
      if (action === 'del' && !previous) return { ok: true };
      if (action === 'upsert' && (!body.data || typeof body.data !== 'object' || Array.isArray(body.data))) {
        return { ok: false, error: 'Données invalides' };
      }
      const replayCreation = action === 'upsert' && body.createOnly === true && CREATE_ONLY_TABLES.has(table) && Boolean(previous);
      const next = action === 'del' ? null : { ...previous?.data, ...body.data };
      const canWrite = table === 'stock'
        ? ownsCorpoStock(previous.data, member)
        : canWriteCorpoRow(table, id, member.id, previous?.data, next, rows, replayCreation);
      if (!canWrite) return { ok: false, error: 'Accès refusé' };
      if (replayCreation) {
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
        if (table === 'expenses') data.created_by = member.id;
        writeCorpoRow(sheet, table, id, data, previous);
        return { ok: true, id, item: { ...data, id } };
      } else {
        if (table === 'stock' && previous.data._deposits?.length) {
          writeCorpoRow(sheet, 'stock_receipts', id, { owner_id: member.id, _deposits: previous.data._deposits }, previous);
        } else {
          if (table === 'operations') removeOperationMessages(book, id);
          sheet.deleteRow(previous.row);
        }
      }
      return { ok: true, id };
    }
    default:
      return { ok: false, error: 'Action inconnue' };
  }
}

function messageRows(sheet, columns) {
  const count = sheet ? sheet.getLastRow() - 1 : 0;
  return count > 0 ? sheet.getRange(2, 1, count, columns).getValues() : [];
}

function removeOperationMessages(book, id) {
  const sheet = book.getSheetByName(OPERATION_MESSAGES);
  const keys = messageRows(sheet, 1);
  for (let i = keys.length - 1; i >= 0; i--) {
    if (keys[i][0] === id) sheet.deleteRow(i + 2);
  }
}

function operationDiscussion(body, book, rows, member) {
  const sheet = book.getSheetByName(OPERATION_MESSAGES);
  const operations = new Map(rows.filter(r => r.table === 'operations').map(r => [r.id, r.data]));
  if (body.action === 'message_counts') {
    if (!Array.isArray(body.operations)) return { ok: false, error: 'Opérations invalides.' };
    const counts = new Map(body.operations.filter(id => operations.has(id)).map(id => [id, 0]));
    for (const [id, visible] of messageRows(sheet, 2)) {
      if (visible && counts.has(id)) counts.set(id, counts.get(id) + 1);
    }
    return { ok: true, item: Object.fromEntries(counts) };
  }
  const operation = operations.get(body.operation_id);
  if (!operation) return { ok: false, code: 'operation_missing', error: 'Opération introuvable.' };
  const messages = messageRows(sheet, 4).map(([op, visible, id, json], i) => ({ op, visible, id, json, row: i + 2 }))
    .filter(row => row.op === body.operation_id);
  if (body.action !== 'message_list') {
    const result = writeOperationMessage(body, book, sheet, messages, member, operation);
    if (!result.ok) return result;
  }
  const anchor = body.from && messages.findIndex(row => row.id === body.from);
  const before = Number.isInteger(anchor) && anchor >= 0
    ? messages.slice(0, anchor).filter(row => row.visible).length : null;
  const visible = messages.filter(row => row.visible);
  const start = Math.max(0, before === null ? visible.length - 50 : before - (body.older ? 50 : 0));
  return { ok: true, item: { count: visible.length, older: start > 0,
    messages: visible.slice(start).map(row => JSON.parse(row.json)) } };
}

function writeOperationMessage(body, book, sheet, messages, member, operation) {
  if (typeof body.id !== 'string' || !/^msg_[0-9a-f-]{36}$/.test(body.id)) return { ok: false, error: 'Identifiant invalide.' };
  const sending = body.action === 'message_send';
  const deleting = body.action === 'message_delete';
  const text = typeof body.text === 'string' ? body.text.trim() : '';
  if (!deleting && (!text || [...text].length > 2000)) return { ok: false, code: 'message_text', error: 'Message invalide.' };

  const previous = messages.find(row => row.id === body.id);
  let message;
  if (previous) {
    message = JSON.parse(previous.json);
    if (message.author !== member.id && !(deleting && operation.created_by === member.id)) {
      return { ok: false, error: 'Accès refusé' };
    }
    // A send retry can acknowledge a message that was subsequently edited or removed.
    if (sending || (deleting && !previous.visible)) return { ok: true };
    if (!previous.visible || message.revision !== body.revision) {
      return { ok: false, code: 'message_conflict', error: 'Le message a changé.' };
    }
    message = { ...message, text: deleting ? '' : text, revision: message.revision + 1, updated_at: new Date().toISOString() };
  } else {
    if (!sending) return { ok: false, error: 'Message introuvable.' };
    message = { id: body.id, author: member.id, name: member.display_name, text, created_at: new Date().toISOString(), revision: 1 };
  }

  if (!sheet) {
    sheet = book.insertSheet(OPERATION_MESSAGES);
    sheet.appendRow(['operation_id', 'visible', 'message_id', 'json']);
  }
  const json = JSON.stringify(message);
  const values = [body.operation_id, !deleting, body.id, json];
  if (previous) {
    sheet.getRange(previous.row, 1, 1, 4).setValues([values]);
    Object.assign(previous, { visible: !deleting, json });
  } else {
    sheet.appendRow(values);
    messages.push({ id: body.id, visible: true, json });
  }
  SpreadsheetApp.flush();
  return { ok: true };
}

function createCorpoOperation(body, sheet, rows, member, tokens) {
  const { id, data, invitees } = body;
  if (typeof id !== 'string' || !/^op_[a-zA-Z0-9-]{1,60}$/.test(id)) return { ok: false, error: 'Identifiant invalide.' };
  const existing = rows.find((row) => row.table === 'operations' && row.id === id);
  if (existing) {
    return existing.data.created_by === member.id
      ? { ok: true, id, item: { ...existing.data, id } }
      : { ok: false, error: 'Accès refusé.' };
  }
  if (!data || typeof data.title !== 'string' || !data.title.trim() ||
      typeof data.start_time !== 'string' || !Number.isFinite(Date.parse(data.start_time)) ||
      typeof data.location !== 'string' || typeof data.description !== 'string' || !Array.isArray(invitees)) {
    return { ok: false, error: 'Opération invalide.' };
  }
  const guests = [...new Set(invitees)];
  const directory = new Set(corpoTableItems('members', rows, tokens).map((person) => person.id));
  if (guests.some((target) => target === member.id || !directory.has(target))) return { ok: false, error: 'Invité invalide.' };
  const operation = { title: data.title.trim(), location: data.location, description: data.description,
    start_time: data.start_time, status: 'planned', created_by: member.id, created_at: new Date().toISOString() };
  const values = [['operations', id, JSON.stringify(operation)], ...guests.map((target) =>
    ['participants', id + '__' + target, JSON.stringify({ operation_id: id, member_id: target, status: 'registered', role: '' })])];
  const last = sheet.getLastRow();
  const extra = last + values.length - sheet.getMaxRows();
  if (extra > 0) sheet.insertRowsAfter(sheet.getMaxRows(), extra);
  sheet.getRange(last + 1, 1, values.length, 3).setValues(values);
  return { ok: true, id, item: { ...operation, id } };
}

function changeCorpoParticipation(body, sheet, rows, member, tokens) {
  const { operation_id, member_id, status } = body;
  const id = operation_id + '__' + member_id;
  const op = rows.find((row) => row.table === 'operations' && row.id === operation_id);
  const old = rows.find((row) => row.table === 'participants' && row.id === id);
  const current = old ? (old.data.status ?? 'registered') : null;
  const own = member_id === member.id;
  const denied = { ok: false, error: 'Action de participation refusée.' };
  if (!op) {
    if (own && body.action === 'participation_change' && body.expected != null) {
      return { ok: true, conflict: true, item: null };
    }
    return denied;
  }
  if (old && (old.data.operation_id !== operation_id || old.data.member_id !== member_id)) return denied;
  if (own ? ![null, 'confirmed', 'bench'].includes(status)
          : op.data.created_by !== member.id || ![null, 'registered'].includes(status)) return denied;
  if (current === status) return { ok: true, item: old?.data ?? null };
  if (body.action === 'participation_change' && body.expected !== current) {
    return { ok: true, conflict: true, item: old?.data ?? null };
  }
  if (!own && current !== null && current !== 'registered') return denied;
  if (status === null) {
    sheet.deleteRow(old.row);
    return { ok: true, item: null };
  }
  if (!own && !corpoTableItems('members', rows, tokens).some((person) => person.id === member_id)) return denied;
  const item = { role: '', ...old?.data, operation_id, member_id, status };
  writeCorpoRow(sheet, 'participants', id, item, old);
  return { ok: true, item };
}

function writeBlueprintWish(body, sheet, rows, member) {
  if (body.action === 'del') {
    if (typeof body.id !== 'string' || !/^[a-zA-Z0-9_.-]{1,160}$/.test(body.id)) {
      return { ok: false, error: 'Identifiant invalide' };
    }
    const wish = rows.find((row) => row.table === WISHLIST_BP && row.id === body.id);
    if (!wish) return { ok: true };
    if (wish.data.owner_id !== member.id) return { ok: false, error: 'Accès refusé' };
    sheet.deleteRow(wish.row);
    return { ok: true };
  }

  const { blueprint_uuid, name, category } = body.data || {};
  if (typeof blueprint_uuid !== 'string' ||
      !/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(blueprint_uuid)) {
    return { ok: false, code: 'wishlist_invalid', error: 'Blueprint invalide.' };
  }
  const uuid = blueprint_uuid.toLowerCase();
  let blueprintName;
  let blueprintCategory;
  try {
    blueprintName = cleanText(name, 240, true);
    blueprintCategory = cleanText(category ?? '', 120, false);
  } catch (error) {
    return { ok: false, code: 'wishlist_invalid', error: error.message };
  }
  const existing = rows.find((row) => row.table === WISHLIST_BP &&
    row.data.owner_id === member.id && row.data.blueprint_uuid === uuid);
  if (existing) return { ok: true, item: { ...existing.data, id: existing.id } };

  const id = 'wish_' + Utilities.getUuid();
  const wish = {
    blueprint_uuid: uuid, name: blueprintName, category: blueprintCategory,
    owner_id: member.id, owner_name: member.display_name,
  };
  writeCorpoRow(sheet, WISHLIST_BP, id, wish);
  return { ok: true, item: { ...wish, id } };
}

function salvageStatus(status) {
  return status === 'En cours' ? 'En vol' : status;
}

function salvageItem(id, data) {
  const { tricount_entry, ...session } = data;
  return { ...session, id, revision: expenseDigest(data) };
}

function salvageClosedError() {
  return { ok: false, error: 'Cette session de salvage est clôturée.' };
}

function salvageCrew(data, members) {
  const crew = [];
  for (const handle of Array.isArray(data.crew) ? data.crew : []) {
    if (typeof handle !== 'string' || !handle.trim()) continue;
    const saved = Object.prototype.hasOwnProperty.call(data.crew_ids || {}, handle) &&
      typeof data.crew_ids[handle] === 'string' ? data.crew_ids[handle] : null;
    const member = members.find((candidate) => saved
      ? candidate.id === saved
      : stockKeyPart(candidate.handle) === stockKeyPart(handle));
    const guest = /^[a-zA-Z0-9_.-]{1,64}$/.test(handle.trim()) ? 'guest:' + handle.trim().toLowerCase() : null;
    const id = member?.id || (saved?.startsWith('guest:') ? guest : saved) || guest;
    if (typeof id === 'string') crew.push({ id, handle, member });
  }
  return crew;
}

function updateCorpoSalvage(body, sheet, rows, member, tokens, allowCreate = false) {
  if (typeof body.id !== 'string' || !body.data || typeof body.data !== 'object' || Array.isArray(body.data)) {
    return { ok: false, error: 'Session de salvage invalide.' };
  }
  const previous = rows.find((row) => row.table === 'salvage' && row.id === body.id);
  if (!previous && !allowCreate) return { ok: true, item: null };
  if (previous && allowCreate && body.createOnly === true) {
    return { ok: true, id: previous.id, item: salvageItem(previous.id, previous.data) };
  }
  if (previous?.data.status === SALVAGE_CLOSED) return salvageClosedError();

  const { id, revision, closed_at, closed_by, tricount_entry, ...changes } = body.data;
  const data = { ...previous?.data, ...changes };
  if (previous) data.created_at = previous.data.created_at;
  if (data.status !== undefined && !SALVAGE_OPEN.includes(salvageStatus(data.status))) {
    return { ok: false, error: 'Utilise la confirmation pour clôturer une session de salvage.' };
  }
  const old = previous?.data;
  const members = corpoTableItems('members', rows, tokens);
  const crewIds = (value) => JSON.stringify(Object.entries(value || {}).sort());
  const crewChanged = !old || JSON.stringify(data.crew) !== JSON.stringify(old.crew) ||
    crewIds(data.crew_ids) !== crewIds(old.crew_ids);
  if (old && (crewChanged || salvageStatus(data.status) !== salvageStatus(old.status)) &&
      !salvageCrew(old, members).some((person) => person.member && person.id === member.id)) {
    return { ok: false, error: 'Seul un membre de cet équipage peut modifier sa composition ou son statut.' };
  }
  if (crewChanged && data.crew_ids !== undefined) {
    const directory = new Map(members.map((profile) => [profile.id, profile]));
    const mapping = data.crew_ids;
    if (!Array.isArray(data.crew) || !mapping || typeof mapping !== 'object' || Array.isArray(mapping) ||
        Object.entries(mapping).some(([handle, participant]) => {
          if (!data.crew.includes(handle) || typeof participant !== 'string') return true;
          if (Object.prototype.hasOwnProperty.call(old?.crew_ids || {}, handle) && old.crew_ids[handle] === participant) return false;
          if (participant === 'guest:' + handle.toLowerCase()) return !/^[a-zA-Z0-9_.-]{1,64}$/.test(handle);
          return stockKeyPart(directory.get(participant)?.handle) !== stockKeyPart(handle) || !stockKeyPart(handle);
        })) {
      return { ok: false, error: 'Identifiants d’équipage invalides.' };
    }
  }
  writeCorpoRow(sheet, 'salvage', body.id, data, previous);
  return { ok: true, id: body.id, item: salvageItem(body.id, data) };
}

function closeCorpoSalvage(body, sheet, rows, member, tokens) {
  const previous = rows.find((row) => row.table === 'salvage' && row.id === body.id);
  if (!previous) return { ok: false, error: 'Cette session de salvage n’existe plus.' };
  const data = previous.data;
  const members = corpoTableItems('members', rows, tokens);
  const participants = salvageCrew(data, members);
  const crew = [...new Map(participants.map((person) => [person.id, person])).values()];
  if (!crew.some((person) => person.member && person.id === member.id)) {
    return { ok: false, error: 'Seul un membre de cet équipage peut clôturer la session.' };
  }
  if (data.status === SALVAGE_CLOSED) {
    return data.tricount_entry ? { ok: true, item: salvageItem(previous.id, data) } : salvageClosedError();
  }
  if (!SALVAGE_OPEN.includes(salvageStatus(data.status))) {
    return { ok: false, error: 'Le statut de cette session est invalide.' };
  }
  if (body.revision !== expenseDigest(data)) {
    return { ok: false, error: 'La session a changé. Vérifie la fiche avant de confirmer à nouveau.' };
  }
  const seller = crew.find((person) => person.member && person.id === body.sellerId);
  if (!seller) return { ok: false, error: 'Choisis un vendeur membre de l’équipage.' };
  if (!Array.isArray(data.crew) || participants.length !== data.crew.length) {
    return { ok: false, error: 'Corrige les pseudos d’équipage avant de clôturer.' };
  }
  const cargo = [data.rmc_scu, data.cm_scu, data.price_rmc, data.price_cm, data.costs];
  const yieldPct = new Map([['Construction Rubble', 30], ['Construction Pieces', 20], ['Construction Salvage', 15]])
    .get(data.cm_type === undefined ? 'Construction Rubble' : data.cm_type);
  const amount = Math.round(data.rmc_scu * data.price_rmc +
    Math.round(data.cm_scu * yieldPct) / 100 * data.price_cm - data.costs);
  if (!cargo.every((value) => Number.isFinite(value) && value >= 0) || !Number.isSafeInteger(amount) || amount <= 0) {
    return { ok: false, error: 'Le bénéfice net doit être positif et représentable en aUEC entiers.' };
  }
  const declared = typeof data.created_at === 'string' ? new Date(data.created_at) : new Date(NaN);
  const day = typeof data.created_at === 'string' ? data.created_at.slice(0, 10) : '';
  const calendar = new Date(day + 'T00:00:00Z');
  if (!Number.isFinite(declared.getTime()) || !/^\d{4}-\d{2}-\d{2}(?:$|T)/.test(data.created_at) ||
      !Number.isFinite(calendar.getTime()) || calendar.toISOString().slice(0, 10) !== day) {
    return { ok: false, error: 'La date d’enregistrement de cette session est invalide.' };
  }
  const id = SALVAGE_GAIN_PREFIX + expenseDigest(previous.id);
  if (rows.some((row) => row.table === 'expenses' && row.id === id)) {
    return { ok: false, error: 'L’identifiant Tricount de cette session est déjà utilisé.' };
  }
  const closedAt = new Date().toISOString();
  const closed = {
    ...data, status: SALVAGE_CLOSED, seller: seller.handle, closed_at: closedAt, closed_by: member.id,
    tricount_entry: {
      id,
      label: 'Session salvage du ' + Utilities.formatDate(declared, 'Europe/Paris', 'dd/MM/yyyy'),
      type: 'gain', amount, payer_id: seller.id, created_at: closedAt,
      participant_ids: crew.map((person) => person.id),
      guest_names: Object.fromEntries(crew.filter((person) => person.id.startsWith('guest:')).map((person) => [person.id, person.handle])),
    },
  };
  writeCorpoRow(sheet, 'salvage', previous.id, closed, previous);
  return { ok: true, item: salvageItem(previous.id, closed) };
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

function stockVolumeMilli(qty, unit) {
  if (typeof qty !== 'number' || qty <= 0) return NaN;
  if (unit === 'u') return Number.isSafeInteger(qty) ? qty : NaN;
  if (unit !== 'scu') return NaN;
  const milli = Math.round(qty * 1000);
  return Number.isSafeInteger(milli) && milli / 1000 === qty ? milli : NaN;
}

function stockQuantity(milli, unit) {
  return unit === 'u' ? milli : milli / 1000;
}

// Run these two functions from the Apps Script editor, never from doPost.
const STOCK_MIGRATION_PREVIEW = 'CORPO_STOCK_MIGRATION_PREVIEW';
const STOCK_MIGRATION_OVERRIDES = 'CORPO_STOCK_MIGRATION_OVERRIDES';

function previewStockQuantityMigration() {
  const known = new Set(), pieces = new Set();
  for (let page = 1; ; page++) {
    const url = 'https://api.star-citizen.wiki/api/commodities?page%5Bsize%5D=50&page%5Bnumber%5D=' + page;
    const result = JSON.parse(UrlFetchApp.fetch(url).getContentText());
    if (!Array.isArray(result.data) || !Number.isSafeInteger(result.meta?.last_page)) {
      throw new Error('Le catalogue Wiki des marchandises est incomplet.');
    }
    for (const commodity of result.data) {
      if (typeof commodity.uuid !== 'string' || !commodity.uuid) continue;
      known.add(commodity.uuid);
      const methods = commodity.methods ?? [];
      if (!methods.includes('Ship') && (methods.includes('FPS') || methods.includes('Ground Vehicle'))) {
        pieces.add(commodity.uuid);
      }
    }
    if (page >= result.meta.last_page) break;
  }
  return withStockMigration((_sheet, rows, properties, bookId) => {
    const draft = planStockQuantityMigration(rows, pieces, stockMigrationOverrides(properties));
    const unknown = [...new Set(draft.changes.map(({ data }) => data.commodity_uuid)
      .filter((id) => !known.has(id)))];
    properties.setProperty(STOCK_MIGRATION_PREVIEW, draft.exceptions.length ? '' : JSON.stringify({
      digest: draft.digest, pieces: [...pieces], book: bookId,
    }));
    const report = {
      units: draft.changes.filter(({ data }) => data.unit === 'u').length,
      scu: draft.changes.filter(({ data }) => data.unit === 'scu').length,
      unknown, exceptions: draft.exceptions,
    };
    console.log(JSON.stringify(report));
    return report;
  });
}

function applyStockQuantityMigration() {
  return withStockMigration((sheet, rows, properties, bookId) => {
    if (!rows.some((row) => row.table === 'stock' && Object.hasOwn(row.data, 'scu'))) return 0;
    const preview = JSON.parse(properties.getProperty(STOCK_MIGRATION_PREVIEW) || 'null');
    if (!preview || preview.book !== bookId) {
      throw new Error('Exécute un aperçu sans exception sur ce classeur avant la migration.');
    }
    const draft = planStockQuantityMigration(rows, new Set(preview.pieces), stockMigrationOverrides(properties));
    if (draft.digest !== preview.digest || draft.exceptions.length) {
      throw new Error('Le stock ou les corrections ont changé. Relance l’aperçu.');
    }
    const first = draft.changes[0].row;
    const last = draft.changes[draft.changes.length - 1].row;
    const range = sheet.getRange(first, 1, last - first + 1, 3);
    const values = range.getValues();
    for (const row of draft.changes) {
      values[row.row - first] = [row.table, row.id, JSON.stringify(row.data)];
    }
    range.setValues(values);
    SpreadsheetApp.flush();
    properties.setProperty(STOCK_MIGRATION_PREVIEW, '');
    return draft.changes.length;
  });
}

function withStockMigration(run) {
  const lock = LockService.getScriptLock();
  lock.waitLock(5000);
  try {
    const book = openCorpoSpreadsheet();
    const sheet = ensureCorpoSheet(book);
    return run(sheet, readCorpoRows(sheet), PropertiesService.getScriptProperties(), book.getId());
  } finally {
    lock.releaseLock();
  }
}

function stockMigrationOverrides(properties) {
  const overrides = JSON.parse(properties.getProperty(STOCK_MIGRATION_OVERRIDES) || '{}');
  if (!overrides || typeof overrides !== 'object' || Array.isArray(overrides)) {
    throw new Error('Les corrections de migration doivent être un objet JSON indexé par ID de lot.');
  }
  return overrides;
}

function planStockQuantityMigration(rows, pieces, overrides) {
  const legacy = rows.filter((row) => row.table === 'stock' && Object.hasOwn(row.data, 'scu'));
  const digest = JSON.stringify([legacy, overrides, [...pieces].sort()]);
  const hash = Utilities.computeDigest(Utilities.DigestAlgorithm.SHA_256, digest)
    .map((byte) => (byte & 255).toString(16).padStart(2, '0')).join('');
  const changes = [], exceptions = [];
  for (const row of legacy) {
    const { scu, ...data } = row.data;
    const fallback = { qty: scu, unit: pieces.has(data.commodity_uuid) ? 'u' : 'scu' };
    const corrected = Object.hasOwn(overrides, row.id) ? overrides[row.id] : fallback;
    if ((corrected === fallback && (Object.hasOwn(data, 'qty') || Object.hasOwn(data, 'unit'))) ||
        !Number.isSafeInteger(stockVolumeMilli(corrected?.qty, corrected?.unit))) {
      exceptions.push({ id: row.id, commodity: data.name, qty: scu, unit: fallback.unit });
      continue;
    }
    changes.push({ ...row, data: { ...data, qty: corrected.qty, unit: corrected.unit } });
  }
  return { changes, exceptions, digest: hash };
}

function depositCorpoStockMany(body, sheet, rows, member) {
  if (!Array.isArray(body.deposits) || !body.deposits.length) {
    return { ok: false, error: 'Liste de dépôts invalide.' };
  }
  let nextRow = sheet.getLastRow() + 1;
  try {
    const results = body.deposits.map((deposit) => {
      const request = deposit ?? {};
      const result = depositCorpoStock(request, sheet, rows, member, (id, lot, previous) => {
        if (previous) previous.data = lot;
        else rows.push({ table: 'stock', id, data: lot, row: nextRow++ });
      });
      return { requestId: request.requestId ?? null, ...result };
    });
    return { ok: true, results };
  } finally {
    // Commit completed rows before releasing the lock, even if a later write fails.
    SpreadsheetApp.flush();
  }
}

function depositCorpoStock(body, sheet, rows, member, onWritten) {
  const { requestId, data } = body;
  if (typeof requestId !== 'string' || !/^st_[a-f0-9-]{36}$/.test(requestId)) {
    return { ok: false, error: 'Identifiant de dépôt invalide.' };
  }
  const replay = rows.find((r) => (r.table === 'stock' || r.table === 'stock_receipts') &&
    ownsCorpoStock(r.data, member) && r.data._deposits?.includes(requestId));
  if (replay) return replay.table === 'stock'
    ? { ok: true, item: publicStockLot(replay.id, replay.data) }
    : { ok: true, item: null, removedId: replay.id };

  const { commodity_uuid, name, location, quality = null, qty, unit, note = '' } = data || {};
  const milli = stockVolumeMilli(qty, unit);
  if (typeof commodity_uuid !== 'string' || !commodity_uuid.trim() || typeof name !== 'string' || !name.trim() ||
      typeof location !== 'string' || !location.trim() || typeof note !== 'string' ||
      (quality !== null && (!Number.isFinite(quality) || quality < 0)) ||
      !Number.isSafeInteger(milli) || milli <= 0) {
    return { ok: false, error: 'Dépôt invalide. Vérifie la quantité, le lieu et la marchandise.' };
  }
  const key = stockMergeKey({ commodity_uuid, location, quality, unit });
  const previous = rows.find((r) => r.table === 'stock' && ownsCorpoStock(r.data, member) &&
    stockMergeKey(r.data) === key);
  const total = (previous ? stockVolumeMilli(previous.data.qty, unit) : 0) + milli;
  const combined = stockQuantity(total, unit);
  if (!Number.isSafeInteger(total) || stockVolumeMilli(combined, unit) !== total) {
    return { ok: false, error: 'Quantité de stock trop élevée.' };
  }
  const now = new Date().toISOString();
  const id = previous?.id ?? 'id_' + Utilities.getUuid();
  const lot = {
    owner_id: member.id, owner: member.handle, commodity_uuid, name: name.trim(),
    location: previous?.data.location ?? location.trim(), quality, qty: combined, unit,
    deposited_at: now, created_at: previous?.data.created_at ?? now,
    note: note.trim() || previous?.data.note || '',
    _deposits: [...(previous?.data._deposits ?? []), requestId],
  };
  // The receipt and quantity are committed together in one row write.
  writeCorpoRow(sheet, 'stock', id, lot, previous);
  if (onWritten) onWritten(id, lot, previous);
  return { ok: true, item: publicStockLot(id, lot) };
}

function editCorpoStock(body, sheet, rows, member) {
  if (typeof body.id !== 'string' || !body.id || typeof body.expectedDeposit !== 'string') {
    return { ok: false, error: 'Modification de stock invalide.' };
  }
  const previous = rows.find((row) => row.table === 'stock' && row.id === body.id);
  if (!previous) return { ok: true, item: { rows: [], removed: [body.id] } };
  if (!ownsCorpoStock(previous.data, member)) return { ok: false, error: 'Accès refusé' };
  const { commodity_uuid, name, location, quality = null, qty, unit, note = '' } = body.data || {};
  const milli = stockVolumeMilli(qty, unit);
  if (typeof commodity_uuid !== 'string' || !commodity_uuid.trim() || typeof name !== 'string' || !name.trim() ||
      typeof location !== 'string' || !location.trim() || typeof note !== 'string' ||
      (quality !== null && (!Number.isFinite(quality) || quality < 0)) ||
      !Number.isSafeInteger(milli) || milli <= 0) {
    return { ok: false, error: 'Modification de stock invalide.' };
  }
  const edited = { commodity_uuid, name: name.trim(), location: location.trim(), quality, qty, unit, note: note.trim() };
  if (body.expectedDeposit !== (previous.data.deposited_at ?? '')) {
    if (Object.keys(edited).every((key) => (previous.data[key] ?? null) === edited[key])) {
      return { ok: true, item: { rows: [publicStockLot(previous.id, previous.data)], removed: [] } };
    }
    return { ok: false, code: 'stock_changed', error: 'Le lot a changé. Actualise le stock avant de le modifier.' };
  }
  return mergeCorpoStock(sheet, rows, member, [{ ...previous, data: { ...previous.data, ...edited } }], []);
}

function moveCorpoStock(body, sheet, rows, member) {
  if (typeof body.location !== 'string' || !body.location.trim() ||
      !Array.isArray(body.ids) || !body.ids.length || body.ids.some((id) => typeof id !== 'string' || !id)) {
    return { ok: false, error: 'Relocalisation invalide.' };
  }
  const ids = new Set(body.ids);
  const moved = rows.filter((row) => row.table === 'stock' && ids.has(row.id));
  if (moved.some((row) => !ownsCorpoStock(row.data, member))) return { ok: false, error: 'Accès refusé' };
  const location = body.location.trim();
  const changed = moved.filter((row) => stockKeyPart(row.data.location) !== stockKeyPart(location))
    .map((row) => ({ ...row, data: { ...row.data, location } }));
  const found = new Set(moved.map((row) => row.id));
  return mergeCorpoStock(sheet, rows, member, changed, [...ids].filter((id) => !found.has(id)));
}

function stockMergeKey(lot) {
  return JSON.stringify([lot.commodity_uuid, stockKeyPart(lot.location), lot.quality ?? null, lot.unit]);
}

function mergeCorpoStock(sheet, rows, member, changed, removed) {
  const changedIds = new Set(changed.map((row) => row.id));
  const groups = new Map();
  for (const row of changed) {
    const key = stockMergeKey(row.data);
    if (!groups.has(key)) groups.set(key, { stationary: [], moved: [] });
    groups.get(key).moved.push(row);
  }
  for (const row of rows) {
    if (row.table !== 'stock' || changedIds.has(row.id) || !ownsCorpoStock(row.data, member)) continue;
    groups.get(stockMergeKey(row.data))?.stationary.push(row);
  }
  const updates = new Map();
  const saved = [];
  const now = new Date().toISOString();
  for (const { stationary, moved } of groups.values()) {
    const [target, ...sources] = [...stationary, ...moved];
    const group = [target, ...sources];
    const unit = target.data.unit;
    const total = group.reduce((sum, row) => sum + stockVolumeMilli(row.data.qty, unit), 0);
    const qty = stockQuantity(total, unit);
    if (!Number.isSafeInteger(total) || stockVolumeMilli(qty, unit) !== total) {
      return { ok: false, error: 'Quantité de stock invalide.' };
    }
    const deposits = new Set(group.flatMap((row) => row.data._deposits ?? []));
    const lot = {
      ...target.data, owner: member.handle, owner_id: member.id, qty, deposited_at: now,
      note: moved.slice().reverse().find((row) => row.data.note)?.data.note || target.data.note || '',
      _deposits: [...deposits],
    };
    updates.set(target.row, ['stock', target.id, JSON.stringify(lot)]);
    saved.push(publicStockLot(target.id, lot));
    for (const source of sources) {
      updates.set(source.row, ['', '', '']);
      removed.push(source.id);
    }
  }
  if (updates.size) {
    // Commit both sides of each merge together so an interrupted request cannot duplicate SCU.
    const positions = [...updates.keys()].sort((a, b) => a - b);
    const first = positions[0];
    const range = sheet.getRange(first, 1, positions[positions.length - 1] - first + 1, 3);
    const values = range.getValues();
    for (const [position, cells] of updates) values[position - first] = cells;
    range.setValues(values);
  }
  return { ok: true, item: { rows: saved, removed } };
}

function componentStockFields(data) {
  if (!data || typeof data !== 'object' || Array.isArray(data)) return null;
  const { item_uuid, name, classification = null, size = null, grade = null, class: itemClass = null, location } = data;
  const text = (value) => typeof value === 'string' && value.trim().length > 0;
  if (typeof item_uuid !== 'string' || !/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(item_uuid) ||
      !text(name) || !text(location) || (size !== null && (!Number.isSafeInteger(size) || size < 0 || size > 0xffffffff)) ||
      [classification, grade, itemClass].some((value) => value !== null && !text(value))) return null;
  return {
    item_uuid, name: name.trim(), classification: classification?.trim() ?? null, size,
    grade: grade?.trim() ?? null, class: itemClass?.trim() ?? null, location: location.trim(),
  };
}

function depositComponentStock({ deposits }, sheet, rows, member) {
  if (!Array.isArray(deposits) || !deposits.length) return { ok: false, error: 'Liste de dépôts invalide.' };
  const existing = new Map(rows.filter((row) => row.table === COMPONENT_STOCK).map((row) => [row.id, row.data]));
  try {
    const results = deposits.map((deposit) => {
      const { id, data } = deposit ?? {};
      if (typeof id !== 'string' || !/^cmp_[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(id)) {
        return { id: id ?? null, ok: false, error: 'Identifiant de dépôt invalide.' };
      }
      const previous = existing.get(id);
      if (previous) {
        if (previous.owner_id !== member.id) return { id, ok: false, error: 'Accès refusé.' };
        return previous.deleted
          ? { id, ok: true, item: null, removedId: id }
          : { id, ok: true, item: { ...previous, id } };
      }
      const fields = componentStockFields(data);
      if (!fields) return { id, ok: false, error: 'Vérifie le composant et le lieu de stockage.' };
      const item = { ...fields, owner_id: member.id, owner: member.handle, revision: 1 };
      writeCorpoRow(sheet, COMPONENT_STOCK, id, item);
      existing.set(id, item);
      return { id, ok: true, item: { ...item, id } };
    });
    return { ok: true, results };
  } finally {
    // Keep completed rows available to retries even when a later row fails.
    SpreadsheetApp.flush();
  }
}

function changeComponentStock({ action, id, expectedRevision, data }, sheet, rows, member) {
  const row = rows.find((row) => row.table === COMPONENT_STOCK && row.id === id);
  if (!row || row.data.owner_id !== member.id) return { ok: false, error: 'Accès refusé' };
  const deleting = action === 'component_stock_delete';
  if (deleting && row.data.deleted) return { ok: true, removedId: id };
  if (row.data.deleted || row.data.revision !== expectedRevision) {
    return { ok: false, code: 'component_stock_changed', error: 'Le composant a changé.' };
  }
  if (deleting) {
    // Retain the deposit ID so an earlier retry cannot restore a deleted component.
    writeCorpoRow(sheet, COMPONENT_STOCK, id, { owner_id: member.id, deleted: true }, row);
    return { ok: true, removedId: id };
  }
  const fields = componentStockFields(data);
  if (!fields) return { ok: false, code: 'component_stock_invalid', error: 'Composant ou lieu invalide.' };
  const item = { ...fields, owner_id: member.id, owner: member.handle, revision: row.data.revision + 1 };
  writeCorpoRow(sheet, COMPONENT_STOCK, id, item, row);
  return { ok: true, item: { ...item, id } };
}

function corpoTableItems(table, rows, tokens, expenseLedger, book) {
  if (table === 'stock') return rows.filter((r) => r.table === table).map((r) => publicStockLot(r.id, r.data));
  if (table === COMPONENT_STOCK) return rows.filter((r) => r.table === table && !r.data.deleted).map((r) => ({ ...r.data, id: r.id }));
  if (table === 'salvage') return rows.filter((r) => r.table === table).map((r) => salvageItem(r.id, r.data));
  if (table === 'expenses') {
    const ledger = corpoExpenseLedger(rows);
    return expenseLedger ? ledger : ledger.entries;
  }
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
  const index = readMemberPresences(book);
  return [...items.values()].map(profile => {
    const saved = memberPresence(index, profile);
    if (saved) {
      const { shard, location, presence_at } = saved.item;
      return { ...profile, shard, location, presence_at };
    }
    return profile;
  });
}

const MEMBER_PRESENCE_SHEET = 'membre';

function ensureMemberPresenceSheet(book) {
  const sheet = book.getSheetByName(MEMBER_PRESENCE_SHEET) || book.insertSheet(MEMBER_PRESENCE_SHEET);
  if (!sheet.getLastRow()) sheet.appendRow(['member_id', 'handle', 'shard', 'location', 'updated_at']);
  return sheet;
}

function presenceHandle(handle) {
  return 'handle:' + String(handle).normalize('NFC').trim().toLowerCase();
}

function memberPresence(index, member) {
  return index.get(member.id) || index.get(presenceHandle(member.handle));
}

function readMemberPresences(book) {
  const index = new Map();
  const sheet = book?.getSheetByName(MEMBER_PRESENCE_SHEET);
  const count = sheet ? sheet.getLastRow() - 1 : 0;
  if (count > 0) sheet.getRange(2, 1, count, 5).getValues().forEach(([id, handle, shard, location, date], i) => {
    const presence_at = date instanceof Date ? date.toISOString() : String(date);
    const entry = { row: i + 2, item: { id, handle, shard: String(shard), location: String(location), presence_at } };
    index.set(id, entry);
    index.set(presenceHandle(handle), entry);
  });
  return index;
}

function writeMemberPresence(book, member, body) {
  const { shard = '', location = '' } = body;
  if (typeof shard !== 'string' || !/^[A-Za-z0-9._-]{0,80}$/.test(shard.trim()))
    return { ok: false, error: 'Shard invalide.' };
  if (typeof location !== 'string' || location.trim().length > 140 || /[\x00-\x1f\x7f]/.test(location))
    return { ok: false, error: 'Position invalide.' };
  if (!shard.trim() && !location.trim()) return { ok: false, error: 'Présence vide.' };
  const time = body.presence_at === undefined ? Date.now() :
    typeof body.presence_at === 'string' ? Date.parse(body.presence_at) : NaN;
  if (!Number.isFinite(time)) return { ok: false, error: 'Date invalide.' };
  const ms = Math.min(time, Date.now());
  const saved = memberPresence(readMemberPresences(book), member);
  if (saved && Date.parse(saved.item.presence_at) > ms) return { ok: true, item: saved.item };
  const item = {
    id: member.id, handle: member.handle,
    shard: shard.trim() || saved?.item.shard || '',
    location: location.trim() || saved?.item.location || '',
    presence_at: new Date(ms).toISOString(),
  };
  const sheet = ensureMemberPresenceSheet(book);
  const values = Object.values(item).map(value => value.startsWith('=') ? "'" + value : value);
  if (saved) sheet.getRange(saved.row, 1, 1, 5).setValues([values]);
  else sheet.appendRow(values);
  return { ok: true, item };
}

function expenseDigest(data) {
  return Utilities.computeDigest(Utilities.DigestAlgorithm.SHA_256, JSON.stringify(data), Utilities.Charset.UTF_8)
    .map((byte) => (byte & 255).toString(16).padStart(2, '0')).join('');
}

function corpoExpenseLedger(rows) {
  const entries = [];
  const receipts = [];
  for (const row of rows) {
    if (row.table === 'expenses') entries.push({ ...row.data, id: row.id });
    if (row.table === 'salvage' && row.data.status === SALVAGE_CLOSED && row.data.tricount_entry) {
      entries.push(row.data.tricount_entry);
    }
    if (row.table === EXPENSE_RECEIPTS) receipts.push({ ...row.data, id: row.id });
  }
  return { entries, receipts, revision: expenseDigest([entries, receipts]) };
}

// Keep cumulative aUEC amounts exact even above Number.MAX_SAFE_INTEGER.
// Each pair stores units of 2^32 and a remainder in the range [0, 2^32).
const EXPENSE_AMOUNT_BASE = 0x100000000;

function expenseAmountParts(units, remainder) {
  const carry = Math.floor(remainder / EXPENSE_AMOUNT_BASE);
  return [units + carry, remainder - carry * EXPENSE_AMOUNT_BASE];
}

function compareExpenseAmounts(a, b) {
  return a[0] - b[0] || a[1] - b[1];
}

function subtractExpenseAmounts(a, b) {
  return expenseAmountParts(a[0] - b[0], a[1] - b[1]);
}

function corpoExpenseBalances({ entries, receipts }) {
  const balances = new Map();
  const add = (id, amount) => {
    const [units, remainder] = balances.get(id) ?? [0, 0];
    const [addedUnits, addedRemainder] = expenseAmountParts(0, amount);
    balances.set(id, expenseAmountParts(units + addedUnits, remainder + addedRemainder));
  };
  for (const entry of entries) {
    const participants = entry.participant_ids;
    if (!Array.isArray(participants) || !participants.length || !Number.isFinite(entry.amount)) continue;
    const amount = Math.max(0, Math.min(Number.MAX_SAFE_INTEGER, Math.round(entry.amount)));
    const sign = entry.type === 'gain' ? -1 : 1;
    const base = Math.floor(amount / participants.length);
    const remainder = amount % participants.length;
    add(entry.payer_id, sign * amount);
    participants.forEach((id, index) => add(id, -sign * (base + (index < remainder ? 1 : 0))));
  }
  for (const receipt of receipts) {
    add(receipt.from_id, receipt.amount);
    add(receipt.to_id, -receipt.amount);
  }
  return balances;
}

function isSuggestedCorpoSettlement(balances, fromId, toId, amount) {
  const zero = [0, 0];
  const limit = expenseAmountParts(0, Number.MAX_SAFE_INTEGER);
  const requested = expenseAmountParts(0, amount);
  const debtors = [];
  const creditors = [];
  for (const [id, net] of balances) {
    const sign = compareExpenseAmounts(net, zero);
    if (sign < 0) debtors.push([id, subtractExpenseAmounts(zero, net)]);
    if (sign > 0) creditors.push([id, net]);
  }
  const compare = ([a, x], [b, y]) => compareExpenseAmounts(y, x) || (a < b ? -1 : Number(a > b));
  debtors.sort(compare);
  creditors.sort(compare);
  for (let i = 0, j = 0; i < debtors.length && j < creditors.length;) {
    const [from, debt] = debtors[i];
    const [to, credit] = creditors[j];
    const total = compareExpenseAmounts(debt, credit) < 0 ? debt : credit;
    const suggested = compareExpenseAmounts(total, limit) < 0 ? total : limit;
    if (from === fromId && to === toId && compareExpenseAmounts(requested, suggested) === 0) return true;
    debtors[i][1] = subtractExpenseAmounts(debt, total);
    creditors[j][1] = subtractExpenseAmounts(credit, total);
    if (compareExpenseAmounts(debtors[i][1], zero) === 0) i++;
    if (compareExpenseAmounts(creditors[j][1], zero) === 0) j++;
  }
  return false;
}

function receiveCorpoExpense(body, sheet, rows, member) {
  const { from_id, to_id, amount, revision } = body;
  if (typeof from_id !== 'string' || !from_id || from_id.length > 160 ||
      typeof to_id !== 'string' || !to_id || to_id.length > 160 || from_id === to_id ||
      !Number.isSafeInteger(amount) || amount <= 0 || typeof revision !== 'string' || !/^[a-f0-9]{64}$/.test(revision)) {
    return { ok: false, error: 'Règlement invalide.' };
  }
  const canConfirm = to_id.startsWith('guest:')
    ? from_id === member.id || from_id.startsWith('guest:')
    : to_id === member.id;
  if (!canConfirm) {
    return { ok: false, code: 'expense_recipient', error: 'Ce membre ne peut pas valider ce règlement.' };
  }
  const id = 'receipt_' + expenseDigest([revision, from_id, to_id, amount]);
  const previous = rows.find((row) => row.table === EXPENSE_RECEIPTS && row.id === id);
  if (previous) return { ok: true, item: { ...previous.data, id } };
  const ledger = corpoExpenseLedger(rows);
  const changed = { ok: false, code: 'expense_changed', error: 'Les soldes ont changé. Vérifie les règlements actualisés.' };
  if (ledger.revision !== revision) return changed;

  if (!isSuggestedCorpoSettlement(corpoExpenseBalances(ledger), from_id, to_id, amount)) return changed;
  const receipt = { from_id, to_id, amount, created_at: new Date().toISOString() };
  writeCorpoRow(sheet, EXPENSE_RECEIPTS, id, receipt);
  return { ok: true, item: { ...receipt, id } };
}

function canWriteCorpoRow(table, id, memberId, previous, next, rows, replayCreation) {
  switch (table) {
    case 'members':
      return id === memberId && Boolean(next);
    case 'ships':
      return (!previous || previous.owner_id === memberId) && (!next || next.owner_id === memberId);
    case 'operations':
      return (!previous || previous.created_by === memberId) && (!next || next.created_by === memberId);
    case 'expenses':
      // A create-only retry can return an old row without assigning it a declarant.
      return !previous || previous.created_by === memberId || (replayCreation && !previous.created_by);
    default:
      return true;
  }
}

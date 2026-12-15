import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createContext, runInContext } from 'node:vm';

const legacyToken = 'a'.repeat(32);
const secondToken = 'b'.repeat(32);
const rotatedToken = 'c'.repeat(32);

function deployment(initialRows = []) {
  const headers = ['Catégorie', 'Recette', 'Nombre de détenteurs', 'Détenteurs'];
  const cells = [
    ['table', 'id', 'json'],
    ['users', 'u_aurore', JSON.stringify({ username: 'Aurore', passwordHash: 'unused', role: 'admin' })],
    ['ships', 'ship_aurora', JSON.stringify({ owner_id: 'u_aurore', model: 'Aurora' })],
    ...initialRows,
  ];
  let catalogRows = [];
  let catalogWrites = 0;
  let locked = false;
  let corpoReads = 0;
  let corpoWrites = 0;
  let lockAttempts = 0;
  let failAtWrite = -1;
  const checkWrite = () => {
    if (corpoWrites === failAtWrite) throw new Error('Simulated spreadsheet write failure');
  };
  const sheetReads = [];
  let messageSheet, presenceSheet;
  const presence = [];
  const messageCells = [];
  const menu = [];
  const catalog = {
    getLastRow: () => 4 + catalogRows.length,
    getMaxRows: () => 20,
    autoResizeRows() {},
    getRange(row, column) {
      return {
        getValues: () => row === 4 ? [headers] : catalogRows,
        setValues(values) {
          assert.equal(locked, true);
          if (row === 5 && column === 1) {
            catalogRows = values;
            catalogWrites++;
          }
          return this;
        },
        setVerticalAlignment() { return this; }, setFontColor() { return this; },
        setFontWeight() {}, setHorizontalAlignment() {}, setWrapStrategy() {}, setBackgrounds() {},
      };
    },
  };
  const corpo = {
    getLastRow: () => cells.length,
    getMaxRows: () => 1000,
    getDataRange: () => ({ getValues: () => { corpoReads++; return cells; } }),
    appendRow(row) { assert.equal(locked, true); checkWrite(); cells.push(row); corpoWrites++; },
    deleteRow(row) { assert.equal(locked, true); cells.splice(row - 1, 1); },
    getRange(row, _column, count) {
      return {
        getValues: () => cells.slice(row - 1, row - 1 + count).map((values) => values.slice()),
        setValues(values) {
          assert.equal(locked, true);
          checkWrite();
          cells.splice(row - 1, count, ...values);
          corpoWrites++;
        },
        clearContent() { cells.splice(row - 1, count); },
      };
    },
  };
  const settings = new Map([
    ['ORGABLUEPRINT_SPREADSHEET_ID', 'test-sheet'],
    ['ORGABLUEPRINT_MEMBERS', JSON.stringify({ [legacyToken]: 'Aurore', [secondToken]: 'Boreal' })],
  ]);
  const context = createContext({
    BigInt: undefined,
    ContentService: { createTextOutput: (text) => ({ setMimeType: () => JSON.parse(text) }), MimeType: { JSON: 'json' } },
    PropertiesService: { getScriptProperties: () => ({
      getProperty: (key) => settings.get(key),
      setProperty(key, value) { assert.equal(locked, true); settings.set(key, value); },
    }) },
    SpreadsheetApp: {
      WrapStrategy: { CLIP: 'clip' },
      getUi: () => ({
        createMenu(name) {
          menu.push(name);
          return {
            addItem(_label, handler) { menu.push(handler); return this; },
            addSeparator() { return this; },
            addToUi() {},
          };
        },
      }),
      openById(id) {
        assert.equal(id, 'test-sheet');
        return {
          getId: () => id,
          getSheetByName(name) {
            sheetReads.push(name);
            return { Blueprints: catalog, corpo, membre: presenceSheet, operation_messages: messageSheet }[name];
          },
          insertSheet(name) {
            assert.equal(locked, true);
            if (name === 'membre') {
              assert.equal(presenceSheet, undefined);
              return presenceSheet = {
                getLastRow: () => presence.length,
                appendRow: row => presence.push(row),
                getRange: (row, col, count) => ({
                  getValues: () => presence.slice(row - 1, row - 1 + count),
                  setValues: ([values]) => { assert.ok(locked); presence[row - 1] = values; },
                }),
              };
            }
            assert.equal(name, 'operation_messages');
            assert.equal(messageSheet, undefined);
            messageSheet = {
              getLastRow: () => messageCells.length,
              appendRow(row) { assert.ok(locked); messageCells.push(row); },
              deleteRow(row) { assert.ok(locked); messageCells.splice(row - 1, 1); },
              getRange(row, column, count, width) {
                assert.equal(column, 1);
                return {
                  getValues: () => messageCells.slice(row - 1, row - 1 + count).map(cells => cells.slice(0, width)),
                  setValues(values) { assert.ok(locked); messageCells.splice(row - 1, count, ...values); },
                };
              },
            };
            return messageSheet;
          },
          toast() {},
        };
      },
      flush() { assert.equal(locked, true); },
    },
    LockService: {
      getScriptLock: () => ({
        tryLock() { assert.equal(locked, false); lockAttempts++; locked = true; return true; },
        waitLock() { assert.equal(locked, false); locked = true; },
        releaseLock() { assert.equal(locked, true); locked = false; },
      }),
    },
    Utilities: {
      DigestAlgorithm: { SHA_256: 'sha256' },
      Charset: { UTF_8: 'utf8' },
      computeDigest: (algorithm, value) => [...createHash(algorithm).update(value).digest()],
      getUuid: randomUUID,
      formatDate(date, timeZone, format) {
        assert.equal(format, 'dd/MM/yyyy');
        return new Intl.DateTimeFormat('en-GB', { timeZone, day: '2-digit', month: '2-digit', year: 'numeric' }).format(date);
      },
    },
  });
  for (const name of ['Code.gs', 'BlueprintCatalog.gs', 'CorpoConfig.gs']) {
    runInContext(readFileSync(new URL(name, import.meta.url), 'utf8'), context, { filename: name });
  }
  return {
    presence, post: (body) => context.doPost({ postData: { contents: JSON.stringify(body) } }),
    writes: () => catalogWrites,
    corpoReads: () => corpoReads,
    corpoWrites: () => corpoWrites,
    lockAttempts: () => lockAttempts,
    failAtWrite: (count) => { failAtWrite = count; },
    setTokens: (tokens) => settings.set('ORGABLUEPRINT_MEMBERS', JSON.stringify(tokens)),
    storedTokens: () => JSON.parse(settings.get('ORGABLUEPRINT_MEMBERS')),
    migrateTokens: () => context.migrateMemberTokensToHashes(),
    previewStock(commodities) {
      context.UrlFetchApp = { fetch: () => ({
        getContentText: () => JSON.stringify({ data: commodities, meta: { last_page: 1 } }),
      }) };
      return JSON.parse(JSON.stringify(context.previewStockQuantityMigration()));
    },
    stockOverrides: (overrides) => settings.set('CORPO_STOCK_MIGRATION_OVERRIDES', JSON.stringify(overrides)),
    applyStockMigration: () => context.applyStockQuantityMigration(),
    catalogAdministration() {
      context.onOpen();
      context.setupBlueprintCatalog();
      context.verifyBlueprintImportSetup();
      return { menu, sheetReads };
    },
    normalizeRecipes: (rows, wikiBlueprints) => {
      context.UrlFetchApp = { fetch: () => ({
        getContentText: () => JSON.stringify({ data: wikiBlueprints, links: { next: null } }),
      }) };
      return JSON.parse(JSON.stringify(context.normalizeRecipeRows(rows, context.fetchBlueprintReference())));
    },
  };
}

test('Corpo Manager imports authenticated inventories once and shares the catalog across sessions', () => {
  const { post, writes } = deployment();
  const payload = { version: 2, blueprints: [{ name: 'Surveyor', category: 'Radar' }], player: 'Ignored' };
  const request = { action: 'blueprints_import', ...payload };
  assert.equal(post({ ...payload, token: legacyToken }).error, 'Action inconnue');
  assert.equal(post({ ...request, token: 'z'.repeat(32) }).code, 'invalid_token');
  assert.equal(post({ ...request, token: legacyToken, version: 1 }).ok, false);
  assert.equal(post({ ...request, token: legacyToken, blueprints: [] }).ok, false);
  assert.equal(post({ ...request, token: legacyToken, blueprints: Array(3000).fill(payload.blueprints[0]) }).ok, false);
  assert.equal(writes(), 0);
  assert.deepEqual(post({ ...request, token: legacyToken }), { ok: true, added: 1, existing: 0, player: 'Aurore', wishlist_removed: 0 });
  assert.equal(post({ ...request, token: legacyToken }).added, 0);
  assert.equal(writes(), 1);
  assert.equal(post({ action: 'blueprints_list', token: legacyToken }).ok, true);
  assert.deepEqual(post({ action: 'blueprints_list', token: secondToken }).blueprints,
    [{ name: 'Surveyor', category: 'Radar', count: 1, holders: 'Aurore' }]);
  assert.equal(post({ ...request, token: secondToken }).player, 'Boreal');
  assert.equal(post({ ...request, token: secondToken }).added, 0);
  assert.equal(post({ action: 'blueprints_list', token: secondToken }).blueprints[0].count, 2);
  assert.equal(writes(), 2);
});

test('catalog administration only opens the sheet used by Corpo Manager', () => {
  const { catalogAdministration } = deployment();
  const result = catalogAdministration();
  assert.deepEqual(result.menu, [
    'Corpo Manager', 'repairCatalogHolders', 'normalizeCatalogRecipeNames', 'setupBlueprintCatalog',
  ]);
  assert.deepEqual(result.sheetReads, ['Blueprints', 'Blueprints']);
});

test('blueprint wishes are shared, deduplicated and deletable only by the authenticated owner', () => {
  const { post, corpoWrites } = deployment();
  const uuid = '47f1994d-373b-4ade-b03e-c62f1eaa3538';
  const wish = {
    action: 'upsert', table: 'wishlist_bp', id: 'forged_id', token: legacyToken,
    data: { blueprint_uuid: uuid.toUpperCase(), name: ' Surveyor ', category: 'Radar', owner_id: 'forged', owner_name: 'Forged' },
  };
  assert.equal(post({ ...wish, token: 'z'.repeat(32) }).code, 'invalid_token');
  assert.equal(post({ ...wish, data: { ...wish.data, blueprint_uuid: 'not-a-uuid' } }).code, 'wishlist_invalid');
  assert.equal(post({ ...wish, data: { ...wish.data, name: ' ' } }).code, 'wishlist_invalid');
  const first = post(wish).item;
  assert.deepEqual(first, {
    id: first.id, blueprint_uuid: uuid, name: 'Surveyor', category: 'Radar', owner_id: 'u_aurore', owner_name: 'Aurore',
  });
  assert.notEqual(first.id, wish.id);
  assert.deepEqual(post({ ...wish, data: { ...wish.data, name: 'Autre nom' } }).item, first);
  assert.equal(corpoWrites(), 1);

  const second = post({ ...wish, token: secondToken }).item;
  assert.notEqual(second.id, first.id);
  assert.notEqual(second.owner_id, first.owner_id);
  assert.equal(second.owner_name, 'Boreal');
  const list = { action: 'list', table: 'wishlist_bp', token: secondToken };
  assert.deepEqual(post(list).items, [first, second]);

  const remove = { action: 'del', table: 'wishlist_bp', id: first.id, token: legacyToken };
  assert.equal(post({ ...remove, token: secondToken, data: { owner_id: first.owner_id } }).error, 'Accès refusé');
  assert.equal(post(remove).ok, true);
  assert.equal(post(remove).ok, true);
  assert.deepEqual(post(list).items, [second]);
  const recreated = post(wish).item;
  assert.notEqual(recreated.id, first.id);
  assert.equal(post(remove).ok, true);
  assert.deepEqual(post(list).items, [second, recreated]);
});

test('importing blueprints removes only the importing member’s corresponding wishes', () => {
  const { post } = deployment();
  const wish = (name, uuid, token = legacyToken) => post({
    action: 'upsert', table: 'wishlist_bp', token, data: { name, blueprint_uuid: uuid },
  }).item;
  const uuid = '47f1994d-373b-4ade-b03e-c62f1eaa3538';
  const otherUuid = '47f1994d-373b-4ade-b03e-c62f1eaa3539';
  const request = {
    action: 'blueprints_import', token: legacyToken, version: 2,
    blueprints: [{ name: 'Surveyor', category: 'Radar' }, { name: 'LumaCore' }],
  };
  const first = wish('SURVEYOR [BP]', uuid);
  const otherMember = wish('Surveyor', uuid, secondToken);
  const second = wish('LumaCore', otherUuid);
  const kept = wish('Colossus', '47f1994d-373b-4ade-b03e-c62f1eaa353a');
  const list = () => post({ action: 'list', table: 'wishlist_bp', token: legacyToken }).items;
  assert.equal(post({ ...request, version: 1 }).ok, false);
  assert.deepEqual(list(), [first, otherMember, second, kept]);
  assert.equal(post(request).wishlist_removed, 2);
  assert.deepEqual(list(), [otherMember, kept]);
  assert.equal(post(request).wishlist_removed, 0);
  wish('Surveyor', uuid);
  const retried = post(request);
  assert.equal(retried.added, 0);
  assert.equal(retried.wishlist_removed, 1);
  assert.deepEqual(list(), [otherMember, kept]);
});

test('batched reads read the sheet once and retrying a fleet write keeps one row', () => {
  const { post, corpoReads } = deployment();
  const before = corpoReads();
  const result = post({ action: 'list_many', token: legacyToken, tables: ['members', 'ships', 'operations', 'participants'] });
  assert.equal(corpoReads() - before, 1);
  assert.deepEqual(Object.keys(result.tables), ['members', 'ships', 'operations', 'participants']);
  assert.equal(result.tables.ships[0].owner_id, 'u_aurore');
  assert.equal(post({ action: 'list_many', token: legacyToken, tables: ['ships', 'users'] }).ok, false);
  const request = { action: 'upsert', token: legacyToken, table: 'ships', id: 'sh_retry', createOnly: true,
    data: { owner_id: 'u_aurore', model: 'Nomad', category: 'Transporteur', capacity_scu: 24 } };
  assert.deepEqual(post(request).item, { ...request.data, id: request.id });
  assert.equal(post({ ...request, data: { ...request.data, model: 'Changed' } }).item.model, 'Nomad');
  assert.equal(post({ ...request, token: secondToken, createOnly: false, data: { pledge: true } }).ok, false);
  assert.deepEqual(post({ ...request, createOnly: false, data: { pledge: true } }).item,
    { ...request.data, id: request.id, pledge: true });
  assert.equal(post({ action: 'list', token: legacyToken, table: 'ships' }).items.filter((row) => row.id === request.id).length, 1);
});

test('timing diagnostics are opt-in and add no sheet reads', () => {
  const { post, corpoReads } = deployment();
  const payload = { action: 'list_many', token: legacyToken, tables: ['ships', 'members'] };
  const baseline = post(payload);
  assert.equal(baseline.metrics, undefined);
  const reads = corpoReads();
  const timed = post({ ...payload, metrics: true });
  assert.equal(corpoReads() - reads, 1);
  assert.deepEqual(timed.tables, baseline.tables);
  assert.equal(timed.metrics.rowsRead, 2);
  for (const key of ['scriptMs', 'sheetReadMs', 'lockWaitMs']) {
    assert.equal(typeof timed.metrics[key], 'number');
    assert(timed.metrics[key] >= 0);
  }
  assert.equal(post({ ...payload, token: 'z'.repeat(32), metrics: true }).metrics, undefined);
});

test('retrying a creation in Tricount, Refinery or Salvage preserves the existing row', () => {
  const { post } = deployment();
  for (const table of ['expenses', 'refinery', 'salvage']) {
    const request = { action: 'upsert', token: legacyToken, table, id: 'retry_' + table, createOnly: true, data: { note: 'first' } };
    assert.equal(post(request).ok, true);
    assert.equal(post({ ...request, createOnly: false, data: { note: 'edited' } }).ok, true);
    assert.equal(post(request).item.note, 'edited');
    assert.equal(post({ action: 'list', token: legacyToken, table }).items.length, 1);
  }
});

test('refinery status updates preserve deposit details and cannot recreate a deleted job', () => {
  const { post } = deployment();
  const token = legacyToken;
  const id = 'ref_gold';
  const data = { status: 'running', scu: 12.5, ore_name: 'Gold (Ore)', owner: 'Aurore' };
  assert.equal(post({ action: 'upsert', token, table: 'refinery', id, data }).ok, true);
  const change = { action: 'refinery_status', token, id };
  assert.equal(post({ ...change, status: 'unknown' }).ok, false);
  assert.deepEqual(post({ ...change, status: 'done' }).item, { ...data, status: 'done', id });
  assert.deepEqual(post({ ...change, status: 'running' }).item, { ...data, id });
  assert.equal(post({ action: 'del', token, table: 'refinery', id }).ok, true);
  assert.equal(post({ ...change, status: 'done' }).item, null);
  assert.deepEqual(post({ action: 'list', token, table: 'refinery' }).items, []);
});

test('salvage edits retain the creation date and cannot recreate deleted sessions', () => {
  const { post } = deployment();
  const token = legacyToken;
  const id = 'sv_session';
  const original = { created_at: '2026-11-01', rmc_scu: 12, status: 'En cours', crew: ['Aurore'] };
  assert.equal(post({ action: 'upsert', table: 'salvage', token, id, data: original }).ok, true);
  const update = { action: 'salvage_update', token, id };
  assert.equal(post({ ...update, data: { status: 'unknown' } }).ok, false);
  assert.equal(post({ ...update, data: { status: 'Clôturé' } }).ok, false);
  const { revision, ...edited } = post({ ...update, data: { status: 'En cours de raffinage', created_at: 'forged' } }).item;
  assert.match(revision, /^[0-9a-f]{64}$/);
  assert.deepEqual(edited, { ...original, id, status: 'En cours de raffinage' });
  assert.equal(post({ action: 'del', table: 'salvage', token, id }).ok, true);
  assert.equal(post({ ...update, data: { status: 'En cours' } }).item, null);
  assert.deepEqual(post({ action: 'list', table: 'salvage', token }).items, []);
});

test('salvage closure freezes one gain, including external crew, under the session revision', () => {
  const { post, corpoWrites } = deployment([
    ['salvage', 'sv_historical', JSON.stringify({ status: 'Clôturé', crew: ['Aurore'] })],
  ]);
  const token = legacyToken;
  const id = 'sv_close';
  const create = { action: 'upsert', table: 'salvage', token, id };
  const update = { action: 'salvage_update', token, id };
  const list = (table) => post({ action: 'list', token, table }).items;
  const ledger = () => post({ action: 'list', token, table: 'expenses', expenseLedger: true }).items;
  const sellerId = post({ action: 'me', token }).member.id;
  const outsiderId = post({ action: 'me', token: secondToken }).member.id;
  const initial = {
    date: '2026-11-25', created_at: '2026-11-30T23:30:00Z', status: 'En cours',
    rmc_scu: 12.5, cm_scu: 20.05, cm_type: 'Construction Pieces', price_rmc: 100, price_cm: 150, costs: 50,
    crew: ['Aurore', 'Comet-X'], crew_ids: { 'Comet-X': 'guest:comet-x' },
  };
  assert.equal(post({ ...create, data: { ...initial, status: 'Clôturé' } }).ok, false);
  assert.equal(post({ ...create, data: { ...initial, crew_ids: { 'Comet-X': outsiderId } } }).ok, false);
  const started = post({ ...create, data: initial });
  assert.equal(started.ok, true);
  const close = { action: 'salvage_close', token, id, revision: started.item.revision, sellerId };
  assert.equal(post({ ...close, token: secondToken }).ok, false);
  assert.equal(post({ ...close, sellerId: outsiderId }).ok, false);
  assert.equal(post({ ...close, sellerId: 'guest:comet-x' }).ok, false);
  assert.equal(post({ ...update, token: secondToken, data: { status: 'Prêt pour vente' } }).ok, false);
  assert.equal(post({ ...create, token: secondToken, data: { crew: ['Boreal'], status: 'Prêt pour vente' } }).ok, false);
  assert.equal(post({ ...create, token: secondToken, data: { crew: ['Boreal'] } }).ok, false);
  const loss = post({ ...update, data: { costs: 2000 } }).item;
  assert.equal(post({ ...close, revision: loss.revision }).ok, false);
  const huge = post({ ...update, data: { costs: 0, price_rmc: Number.MAX_SAFE_INTEGER } }).item;
  assert.equal(post({ ...close, revision: huge.revision }).ok, false);
  const current = post({ ...update, data: { costs: 50, price_rmc: 100, status: 'Vente incomplète' } }).item;
  assert.equal(post(close).ok, false);
  assert.deepEqual(list('expenses'), []);
  const writesBeforeClose = corpoWrites();
  const completed = post({ ...close, revision: current.revision });
  assert.equal(completed.ok, true);
  assert.equal(completed.item.status, 'Clôturé');
  assert.equal(completed.item.seller, 'Aurore');
  assert.deepEqual(post(close), completed);
  assert.equal(corpoWrites(), writesBeforeClose + 1);
  assert.deepEqual(post({ ...create, createOnly: true, data: initial }).item, completed.item);
  assert.equal(post({ ...update, data: { status: 'En vol' } }).ok, false);
  assert.equal(post({ ...create, data: { costs: 0 } }).ok, false);
  assert.equal(post({ action: 'del', token, table: 'salvage', id }).ok, false);
  assert.equal(post({ action: 'del', token, table: 'salvage', id: 'sv_historical' }).ok, false);

  const [gain] = list('expenses');
  assert.match(gain.id, /^salvage_gain_[0-9a-f]{64}$/);
  assert.deepEqual(gain, {
    id: gain.id, label: 'Session salvage du 01/12/2026', type: 'gain', amount: 1802,
    payer_id: sellerId, participant_ids: [sellerId, 'guest:comet-x'],
    guest_names: { 'guest:comet-x': 'Comet-X' }, created_at: completed.item.closed_at,
  });
  assert.deepEqual(ledger().entries, [gain]);
  assert.equal(post({ action: 'del', token, table: 'expenses', id: gain.id }).ok, false);
  assert.equal(post({ action: 'upsert', token, table: 'expenses', id: gain.id, data: { amount: 10 } }).ok, false);
  const receipt = post({
    action: 'expense_receive', token, from_id: sellerId, to_id: 'guest:comet-x',
    amount: 901, revision: ledger().revision,
  });
  assert.equal(receipt.ok, true);
  assert.equal(ledger().receipts.length, 1);
  assert.deepEqual(list('expenses'), [gain]);

  const invalidDate = post({ ...create, id: 'sv_invalid_date', data: { ...initial, created_at: '2026-02-31' } }).item;
  const rejected = post({ ...close, id: invalidDate.id, revision: invalidDate.revision });
  assert.equal(rejected.ok, false);
  assert.match(rejected.error, /date d’enregistrement/);
  assert.deepEqual(list('expenses'), [gain]);
});

test('only the authenticated declarant can delete or change a shared expense or gain', () => {
  const { post } = deployment();
  const creatorId = post({ action: 'me', token: legacyToken }).member.id;
  const payerId = post({ action: 'me', token: secondToken }).member.id;
  for (const type of ['depense', 'gain']) {
    const id = 'exp_' + type;
    const request = {
      action: 'upsert', table: 'expenses', token: legacyToken, id, createOnly: true,
      data: { type, label: 'Carburant', amount: 20, payer_id: payerId, participant_ids: [payerId],
        created_by: payerId },
    };
    const saved = post(request).item;
    assert.equal(saved.created_by, creatorId);
    assert.equal(saved.payer_id, payerId);
    assert.deepEqual(post({ ...request, data: { ...request.data, amount: 999 } }).item, saved);

    assert.equal(post({ ...request, token: secondToken }).error, 'Accès refusé');
    assert.equal(post({ ...request, token: secondToken, createOnly: false }).error, 'Accès refusé');
    const remove = { action: 'del', table: 'expenses', id };
    assert.equal(post({ ...remove, token: secondToken }).error, 'Accès refusé');

    const updated = post({ ...request, createOnly: false, data: { amount: 25, created_by: payerId } }).item;
    assert.equal(updated.created_by, creatorId);
    assert.equal(updated.amount, 25);
    const ledger = post({ action: 'list', table: 'expenses', token: secondToken, expenseLedger: true }).items;
    assert.deepEqual(ledger.entries.find((entry) => entry.id === id), updated);
    assert.equal(post({ ...remove, token: secondToken }).error, 'Accès refusé');
    assert.equal(post({ ...remove, token: legacyToken }).ok, true);
    assert.equal(post({ ...remove, token: legacyToken }).ok, true);
  }
  assert.deepEqual(post({ action: 'list', table: 'expenses', token: legacyToken }).items, []);
});

test('legacy expenses without a declarant stay readable and cannot be claimed or deleted', () => {
  const previous = { label: 'Ancien contrat', amount: 40, payer_id: 'u_aurore', participant_ids: ['guest:orbit'] };
  const id = 'exp_legacy';
  const { post } = deployment([['expenses', id, JSON.stringify(previous)]]);
  const token = legacyToken;
  const request = {
    action: 'upsert', table: 'expenses', token, id,
    data: { created_by: 'u_aurore', type: 'gain', amount: 1 },
  };
  assert.equal(post(request).error, 'Accès refusé');
  assert.deepEqual(post({ ...request, createOnly: true }).item, { ...previous, id });
  assert.equal(post({ action: 'del', table: 'expenses', token, id }).error, 'Accès refusé');
  assert.deepEqual(post({ action: 'list', table: 'expenses', token }).items, [{ ...previous, id }]);
});

test('Tricount receipts are shared, require the current beneficiary, and are safe to retry', () => {
  const { post } = deployment();
  const ledger = (token) => post({ action: 'list_many', token, tables: ['members', 'expenses'], expenseLedger: true }).tables.expenses;
  const boreal = post({ action: 'me', token: secondToken }).member.id;
  const entry = {
    label: 'Carburant', amount: 10.5, payer_id: 'u_aurore',
    participant_ids: ['u_aurore', boreal, 'guest:comet'], guest_names: { 'guest:comet': 'Comet' },
  };
  const save = (id, data) => post({ action: 'upsert', token: legacyToken, table: 'expenses', id, data });
  assert.equal(save('exp_fuel', entry).ok, true);
  const initial = ledger(legacyToken);
  assert.deepEqual(initial.entries, [{ ...entry, id: 'exp_fuel', created_by: 'u_aurore' }]);
  assert.deepEqual(initial.receipts, []);
  const receive = (token, body) => post({ action: 'expense_receive', token, ...body });
  const request = { revision: initial.revision, from_id: boreal, to_id: 'u_aurore', amount: 4 };
  assert.equal(receive(secondToken, request).code, 'expense_recipient');
  assert.equal(receive(legacyToken, { ...request, amount: 3 }).code, 'expense_changed');
  assert.equal(receive(legacyToken, { ...request, amount: 4.5 }).ok, false);
  assert.equal(receive(legacyToken, { ...request, from_id: 'guest:comet' }).code, 'expense_changed');
  const saved = receive(legacyToken, request);
  assert.equal(saved.ok, true);
  assert.equal(saved.item.to_id, 'u_aurore');
  assert.equal(saved.item.from_id, boreal);
  assert.equal(saved.item.amount, 4);
  assert.equal(receive(legacyToken, request).item.id, saved.item.id);
  const after = ledger(secondToken);
  assert.deepEqual(after.receipts, [saved.item]);
  assert.notEqual(after.revision, initial.revision);
  assert.equal(receive(secondToken, { ...request, from_id: 'guest:comet', amount: 3, revision: after.revision }).code, 'expense_recipient');
  assert.equal(receive(legacyToken, { ...request, from_id: 'guest:comet', amount: 3 }).code, 'expense_changed');
  assert.equal(receive(legacyToken, { ...request, from_id: 'guest:comet', amount: 3, revision: after.revision }).ok, true);
  assert.equal(ledger(legacyToken).receipts.length, 2);
  assert.equal(receive(legacyToken, { ...request, revision: ledger(legacyToken).revision }).code, 'expense_changed');
  assert.deepEqual(post({ action: 'list', token: secondToken, table: 'expenses' }).items, initial.entries);
  assert.equal(post({ action: 'del', token: legacyToken, table: 'expense_receipts', id: saved.item.id }).ok, false);
  assert.equal(post({ action: 'upsert', token: secondToken, table: 'expense_receipts', id: 'spoof', data: saved.item }).ok, false);
});

test('Tricount lets the member who paid confirm a transfer to a guest', () => {
  const { post } = deployment();
  const ledger = () => post({ action: 'list', token: legacyToken, table: 'expenses', expenseLedger: true }).items;
  const data = { label: 'Contrat', type: 'gain', amount: 120, payer_id: 'u_aurore', participant_ids: ['guest:orbit'] };
  assert.equal(post({ action: 'upsert', token: legacyToken, table: 'expenses', id: 'exp_contract', data }).ok, true);
  const request = {
    action: 'expense_receive', revision: ledger().revision,
    from_id: 'u_aurore', to_id: 'guest:orbit', amount: 120,
  };
  assert.equal(post({ ...request, token: secondToken }).code, 'expense_recipient');
  const saved = post({ ...request, token: legacyToken });
  assert.equal(saved.ok, true);
  assert.equal(post({ ...request, token: legacyToken }).item.id, saved.item.id);
  assert.equal(post({ ...request, token: secondToken }).code, 'expense_recipient');
  assert.deepEqual(ledger().receipts, [saved.item]);
});

test('Tricount lets any connected member confirm a transfer between two guests once', () => {
  const { post } = deployment();
  const ledger = (token) => post({ action: 'list', token, table: 'expenses', expenseLedger: true }).items;
  for (const [type, guest] of [['depense', 'guest:comet'], ['gain', 'guest:orbit']]) {
    const data = { label: type, type, amount: 40, payer_id: 'u_aurore', participant_ids: [guest] };
    assert.equal(post({ action: 'upsert', token: legacyToken, table: 'expenses', id: 'exp_' + type, data }).ok, true);
  }
  const request = {
    action: 'expense_receive', revision: ledger(legacyToken).revision,
    from_id: 'guest:comet', to_id: 'guest:orbit', amount: 40,
  };
  assert.equal(post(request).code, 'invalid_token');
  assert.equal(post({ ...request, token: secondToken, amount: 39 }).code, 'expense_changed');
  const saved = post({ ...request, token: secondToken });
  assert.equal(saved.ok, true);
  assert.equal(post({ ...request, token: legacyToken }).item.id, saved.item.id);
  assert.deepEqual(ledger(legacyToken).receipts, [saved.item]);
  assert.equal(post({ ...request, revision: ledger(legacyToken).revision, token: legacyToken }).code, 'expense_changed');
});

test('Tricount preserves the last aUEC across settlements above the safe integer limit', () => {
  const { post } = deployment();
  const token = legacyToken;
  const max = Number.MAX_SAFE_INTEGER;
  const ledger = () => post({ action: 'list', token, table: 'expenses', expenseLedger: true }).items;
  for (const [id, amount] of [['exp_big', max], ['exp_small', 2]]) {
    const data = { label: 'Carburant', amount, payer_id: 'u_aurore', participant_ids: ['guest:comet'] };
    assert.equal(post({ action: 'upsert', token, table: 'expenses', id, data }).ok, true);
  }
  const receive = (amount) => post({
    action: 'expense_receive', token, revision: ledger().revision, from_id: 'guest:comet', to_id: 'u_aurore', amount,
  });
  assert.equal(receive(max).ok, true);
  assert.equal(receive(1).code, 'expense_changed');
  assert.equal(receive(2).ok, true);
  assert.deepEqual(ledger().receipts.map((receipt) => receipt.amount), [max, 2]);
});

test('stock migration keeps the original numbers, requires reviewed exceptions and preserves receipts', () => {
  const requestId = 'st_00000000-0000-4000-8000-000000000001';
  const row = (id, commodity, scu, deposits = []) => ['stock', id, JSON.stringify({
    owner: 'Aurore', owner_id: 'u_aurore', commodity_uuid: commodity, name: commodity,
    location: 'Orison', quality: 245, scu, _deposits: deposits,
  })];
  const { post, previewStock, stockOverrides, applyStockMigration } = deployment([
    row('gem', 'feynmaline', 99, [requestId]),
    row('ore', 'iron', 1.125),
    row('fraction', 'feynmaline', 0.125),
    row('unknown', 'archived', 2),
  ]);
  const wiki = [
    { uuid: 'feynmaline', methods: ['Ground Vehicle'] },
    { uuid: 'iron', methods: ['FPS', 'Ship'] },
  ];
  assert.equal(post({ action: 'list_many', token: legacyToken, tables: ['stock'] }).code, 'stock_migration_required');
  const draft = previewStock(wiki);
  assert.deepEqual(draft.unknown, ['archived']);
  assert.deepEqual(draft.exceptions.map(({ id }) => id), ['fraction']);
  assert.throws(applyStockMigration, /aperçu sans exception/);
  stockOverrides({ fraction: { qty: 0.125, unit: 'scu' } });
  assert.equal(previewStock(wiki).exceptions.length, 0);
  stockOverrides({ fraction: { qty: 125, unit: 'u' } });
  assert.throws(applyStockMigration, /ont changé/);
  stockOverrides({ fraction: { qty: 0.125, unit: 'scu' } });
  assert.equal(applyStockMigration(), 4);
  assert.equal(applyStockMigration(), 0);
  const items = post({ action: 'list', token: legacyToken, table: 'stock' }).items;
  assert.deepEqual(items.map(({ id, qty, unit }) => [id, qty, unit]), [
    ['gem', 99, 'u'], ['ore', 1.125, 'scu'], ['fraction', 0.125, 'scu'], ['unknown', 2, 'scu'],
  ]);
  assert.ok(items.every((item) => !Object.hasOwn(item, 'scu')));
  const deposit = { action: 'stock_deposit', token: legacyToken, requestId, data: {
    commodity_uuid: 'feynmaline', name: 'Feynmaline', location: 'Orison', quality: 245, qty: 99, unit: 'u',
  } };
  assert.equal(post(deposit).item.qty, 99);
  deposit.requestId = 'st_00000000-0000-4000-8000-000000000002';
  deposit.data.qty = 1.5;
  assert.equal(post(deposit).ok, false);
  deposit.data.qty = 1;
  assert.equal(post(deposit).item.qty, 100);
  deposit.requestId = 'st_00000000-0000-4000-8000-000000000003';
  deposit.data.unit = 'scu';
  deposit.data.qty = 0.125;
  assert.equal(post(deposit).item.qty, 0.25);
  deposit.requestId = 'st_00000000-0000-4000-8000-000000000004';
  assert.equal(post({ ...deposit, data: { ...deposit.data, qty: undefined, unit: undefined, scu: 1 } }).ok, false);
  assert.equal(post({ action: 'stock_move', token: legacyToken, ids: ['gem'], location: 'Area18' }).code, 'stock_client_outdated');
});

test('stock deposits merge per authenticated owner, retain thousandths, and survive retries', () => {
  const { post, corpoReads } = deployment();
  const deposit = (token, requestId, extra = {}) => post({
    action: 'stock_deposit', token, requestId: `st_${requestId}`,
    data: { owner: 'Ignored', commodity_uuid: 'gold-id', name: 'Gold', location: 'Orison', quality: 245, unit: 'scu', qty: 0.123, ...extra },
  });
  const first = '12345678-0000-0000-0000-000000000001';
  const second = '12345678-0000-0000-0000-000000000002';
  const third = '12345678-0000-0000-0000-000000000003';
  const fourth = '12345678-0000-0000-0000-000000000004';
  const reads = corpoReads();
  const firstSaved = deposit(legacyToken, first);
  assert.equal(corpoReads() - reads, 1);
  assert.equal(firstSaved.item.owner, 'Aurore');
  assert.equal(firstSaved.item.qty, 0.123);
  assert.equal(firstSaved.item._deposits, undefined);
  const merged = deposit(legacyToken, second, { location: '  ORISON  ', qty: 0.002 });
  assert.equal(merged.item.id, firstSaved.item.id);
  assert.equal(merged.item.qty, 0.125);
  assert.equal(deposit(legacyToken, first).item.qty, 0.125);
  assert.equal(deposit(secondToken, first).item.owner, 'Boreal');
  assert.equal(deposit(secondToken, first).item.qty, 0.123);
  assert.equal(deposit(legacyToken, third, { quality: 246 }).item.qty, 0.123);
  assert.equal(deposit(legacyToken, fourth, { qty: 0.0001 }).ok, false);
  assert.equal(post({ action: 'list', token: legacyToken, table: 'stock' }).items.length, 3);
  assert.equal(post({ action: 'upsert', token: legacyToken, table: 'stock', id: merged.item.id,
    data: { qty: 0 } }).error, 'Action inconnue');
  assert.equal(post({ action: 'del', stockQuantityVersion: 1, token: secondToken, table: 'stock', id: merged.item.id }).ok, false);
  assert.equal(post({ action: 'del', stockQuantityVersion: 1, token: legacyToken, table: 'stock', id: merged.item.id }).ok, true);
  assert.equal(deposit(legacyToken, first).item, null);
  assert.equal(post({ action: 'list', token: legacyToken, table: 'stock' }).items.length, 2);
});

test('stock deposit batches share a read and lock, accumulate in order and retain per-row results', () => {
  const { post, corpoReads, lockAttempts, failAtWrite } = deployment();
  const row = (index, qty) => ({
    requestId: 'st_018ee8fa-12f1-4317-a711-4a6cfa21300' + index,
    data: { commodity_uuid: 'gold', name: 'Gold', location: 'Orison', qty, unit: 'scu' },
  });
  const single = (deposit) => post({ action: 'stock_deposit', token: legacyToken, ...deposit });
  const batch = (...deposits) => post({ action: 'stock_deposit_many', token: legacyToken, deposits });
  const first = row(1, 0.123);
  const second = row(2, 0.002);
  const third = row(3, 0.001);
  const invalid = row(4, 0.0001);
  const reads = corpoReads();
  const locks = lockAttempts();
  const result = batch(first, invalid, second);
  assert.equal(corpoReads() - reads, 1);
  assert.equal(lockAttempts() - locks, 1);
  assert.deepEqual(result.results.map((entry) => entry.requestId), [first, invalid, second].map((r) => r.requestId));
  assert.deepEqual(result.results.map((entry) => entry.ok), [true, false, true]);
  const id = result.results[0].item.id;
  assert.equal(result.results[2].item.id, id);
  assert.equal(result.results[2].item.qty, 0.125);
  const replay = single(first);
  assert.deepEqual(Object.keys(replay).sort(), ['item', 'ok']);
  assert.equal(replay.item.qty, 0.125);
  assert.equal(single(third).item.qty, 0.126);
  assert.equal(batch(third).results[0].item.qty, 0.126);

  const fourth = row(5, 0.005);
  const fifth = row(6, 0.006);
  failAtWrite(4);
  assert.equal(batch(fourth, fifth).ok, false);
  failAtWrite(-1);
  const retried = batch(fourth, fifth).results;
  assert.deepEqual(retried.map((entry) => entry.item.qty), [0.131, 0.137]);
  assert.equal(post({ action: 'del', stockQuantityVersion: 1, table: 'stock', token: legacyToken, id }).ok, true);
  assert.deepEqual(batch(fifth).results[0], { requestId: fifth.requestId, ok: true, item: null, removedId: id });
  assert.equal(batch().ok, false);
});

test('component stock keeps distinct copies and recovers a partially written batch', () => {
  const { post, corpoWrites, failAtWrite } = deployment();
  const table = 'component_stock';
  const first = {
    id: 'cmp_00000000-0000-4000-8000-000000000001',
    data: {
      item_uuid: '67b6c401-1017-4c39-93f6-8305c4c67f69', name: 'AbsoluteZero',
      classification: 'Cooler', size: 2, grade: 'B', class: 'Competition', location: ' Orison ',
      owner: 'Boreal', owner_id: 'another-member',
    },
  };
  const second = { ...first, id: 'cmp_00000000-0000-4000-8000-000000000002' };
  const invalid = { ...first, id: 'cmp_00000000-0000-4000-8000-000000000003', data: { ...first.data, location: ' ' } };
  const batch = (...deposits) => post({ action: 'component_stock_deposit_many', token: legacyToken, deposits });
  const list = (token = legacyToken) => post({ action: 'list', token, table }).items;
  failAtWrite(corpoWrites() + 1);
  assert.equal(batch(first, second).ok, false);
  assert.deepEqual(list().map((row) => row.id), [first.id]);
  failAtWrite(-1);
  const reply = batch(first, invalid, second).results;
  assert.deepEqual(reply.map((row) => row.ok), [true, false, true]);
  assert.deepEqual(list(secondToken).map((row) => row.id), [first.id, second.id]);
  const saved = reply[0].item;
  assert.equal(saved.owner, 'Aurore');
  assert.equal(saved.owner_id, post({ action: 'me', token: legacyToken }).member.id);
  assert.equal(saved.location, 'Orison');
  assert.equal(saved.class, 'Competition');
  assert.deepEqual(post({ action: 'list', token: legacyToken, table: 'stock' }).items, []);

  const edit = {
    action: 'component_stock_edit', token: legacyToken, id: first.id,
    expectedRevision: saved.revision, data: { ...first.data, location: 'Area18' },
  };
  const deletion = { action: 'component_stock_delete', token: legacyToken, id: first.id, expectedRevision: saved.revision };
  assert.equal(post({ ...edit, token: secondToken }).ok, false);
  assert.equal(post({ ...deletion, token: secondToken }).ok, false);
  assert.equal(post({ ...edit, action: 'upsert', table }).ok, false);
  assert.equal(post({ ...deletion, action: 'del', table }).ok, false);
  assert.equal(post({ ...edit, data: { ...edit.data, size: 2.5 } }).ok, false);
  const edited = post(edit).item;
  assert.equal(edited.revision, saved.revision + 1);
  assert.equal(edited.location, 'Area18');
  assert.deepEqual(batch(first).results[0].item, edited);
  assert.equal(post(edit).code, 'component_stock_changed');
  assert.equal(post(deletion).code, 'component_stock_changed');
  assert.equal(post({ ...deletion, expectedRevision: edited.revision }).removedId, first.id);
  assert.equal(post({ ...deletion, expectedRevision: edited.revision }).removedId, first.id);
  assert.equal(batch(first).results[0].item, null);
  assert.deepEqual(list().map((row) => row.id), [second.id]);
});

test('stock edits and moves merge quantities and preserve the replay receipts of both lots', () => {
  const { post } = deployment();
  const deposits = ['018ee8fa-12f1-4317-a711-4a6cfa213001', '018ee8fa-12f1-4317-a711-4a6cfa213002'];
  const deposit = (index, location) => post({
    action: 'stock_deposit', token: legacyToken, requestId: 'st_' + deposits[index],
    data: { commodity_uuid: 'gold', name: 'Gold', location, quality: 245, unit: 'scu', qty: 1.125 },
  }).item;
  const source = deposit(0, 'Orison');
  const target = deposit(1, 'Area18');
  const move = { action: 'stock_move', stockQuantityVersion: 1, ids: [source.id], location: ' AREA18 ' };
  assert.equal(post({ ...move, token: secondToken }).ok, false);
  const moved = post({ ...move, token: legacyToken });
  assert.equal(moved.ok, true);
  assert.equal(moved.item.rows[0].id, target.id);
  assert.equal(moved.item.rows[0].qty, 2.25);
  assert.deepEqual(moved.item.removed, [source.id]);
  assert.deepEqual(post({ ...move, token: legacyToken }).item, { rows: [], removed: [source.id] });
  assert.equal(deposit(0, 'Orison').id, target.id);
  assert.equal(deposit(1, 'Area18').qty, 2.25);

  const entry = moved.item.rows[0];
  const edit = {
    action: 'stock_edit', token: legacyToken, id: entry.id, expectedDeposit: entry.deposited_at,
    data: { ...entry, note: 'Transféré', qty: 2.35 },
  };
  const edited = post(edit);
  assert.equal(edited.ok, true);
  assert.equal(edited.item.rows[0].qty, 2.35);
  assert.equal(post(edit).item.rows[0].qty, 2.35);
  assert.equal(post({ ...edit, expectedDeposit: 'ancien', data: { ...edit.data, qty: 1 } }).code, 'stock_changed');
  assert.equal(deposit(0, 'Orison').qty, 2.35);
  assert.equal(post({ action: 'list', table: 'stock', token: legacyToken }).items.length, 1);
});

test('migration replaces plaintext tokens and both members authenticate against SHA-256', () => {
  const { post, migrateTokens, storedTokens, setTokens } = deployment();
  const digest = (token) => 'sha256:' + createHash('sha256').update(token).digest('hex');
  assert.equal(migrateTokens(), 2);
  assert.deepEqual(storedTokens(), { version: 1, hashes: { [digest(legacyToken)]: 'Aurore', [digest(secondToken)]: 'Boreal' } });
  assert.equal(migrateTokens(), 0);
  assert.equal(post({ action: 'me', token: legacyToken }).member.handle, 'Aurore');
  assert.equal(post({ action: 'blueprints_import', token: secondToken, version: 2, blueprints: [{ name: 'Surveyor', category: 'Radar' }] }).player, 'Boreal');
  assert.equal(post({ action: 'me', token: digest(legacyToken) }).code, 'invalid_token');
  setTokens({ version: 1, hashes: { [digest(rotatedToken)]: 'Aurore' } });
  assert.equal(post({ action: 'me', token: legacyToken }).code, 'invalid_token');
  assert.equal(post({ action: 'me', token: rotatedToken }).member.id, 'u_aurore');
  const invalid = { version: 1, hashes: { [legacyToken]: 'Aurore' } };
  setTokens(invalid);
  assert.throws(migrateTokens, /entrée du registre/);
  assert.deepEqual(storedTokens(), invalid);
  assert.equal(post({ action: 'me', token: legacyToken }).ok, false);
});

test('catalog cleanup merges verified Wiki aliases and preserves exact names and holders', () => {
  const { normalizeRecipes } = deployment();
  const wiki = [
    { output_name: 'Surveyor', output: { type_label: 'Radar', type: 'Radar', grade: 1 } },
    { output_name: 'Surveyor Stealth A', output: { type_label: 'Radar', type: 'Radar' } },
  ];
  const existing = [
    ['Radar', 'Surveyor Civilian A', 2, 'Aurore, Boreal'],
    ['Radar', 'Surveyor', 1, 'Aurore'],
    ['Radar', 'Surveyor Stealth A', 1, 'Ciel'],
    ['Radar', 'Surveyor Civilian D', 1, 'Dune'],
  ];
  const result = normalizeRecipes(existing, wiki);
  assert.equal(result.renamed, 1);
  assert.deepEqual(result.rows.find((row) => row[1] === 'Surveyor'), ['Radar', 'Surveyor', 2, 'Aurore, Boreal']);
  assert.equal(result.rows.some((row) => row[1] === 'Surveyor Civilian A'), false);
  assert.equal(result.rows.some((row) => row[1] === 'Surveyor Stealth A'), true);
  assert.equal(result.rows.some((row) => row[1] === 'Surveyor Civilian D'), true);
  assert.equal(normalizeRecipes(result.rows, wiki).renamed, 0);
});

test('the token reuses legacy IDs without granting legacy roles and can be rotated', () => {
  const { post, setTokens } = deployment();
  assert.equal(post({ action: 'ping' }).version, 3);
  assert.equal(post({ action: 'login', username: 'Aurore', password: 'old-password' }).code, 'invalid_token');
  const aurore = post({ action: 'me', token: legacyToken }).member;
  const boreal = post({ action: 'me', token: secondToken }).member;
  assert.equal(aurore.id, 'u_aurore');
  assert.equal(aurore.role, undefined);
  assert.equal(post({ action: 'list', token: legacyToken, table: 'users' }).ok, false);
  assert.equal(post({ action: 'upsert', token: secondToken, table: 'ships', id: 'ship_aurora', data: { model: 'Other' } }).ok, false);
  assert.equal(post({ action: 'upsert', token: legacyToken, table: 'ships', id: 'ship_aurora', data: { model: 'Aurora LX' } }).ok, true);
  const op = post({ action: 'upsert', token: secondToken, table: 'operations', data: { created_by: boreal.id, title: 'Patrol' } });
  assert.equal(op.ok, true);
  assert.equal(post({ action: 'del', token: legacyToken, table: 'operations', id: op.id }).ok, false);
  const enrolled = post({ action: 'upsert', token: legacyToken, table: 'participants', id: op.id + '__' + aurore.id,
    data: { operation_id: op.id, member_id: aurore.id, status: 'registered' } });
  assert.equal(enrolled.ok, false);
  setTokens({ [legacyToken]: 'Aurore', [rotatedToken]: 'Boreal' });
  assert.equal(post({ action: 'me', token: secondToken }).code, 'invalid_token');
  assert.equal(post({ action: 'me', token: rotatedToken }).member.id, boreal.id);
});

test('operation creation validates all invitees and writes the operation and unique invitations together', () => {
  const { post, corpoWrites, setTokens } = deployment();
  setTokens({ [legacyToken]: 'Aurore', [secondToken]: 'Boreal', [rotatedToken]: 'Ciel' });
  const guest = post({ action: 'me', token: secondToken }).member.id;
  const secondGuest = post({ action: 'me', token: rotatedToken }).member.id;
  const create = { action: 'operation_create', token: legacyToken, id: 'op_sortie',
    data: { title: 'Patrouille', location: 'Orison', description: '', start_time: '2030-01-02T18:00:00Z' },
    invitees: [guest, secondGuest, guest] };
  assert.equal(post({ ...create, invitees: [guest, 'inconnu'] }).ok, false);
  assert.equal(post({ ...create, invitees: ['u_aurore'] }).ok, false);
  assert.equal(corpoWrites(), 0);
  assert.equal(post(create).ok, true);
  assert.equal(corpoWrites(), 1);
  const list = (table) => post({ action: 'list', token: legacyToken, table }).items;
  assert.equal(list('operations')[0].created_by, 'u_aurore');
  assert.deepEqual(list('participants').map((p) => [p.member_id, p.status]), [[guest, 'registered'], [secondGuest, 'registered']]);
  const change = { action: 'participation_change', operation_id: create.id, member_id: guest, expected: 'registered' };
  assert.equal(post({ ...change, token: secondToken, status: null }).ok, true);
  assert.equal(post(create).ok, true);
  assert.equal(list('participants').length, 1);
  assert.equal(post({ ...create, id: 'op_solo', invitees: [] }).ok, true);
  assert.equal(list('operations').length, 2);
});

test('only the organizer can edit event details while retaining registrations and operation metadata', () => {
  const { post } = deployment();
  const id = 'op_edit';
  const guest = post({ action: 'me', token: secondToken }).member.id;
  const created = post({ action: 'operation_create', token: legacyToken, id, invitees: [guest],
    data: { title: 'Patrouille', start_time: '2030-01-02T18:00:00Z', location: 'Orison', description: 'Initiale' } });
  assert.equal(created.ok, true);
  const list = (table) => post({ action: 'list', token: legacyToken, table }).items;
  const participants = list('participants');
  const data = { title: 'Escorte', start_time: '2030-01-09T20:30:00Z', description: '' };
  const patch = { action: 'upsert', table: 'operations', id, data };
  assert.equal(post({ ...patch, token: secondToken }).ok, false);
  assert.deepEqual(list('operations'), [created.item]);
  assert.equal(post({ ...patch, token: legacyToken }).ok, true);
  assert.deepEqual(list('operations'), [{ ...created.item, ...data }]);
  assert.deepEqual(list('participants'), participants);
  assert.equal(post({ ...patch, id: 'op_missing', token: legacyToken }).ok, false);
});

test('discussion enforces authorship and moderation, preserves revisions, and isolates event counters', () => {
  const { post, setTokens } = deployment(['op_a', 'op_b'].map(id =>
    ['operations', id, JSON.stringify({ created_by: 'u_aurore', status: 'done' })]));
  setTokens({ [legacyToken]: 'Aurore', [secondToken]: 'Boreal', [rotatedToken]: 'Ciel' });
  const id = 'msg_' + randomUUID();
  const call = (action, token, extra = {}) => post({ action, token, operation_id: 'op_a', id, ...extra });
  const counts = () => call('message_counts', secondToken, { operations: ['op_a','op_b'] }).item;
  assert.deepEqual(counts(), { op_a: 0, op_b: 0 });
  assert.equal(call('message_send', secondToken, { text: '   ' }).code, 'message_text');
  assert.equal(call('message_send', secondToken, { text: 'x'.repeat(2001) }).code, 'message_text');
  const send = () => call('message_send', secondToken, { text: '=SUM(A1:A2)', author: 'spoof' });
  const message = send().item.messages[0];
  assert.equal(message.text, '=SUM(A1:A2)');
  assert.equal(message.author, post({action:'me',token:secondToken}).member.id);
  assert.equal(send().item.count, 1);
  assert.equal(call('message_list', rotatedToken).item.count, 1);
  assert.equal(call('message_list', rotatedToken, {operation_id:'op_b'}).item.count, 0);
  assert.deepEqual(counts(), { op_a: 1, op_b: 0 });
  const edit = (token, revision) => call('message_edit', token, {revision, text:'Corrigé'});
  assert.equal(edit(legacyToken, 1).ok, false);
  assert.equal(edit(secondToken, 1).item.messages[0].revision, 2);
  assert.equal(edit(secondToken, 1).code, 'message_conflict');
  assert.equal(call('message_delete', rotatedToken, { revision:2 }).ok, false);
  assert.equal(call('message_delete', legacyToken, { revision:1 }).code, 'message_conflict');
  assert.equal(call('message_delete', legacyToken, { revision:2 }).item.count, 0);
  assert.equal(send().item.count, 0);
  assert.deepEqual(counts(), { op_a: 0, op_b: 0 });
});

test('discussion pages stay chronological and deleting an operation also removes its messages', () => {
  const { post } = deployment([['operations','op_a',JSON.stringify({created_by:'u_aurore'})]]);
  const request = (action, extra = {}) => post({action,token:legacyToken,operation_id:'op_a',...extra});
  for (let i=0; i<52; i++) request('message_send', {id:'msg_' + randomUUID(), text:String(i)});
  const latest = request('message_list').item;
  assert.equal(latest.messages.length, 50);
  assert.equal(latest.older, true);
  assert.equal(latest.messages[0].text, '2');
  const expanded = request('message_list', {from:latest.messages[0].id,older:true}).item;
  assert.deepEqual(expanded.messages.map(m => m.text), Array.from({length:52}, (_,i) => String(i)));
  assert.equal(expanded.older, false);
  assert.equal(post({action:'del',token:legacyToken,table:'operations',id:'op_a'}).ok,true);
  assert.equal(request('message_list').code,'operation_missing');
  post({action:'upsert',token:legacyToken,table:'operations',id:'op_a',data:{created_by:'u_aurore'}});
  assert.equal(request('message_list').item.count,0);
});

test('only the invited member answers, stale responses reconcile and the creator can only withdraw pending invitations', () => {
  const op = 'op_sortie';
  const self = 'u_aurore';
  const { post } = deployment();
  const owner = post({ action: 'me', token: secondToken }).member.id;
  post({ action: 'upsert', table: 'operations', token: secondToken, id: op, data: { created_by: owner } });
  const change = (token, expected, status, member_id = self) => post({
    action: 'participation_change', operation_id: op, member_id, token, expected, status });
  assert.equal(change(legacyToken, null, 'registered').ok, false);
  assert.equal(change(legacyToken, null, 'registered', owner).ok, false);
  assert.equal(change(secondToken, null, 'confirmed').ok, false);
  assert.equal(change(secondToken, null, 'registered').item.status, 'registered');
  assert.equal(change(legacyToken, 'registered', 'confirmed').item.status, 'confirmed');
  assert.equal(change(legacyToken, 'registered', 'confirmed').conflict, undefined);
  const stale = change(secondToken, 'registered', null);
  assert.equal(stale.conflict, true);
  assert.equal(stale.item.status, 'confirmed');
  assert.equal(change(secondToken, 'confirmed', null).ok, false);
  assert.equal(post({ action: 'del', table: 'participants', id: op + '__' + self, token: secondToken }).ok, false);
  assert.equal(change(legacyToken, 'confirmed', 'bench').item.status, 'bench');
  assert.equal(change(legacyToken, 'bench', null).item, null);
  assert.equal(change(legacyToken, null, 'confirmed').item.status, 'confirmed');
  change(legacyToken, 'confirmed', null);
  change(secondToken, null, 'registered');
  assert.equal(change(secondToken, 'registered', null).item, null);
  assert.equal(change(legacyToken, 'registered', 'confirmed').conflict, true);
});

test('replying to a legacy invitation with missing status preserves the assigned role', () => {
  const { post } = deployment([
    ['operations', 'old', JSON.stringify({ created_by: 'owner' })],
    ['participants', 'old__u_aurore', JSON.stringify({ operation_id: 'old', member_id: 'u_aurore', role: 'pilote' })],
  ]);
  const result = post({ action: 'participation_change', token: legacyToken, operation_id: 'old',
    member_id: 'u_aurore', expected: 'registered', status: 'bench' });
  assert.equal(result.item.role, 'pilote');
  assert.equal(result.item.status, 'bench');
});

test('la présence dépend uniquement du membre authentifié et retrouve un ancien identifiant par pseudo', () => {
  const { post, presence, corpoWrites } = deployment();
  const action = 'member_presence';
  assert.equal(post({ action, location: 'Daymar' }).code, 'invalid_token');
  assert.equal(presence.length, 0);
  const first = post({ action, token: legacyToken, location: 'Orison' }).item;
  const second = post({
    action, token: secondToken, id: first.id, handle: first.handle, location: 'Levski',
  }).item;
  assert.notEqual(first.id, second.id);
  assert.equal(presence.length, 3);
  assert.equal(presence[1][3], 'Orison');
  assert.equal(presence[2][3], 'Levski');
  presence[1][0] = 'old-id';
  presence[1][1] = ' AURORE ';
  const updated = post({ action, token: legacyToken, shard: 'pub_a' }).item;
  assert.equal(presence.length, 3);
  assert.equal(presence[1][0], first.id);
  assert.equal(updated.location, 'Orison');
  assert.equal(corpoWrites(), 0);
});

test('présence unique, fusion et protection des dates', () => {
  const { post, presence, corpoWrites } = deployment();
  const token = legacyToken;
  const send = fields => post({ token, action: 'member_presence', ...fields });
  for (const fields of [{}, { shard: 'a b' }, { shard: 1 }, { location: null },
    { shard: 'x'.repeat(81) }, { location: 'x'.repeat(141) }, { location: 'a\nb' },
    { location: 'a', presence_at: 'invalid' }]) assert.equal(send(fields).ok, false);
  assert.equal(presence.length, 0);
  const first = send({ shard: 'pub_a', presence_at: '2020-01-01' });
  assert.equal(first.item.id, 'u_aurore');
  assert.deepEqual([...presence[0]], ['member_id', 'handle', 'shard', 'location', 'updated_at']);
  send({ location: 'Orison', presence_at: '2021-01-01' });
  const before = Date.now();
  const latest = send({ shard: 'pub_b', presence_at: '2999-01-01' }).item;
  assert.ok(Date.parse(latest.presence_at) >= before && Date.parse(latest.presence_at) <= Date.now());
  assert.equal(latest.location, 'Orison');
  assert.equal(send({ location: 'Old', presence_at: '2019-01-01' }).item.location, 'Orison');
  assert.equal(presence.length, 2);
  for (const members of [post({ token, action: 'list', table: 'members' }).items,
    post({ token, action: 'list_many', tables: ['members', 'ships'] }).tables.members]) {
    const own = members.find(m => m.id === latest.id);
    assert.equal(own.shard, 'pub_b');
    assert.equal(own.location, latest.location);
    assert.equal(own.presence_at, latest.presence_at);
  }
  assert.equal(corpoWrites(), 0);
});

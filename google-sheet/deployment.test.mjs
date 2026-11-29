import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createContext, runInContext } from 'node:vm';

const legacyToken = 'a'.repeat(32);
const secondToken = 'b'.repeat(32);
const rotatedToken = 'c'.repeat(32);

function deployment() {
  const headers = ['Catégorie', 'Recette', 'Nombre de détenteurs', 'Détenteurs'];
  const cells = [
    ['table', 'id', 'json'],
    ['users', 'u_aurore', JSON.stringify({ username: 'Aurore', passwordHash: 'unused', role: 'admin' })],
    ['ships', 'ship_aurora', JSON.stringify({ owner_id: 'u_aurore', model: 'Aurora' })],
  ];
  let catalogRows = [];
  let catalogWrites = 0;
  let locked = false;
  let corpoReads = 0;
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
    getDataRange: () => ({ getValues: () => { corpoReads++; return cells; } }),
    appendRow(row) { assert.equal(locked, true); cells.push(row); },
    deleteRow(row) { assert.equal(locked, true); cells.splice(row - 1, 1); },
    getRange(row, _column, count) {
      return {
        setValues(values) {
          assert.equal(locked, true);
          cells.splice(row - 1, count, ...values);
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
    ContentService: { createTextOutput: (text) => ({ setMimeType: () => JSON.parse(text) }), MimeType: { JSON: 'json' } },
    PropertiesService: { getScriptProperties: () => ({
      getProperty: (key) => settings.get(key),
      setProperty(key, value) { assert.equal(locked, true); settings.set(key, value); },
    }) },
    SpreadsheetApp: {
      WrapStrategy: { CLIP: 'clip' },
      openById(id) {
        assert.equal(id, 'test-sheet');
        return { getSheetByName: (name) => ({ Blueprints: catalog, corpo })[name] };
      },
      flush() { assert.equal(locked, true); },
    },
    LockService: {
      getScriptLock: () => ({
        tryLock() { assert.equal(locked, false); locked = true; return true; },
        waitLock() { assert.equal(locked, false); locked = true; },
        releaseLock() { assert.equal(locked, true); locked = false; },
      }),
    },
    Utilities: {
      DigestAlgorithm: { SHA_256: 'sha256' },
      Charset: { UTF_8: 'utf8' },
      computeDigest: (algorithm, value) => [...createHash(algorithm).update(value).digest()],
      getUuid: randomUUID,
    },
  });
  for (const name of ['Code.gs', 'BlueprintCatalog.gs', 'ImportBlueprints.gs']) {
    runInContext(readFileSync(new URL(name, import.meta.url), 'utf8'), context, { filename: name });
  }
  return {
    post: (body) => context.doPost({ postData: { contents: JSON.stringify(body) } }),
    writes: () => catalogWrites,
    corpoReads: () => corpoReads,
    setTokens: (tokens) => settings.set('ORGABLUEPRINT_MEMBERS', JSON.stringify(tokens)),
    storedTokens: () => JSON.parse(settings.get('ORGABLUEPRINT_MEMBERS')),
    migrateTokens: () => context.migrateMemberTokensToHashes(),
    normalizeRecipes: (rows, wikiBlueprints) => {
      context.UrlFetchApp = { fetch: () => ({
        getContentText: () => JSON.stringify({ data: wikiBlueprints, links: { next: null } }),
      }) };
      return JSON.parse(JSON.stringify(context.normalizeRecipeRows(rows, context.fetchBlueprintReference())));
    },
  };
}

test('the common deployment imports once and lists the same possessions for a Corpo session', () => {
  const { post, writes } = deployment();
  const payload = { version: 2, blueprints: [{ name: 'Surveyor', category: 'Radar' }], player: 'Ignored' };
  assert.equal(post({ ...payload, token: 'z'.repeat(32) }).code, 'invalid_token');
  assert.deepEqual(post({ ...payload, token: legacyToken }), { ok: true, added: 1, existing: 0, player: 'Aurore' });
  assert.equal(post({ ...payload, token: legacyToken }).added, 0);
  assert.equal(writes(), 1);
  assert.equal(post({ action: 'blueprints_list', token: legacyToken }).ok, true);
  assert.deepEqual(post({ action: 'blueprints_list', token: secondToken }).blueprints,
    [{ name: 'Surveyor', category: 'Radar', count: 1, holders: 'Aurore' }]);
  assert.equal(post({ action: 'blueprints_import', ...payload, token: secondToken }).player, 'Boreal');
  assert.equal(post({ action: 'blueprints_import', ...payload, token: secondToken }).added, 0);
  assert.equal(post({ action: 'blueprints_list', token: secondToken }).blueprints[0].count, 2);
  assert.equal(writes(), 2);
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
    data: { owner_id: 'u_aurore', model: 'Nomad' } };
  assert.deepEqual(post(request).item, { ...request.data, id: request.id });
  assert.equal(post({ ...request, data: { ...request.data, model: 'Changed' } }).item.model, 'Nomad');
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

test('stock deposits merge per authenticated owner, retain thousandths, and survive retries', () => {
  const { post, corpoReads } = deployment();
  const deposit = (token, requestId, extra = {}) => post({
    action: 'stock_deposit', token, requestId: `st_${requestId}`,
    data: { owner: 'Ignored', commodity_uuid: 'gold-id', name: 'Gold', location: 'Orison', quality: 245, scu: 0.123, ...extra },
  });
  const first = '12345678-0000-0000-0000-000000000001';
  const second = '12345678-0000-0000-0000-000000000002';
  const third = '12345678-0000-0000-0000-000000000003';
  const fourth = '12345678-0000-0000-0000-000000000004';
  const reads = corpoReads();
  const firstSaved = deposit(legacyToken, first);
  assert.equal(corpoReads() - reads, 1);
  assert.equal(firstSaved.item.owner, 'Aurore');
  assert.equal(firstSaved.item.scu, 0.123);
  assert.equal(firstSaved.item._deposits, undefined);
  const merged = deposit(legacyToken, second, { location: '  ORISON  ', scu: 0.002 });
  assert.equal(merged.item.id, firstSaved.item.id);
  assert.equal(merged.item.scu, 0.125);
  assert.equal(deposit(legacyToken, first).item.scu, 0.125);
  assert.equal(deposit(secondToken, first).item.owner, 'Boreal');
  assert.equal(deposit(secondToken, first).item.scu, 0.123);
  assert.equal(deposit(legacyToken, third, { quality: 246 }).item.scu, 0.123);
  assert.equal(deposit(legacyToken, fourth, { scu: 0.0001 }).ok, false);
  assert.equal(post({ action: 'list', token: legacyToken, table: 'stock' }).items.length, 3);
  assert.equal(post({ action: 'del', token: secondToken, table: 'stock', id: merged.item.id }).ok, false);
  assert.equal(post({ action: 'del', token: legacyToken, table: 'stock', id: merged.item.id }).ok, true);
  assert.equal(deposit(legacyToken, first).item, null);
  assert.equal(post({ action: 'list', token: legacyToken, table: 'stock' }).items.length, 2);
});

test('migration replaces plaintext tokens and both clients authenticate against SHA-256', () => {
  const { post, migrateTokens, storedTokens, setTokens } = deployment();
  const digest = (token) => 'sha256:' + createHash('sha256').update(token).digest('hex');
  assert.equal(migrateTokens(), 2);
  assert.deepEqual(storedTokens(), { version: 1, hashes: { [digest(legacyToken)]: 'Aurore', [digest(secondToken)]: 'Boreal' } });
  assert.equal(migrateTokens(), 0);
  assert.equal(post({ action: 'me', token: legacyToken }).member.handle, 'Aurore');
  assert.equal(post({ token: secondToken, version: 2, blueprints: [{ name: 'Surveyor', category: 'Radar' }] }).player, 'Boreal');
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
  assert.equal(enrolled.ok, true);
  setTokens({ [legacyToken]: 'Aurore', [rotatedToken]: 'Boreal' });
  assert.equal(post({ action: 'me', token: secondToken }).code, 'invalid_token');
  assert.equal(post({ action: 'me', token: rotatedToken }).member.id, boreal.id);
});

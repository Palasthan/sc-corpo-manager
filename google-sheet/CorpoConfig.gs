const MEMBER_TOKEN_PROPERTY = "ORGABLUEPRINT_MEMBERS";
const SPREADSHEET_ID_PROPERTY = "ORGABLUEPRINT_SPREADSHEET_ID";
const MEMBER_TOKEN_FORMAT = /^[a-zA-Z0-9_-]{32,128}$/;
const MEMBER_HASH_FORMAT = /^sha256:[a-f0-9]{64}$/;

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

function readMemberTokens() {
  const properties = PropertiesService.getScriptProperties();
  return hashMemberTokenRegistry(readMemberTokenRegistry(properties)).hashes;
}

function memberHandleForToken(members, token) {
  if (typeof token !== "string" || !MEMBER_TOKEN_FORMAT.test(token)) return null;
  const hash = memberTokenHash(token);
  if (!Object.prototype.hasOwnProperty.call(members, hash)) return null;
  const handle = members[hash];
  if (typeof handle !== "string" || !handle.trim()) throw new Error("Le pseudo associé au jeton est invalide.");
  return cleanText(handle, 100, true);
}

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

function openCorpoSpreadsheet() {
  const spreadsheetId = PropertiesService.getScriptProperties().getProperty(SPREADSHEET_ID_PROPERTY);
  if (spreadsheetId) return SpreadsheetApp.openById(spreadsheetId);
  const book = SpreadsheetApp.getActiveSpreadsheet();
  if (!book) throw new Error("La propriété " + SPREADSHEET_ID_PROPERTY + " est absente.");
  return book;
}

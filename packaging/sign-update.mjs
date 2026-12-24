import { execFileSync } from 'node:child_process';
import { createHash, createPrivateKey, createPublicKey, sign } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const [version, directory] = process.argv.slice(2);
if (!/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version) || !directory) {
    throw new Error('Usage: node packaging/sign-update.mjs X.Y.Z DIRECTORY');
}
const privateDer = process.env.CORPO_UPDATE_PRIVATE_KEY;
if (!privateDer) throw new Error('CORPO_UPDATE_PRIVATE_KEY est manquant.');
const key = createPrivateKey({ key: Buffer.from(privateDer, 'base64'), format: 'der', type: 'pkcs8' });
const publicKey = createPublicKey(key).export({ format: 'jwk' });
if (publicKey.crv !== 'Ed25519'
    || Buffer.from(publicKey.x, 'base64url').toString('hex') !== process.env.CORPO_UPDATE_PUBLIC_KEY) {
    throw new Error('Les clés Ed25519 de publication ne correspondent pas.');
}

const installer = `CorpoManager-${version}-windows-x64-setup.exe`;
const binary = readFileSync(join(directory, installer));
if (!binary.length || binary.length > 256 * 1024 * 1024) {
    throw new Error('Taille de l’installateur hors limites.');
}
const sha256 = createHash('sha256').update(binary).digest('hex');
const manifest = Buffer.from(JSON.stringify({ version, installer, sha256, size: binary.length }) + '\n');
const signature = sign(null, manifest, key);
writeFileSync(join(directory, 'corpo-manager-update.json'), manifest);
writeFileSync(join(directory, 'corpo-manager-update.sig'), signature);
const id = process.env.CORPO_PACK_ID || 'CorpoManager';
if (!['CorpoManager', 'CorpoManagerTest'].includes(id)) throw new Error('Identifiant invalide');
const feed = JSON.parse(readFileSync(join(directory, 'releases.win.json'), 'utf8'));
const setup = id + '-win-Setup.exe';
const checksums = [sha256 + '  ' + installer];
function describe(file) {
    const bytes = readFileSync(join(directory, file));
    if (!bytes.length || bytes.length > 512 * 1024 * 1024) throw new Error('Taille invalide');
    const hash = createHash('sha256').update(bytes).digest('hex');
    checksums.push(hash + '  ' + file);
    return { sha256: hash, size: bytes.length };
}
for (const asset of feed.Assets) {
    if (asset.Version !== version || asset.PackageId !== id ||
        !['Full', 'Delta'].includes(asset.Type) ||
        asset.FileName !== id + '-' + version + '-' + asset.Type.toLowerCase() + '.nupkg')
        throw new Error('Paquet inattendu');
    const info = describe(asset.FileName);
    if (info.sha256 !== asset.SHA256.toLowerCase() || info.size !== asset.Size)
        throw new Error('Paquet altéré');
}
const full = feed.Assets.find(a => a.Type === 'Full');
const files = JSON.parse(execFileSync(process.platform === 'win32' ? 'python' : 'python3',
    ['packaging/inventory.py', join(directory, full.FileName)],
    { encoding: 'utf8', maxBuffer: 4 * 1024 * 1024, env: { PATH: process.env.PATH, SystemRoot: process.env.SystemRoot } }));
const catalog = Buffer.from(JSON.stringify({
    version, base: feed.Base, installer: setup, ...describe(setup), feed, files,
}));
if (catalog.length > 4 * 1024 * 1024) throw new Error('Catalogue trop volumineux');
writeFileSync(join(directory, 'corpo-velopack.json'), catalog);
writeFileSync(join(directory, 'corpo-velopack.sig'), sign(null, catalog, key));
writeFileSync(join(directory, 'SHA256SUMS.txt'), checksums.join('\n') + '\n');

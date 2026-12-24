import { createHash, createPublicKey, verify } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const [, , tag, directory, name] = process.argv;
const read = file => readFileSync(join(directory, file));
const key = createPublicKey({
    format: 'jwk',
    key: { kty: 'OKP', crv: 'Ed25519', x: Buffer.from(process.env.CORPO_UPDATE_PUBLIC_KEY, 'hex').toString('base64url') },
});
if (name.endsWith('-windows-x64-setup.exe')) {
    const bytes = read('corpo-manager-update.json');
    if (!verify(null, bytes, key, read('corpo-manager-update.sig'))) throw new Error('Signature Inno invalide');
    const info = JSON.parse(bytes);
    const installer = read(name);
    if (tag !== 'v' + info.version || info.installer !== name ||
        name !== 'CorpoManager-' + info.version + '-windows-x64-setup.exe' ||
        bytes.length > 4096 || info.size !== installer.length || info.size <= 0 || info.size > 256 * 1024 * 1024 ||
        createHash('sha256').update(installer).digest('hex') !== info.sha256)
        throw new Error('Installateur historique altéré');
    process.exit(0);
}
const bytes = read('corpo-velopack.json');
if (!verify(null, bytes, key, read('corpo-velopack.sig'))) throw new Error('Signature invalide');
const catalog = JSON.parse(bytes);
const full = catalog.feed.Assets.find(a => a.Type === 'Full');
if (tag !== 'v' + catalog.version || name !== full.FileName ||
    name !== full.PackageId + '-' + catalog.version + '-full.nupkg' ||
    full.PackageId !== (process.env.CORPO_PACK_ID || 'CorpoManager') ||
    createHash('sha256').update(read(name)).digest('hex') !== full.SHA256.toLowerCase())
    throw new Error('Paquet de référence invalide');

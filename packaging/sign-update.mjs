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
writeFileSync(join(directory, 'SHA256SUMS.txt'), `${sha256}  ${installer}\n`);

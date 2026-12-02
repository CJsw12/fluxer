'use strict';

const {createPrivateKey, createPublicKey, sign} = require('node:crypto');
const {readFileSync, realpathSync} = require('node:fs');
const {isAbsolute, join, relative, sep} = require('node:path');

const [version, sha256, platform] = process.argv.slice(2);
if (!/^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][a-z0-9.+-]+)?$/i.test(version ?? '')
    || !/^[0-9a-f]{64}$/.test(sha256 ?? '') || !/^windows-(x86_64|aarch64|x86)$/.test(platform ?? '')) {
    throw new Error('Expected update version, ZIP SHA-256 and Windows platform');
}
const keyPath = process.env.FLUXER_UPDATE_SIGNING_KEY;
if (!keyPath || !isAbsolute(keyPath)) {
    throw new Error('FLUXER_UPDATE_SIGNING_KEY must name an absolute PKCS#8 PEM path outside the repository');
}
const repo = realpathSync(join(__dirname, '..'));
const keyFile = realpathSync(keyPath);
const localPath = relative(repo, keyFile);
if (!isAbsolute(localPath) && localPath !== '..' && !localPath.startsWith('..' + sep)) {
    throw new Error('Store the release signing key outside the repository');
}

const key = createPrivateKey(readFileSync(keyFile));
if (key.asymmetricKeyType !== 'ed25519') {
    throw new Error('The update signing key must be Ed25519');
}
const pubkey = createPublicKey(key).export({type: 'spki', format: 'der'}).subarray(-32).toString('base64');
const source = readFileSync(join(repo, 'fluxer_client/update/src/update_manifest.rs'), 'utf8');
const embeddedKey = process.env.FLUXER_UPDATE_PUBLIC_KEY?.trim() || source.match(/const UPDATE_PUBLIC_KEY: Option<&str>\s*=\s*Some\(\s*"([^"]+)"/)?.[1];
if (pubkey !== embeddedKey) {
    throw new Error('The signing key does not match the public key embedded in the app');
}

const product = 'fluxer-client';
const payload = Buffer.from(`fluxer-update-v1\n${product}\n${platform}\n${version}\n${sha256}\n`, 'utf8');
const signature = sign(null, payload, key).toString('base64');
process.stdout.write(JSON.stringify({product, platform, signature}));

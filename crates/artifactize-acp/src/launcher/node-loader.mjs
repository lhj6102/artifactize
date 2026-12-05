import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { dirname, isAbsolute, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

// The launcher puts `sealedCatalogs` and this program in the verified runtime's argv.
// A pathname is only a lookup hint: the bytes handed to Node must themselves match.
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');
const catalogs = sealedCatalogs.map(([path, expected]) => {
    const bytes = readFileSync(path);
    if (sha256(bytes) !== expected) throw new Error('ACP Node snapshot catalog changed');
    return [dirname(path), new Map(JSON.parse(bytes))];
});

function expectedSource(url) {
    if (!url.startsWith('file:')) throw new Error('ACP Node imports must identify a staged file');
    const path = fileURLToPath(url);
    for (const [root, catalog] of catalogs) {
        const key = relative(root, path);
        if (key === '..' || key.startsWith(`..${sep}`) || isAbsolute(key)) continue;
        const expected = catalog.get(key.split(sep).join('/'));
        if (expected !== undefined) return [path, expected];
    }
    throw new Error('ACP Node import is outside the consented package');
}

registerHooks({
    resolve(specifier, context, nextResolve) {
        const result = nextResolve(specifier, context);
        if (!result.url.startsWith('node:')) expectedSource(result.url);
        return result;
    },
    load(url, context, nextLoad) {
        if (url.startsWith('node:')) return nextLoad(url, context);
        const [path, expected] = expectedSource(url);
        if (context.format === 'addon' || path.endsWith('.node')) {
            throw new Error('Cannot verify a native Node addon as staged source');
        }
        const source = readFileSync(path);
        if (sha256(source) !== expected) throw new Error('ACP Node import changed since consent');
        const format = context.format;
        if (!['module', 'commonjs', 'json', 'module-typescript', 'commonjs-typescript', 'wasm'].includes(format)) {
            throw new Error(`Cannot verify the format of this staged Node import: ${format}`);
        }
        return { format, source, shortCircuit: true };
    },
});

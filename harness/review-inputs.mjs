import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { lstatSync, readFileSync, readdirSync } from 'node:fs';
import { posix } from 'node:path';

function contains(parent, file) {
  return parent === '.' || file === parent || file.startsWith(`${parent}/`);
}

function* regularFiles(directory) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const file = posix.join(directory, entry.name);
    if (entry.isDirectory()) yield* regularFiles(file);
    else if (entry.isFile()) yield file;
  }
}

function isRustTest(file) {
  return contains('tests', file) || (file.startsWith('src/') &&
    (file.endsWith('/tests.rs') || file.split('/').slice(1, -1).includes('tests')));
}

function projectFiles() {
  return [...new Set(execFileSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', '.'],
    { encoding: 'utf8' }).split('\0').filter(Boolean))]
    .filter((file) => lstatSync(file, { throwIfNoEntry: false })?.isFile());
}

function filesFor(layer) {
  if (layer === 'rust-tests') {
    return ['src', 'tests'].filter((dir) => lstatSync(dir, { throwIfNoEntry: false })?.isDirectory())
      .flatMap((dir) => [...regularFiles(dir)]).filter(isRustTest);
  }
  const files = projectFiles();
  switch (layer) {
    case 'rust-production': return files.filter((file) => !isRustTest(file));
    case 'desktop-tests': return files.filter((file) => contains('harness', file) || contains('tests', file));
    case 'desktop-backend': return files.filter((file) => file.endsWith('.rs'));
    case 'desktop-ui': return files.filter((file) => file.startsWith('src/')
      ? file !== 'src/ipc/bindings.ts' && /\.(?:svelte|[cm]?[jt]s)$/.test(file)
      : !file.startsWith('e2e/') && !['.gitignore', 'pnpm-lock.yaml'].includes(file));
    case 'desktop-design': return files.filter((file) => file.startsWith('src/') &&
      /\.(?:svelte|css)$/.test(file));
    default: throw new Error(`Unknown review layer: ${layer}`);
  }
}

function fingerprint(layer, paths) {
  const hash = createHash('sha256');
  for (const file of filesFor(layer).filter((file) => paths.some((path) => contains(path, file))).sort()) {
    hash.update(JSON.stringify(file));
    hash.update(createHash('sha256').update(readFileSync(file)).digest());
  }
  return hash.digest('hex');
}

function check(layer, name, ...reviews) {
  const { artifacts, evals } = JSON.parse(execFileSync('artifactize', ['config', 'graph', '--json'],
    { cwd: process.env.ARTIFACTIZE_WORKSPACE_DIR, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 }));
  const whole = artifacts[name];
  const files = filesFor(layer).map((file) => posix.join(whole.path, file));
  for (const review of reviews) {
    const reviewed = new Set(evals.filter(({ declaration }) => declaration.id === review &&
      declaration.profile.kind === 'agent' && declaration.redAt === 'P1').map(({ target }) => target));
    const parts = whole.parts.filter((name) => reviewed.has(name)).map((name) => artifacts[name]);
    for (const file of files) {
      const owners = parts.filter((part) => (part.select ?? ['.'])
        .some((prefix) => contains(posix.join(part.path, prefix), file)));
      if (owners.length !== 1) {
        process.exitCode = 1;
        console.error(`${file}: expected one ${review} part of ${name}; found ${owners.map(({ name }) => name).join(', ') || 'none'}`);
      }
    }
  }
}

const [operation, layer, ...args] = process.argv.slice(2);
if (operation === 'hash') console.log(fingerprint(layer, args.length ? args : ['.']));
else if (operation === 'check') check(layer, ...args);
else throw new Error(`Unknown review-input operation: ${operation}`);

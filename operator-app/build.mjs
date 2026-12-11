// Offline build for the operator console. Pure node:fs / node:crypto: no
// network, no npm install, no bundler.
//
//   node build.mjs
//
// 1. package.json (and package-lock.json) pin exactly the React and Inter
//    versions recorded in vendor/provenance.json.
// 2. Every vendored file listed in vendor/provenance.json matches its sha512;
//    any mismatch, missing file or symlink stops the build before dist/ is touched.
// 3. src/index.html loads only the allowlisted same-origin assets, with no
//    inline script or style.
// 4. dist/ is written from scratch: index.html and assets/{React bundles,
//    React licenses, Inter woff2 fonts, app.js, api.js, style.css}.

import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const ROOT = path.dirname(fileURLToPath(import.meta.url));

const ASSET_PREFIX = '/operator/assets/';
const SCRIPT_ORDER = Object.freeze([
  { src: `${ASSET_PREFIX}react.production.min.js`, module: false },
  { src: `${ASSET_PREFIX}react-dom.production.min.js`, module: false },
  { src: `${ASSET_PREFIX}app.js`, module: true },
]);
const STYLESHEET = `${ASSET_PREFIX}style.css`;

/** The Inter faces zauth's sign-in page loads, referenced by style.css. */
export const INTER_FONTS = Object.freeze(
  [400, 500, 600, 700].map((weight) => `inter-latin-${weight}-normal.woff2`),
);

// vendor/<path> -> dist/assets/<name>
const VENDOR_OUTPUTS = Object.freeze([
  ['react/react.production.min.js', 'react.production.min.js'],
  ['react/LICENSE', 'react.LICENSE'],
  ['react-dom/react-dom.production.min.js', 'react-dom.production.min.js'],
  ['react-dom/LICENSE', 'react-dom.LICENSE'],
  ...INTER_FONTS.map((name) => [`fontsource-inter/${name}`, name]),
]);
const SOURCE_ASSETS = Object.freeze(['app.js', 'api.js', 'style.css']);

export class BuildError extends Error {}

function fail(message) {
  throw new BuildError(message);
}

function isPlainObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function relative(file) {
  return path.relative(ROOT, file) || file;
}

/** Read a regular file without following a symlink at the final component. */
export function readRegular(file) {
  let stat;
  try {
    stat = fs.lstatSync(file);
  } catch (error) {
    if (error.code === 'ENOENT') fail(`${relative(file)} is missing`);
    throw error;
  }
  if (!stat.isFile()) {
    fail(`${relative(file)} is not a regular file (symlinks are refused)`);
  }
  return fs.readFileSync(file);
}

function readJson(file) {
  try {
    return JSON.parse(readRegular(file).toString('utf8'));
  } catch (error) {
    if (error instanceof BuildError) throw error;
    fail(`${relative(file)} is not valid JSON: ${error.message}`);
  }
}

export function sha512Hex(data) {
  return createHash('sha512').update(data).digest('hex');
}

function sameKeys(a, b) {
  const left = Object.keys(a).sort();
  const right = Object.keys(b).sort();
  return left.length === right.length && left.every((key, index) => key === right[index]);
}

/** package.json and package-lock.json must pin exactly the provenance versions. */
export function checkDependencyPins(pkg, lock, provenance) {
  if (!isPlainObject(provenance) || !isPlainObject(provenance.packages)) {
    fail('vendor/provenance.json has no packages object');
  }
  const packages = provenance.packages;
  const deps = isPlainObject(pkg?.dependencies) ? pkg.dependencies : {};
  if (!sameKeys(deps, packages)) {
    fail(
      `package.json dependencies (${Object.keys(deps).sort().join(', ')}) differ from ` +
        `vendor/provenance.json packages (${Object.keys(packages).sort().join(', ')})`,
    );
  }
  for (const field of ['devDependencies', 'optionalDependencies', 'peerDependencies']) {
    for (const name of Object.keys(isPlainObject(pkg[field]) ? pkg[field] : {})) {
      if (Object.hasOwn(packages, name)) {
        fail(`package.json ${field} must not list ${name}; it is vendored`);
      }
    }
  }
  const lockPackages = isPlainObject(lock?.packages) ? lock.packages : {};
  const lockRoot = isPlainObject(lockPackages['']) ? lockPackages[''] : {};
  const lockDeps = isPlainObject(lockRoot.dependencies) ? lockRoot.dependencies : {};
  for (const [name, entry] of Object.entries(packages)) {
    if (!isPlainObject(entry) || typeof entry.version !== 'string') {
      fail(`vendor/provenance.json ${name} has no version`);
    }
    if (deps[name] !== entry.version) {
      fail(`package.json pins ${name}@${deps[name]} but vendor/provenance.json has ${entry.version}`);
    }
    if (lockDeps[name] !== entry.version) {
      fail(`package-lock.json root pins ${name}@${lockDeps[name]} but vendor/provenance.json has ${entry.version}`);
    }
    const locked = lockPackages[`node_modules/${name}`];
    if (!isPlainObject(locked)) {
      fail(`package-lock.json has no node_modules/${name} entry`);
    }
    if (locked.version !== entry.version) {
      fail(`package-lock.json locks ${name}@${locked.version} but vendor/provenance.json has ${entry.version}`);
    }
    if (locked.integrity !== entry.integrity) {
      fail(`package-lock.json integrity for ${name} differs from vendor/provenance.json`);
    }
    if (locked.resolved !== entry.tarball) {
      fail(`package-lock.json tarball for ${name} differs from vendor/provenance.json`);
    }
  }
}

/**
 * Hash every file listed in provenance against its recorded sha512.
 * Returns a Map of vendor-relative path -> verified bytes.
 */
export function verifyVendor(vendorDir, provenance) {
  if (!isPlainObject(provenance) || !isPlainObject(provenance.packages)) {
    fail('vendor/provenance.json has no packages object');
  }
  const verified = new Map();
  for (const [name, entry] of Object.entries(provenance.packages)) {
    if (!/^sha512-[A-Za-z0-9+/]+=*$/.test(entry?.integrity ?? '')) {
      fail(`vendor/provenance.json ${name} has no sha512 npm integrity`);
    }
    // A scoped package (@scope/name) is vendored under its plain `dir`.
    const dir = entry.dir === undefined ? name : entry.dir;
    if (typeof dir !== 'string' || !/^[a-z0-9-]+$/.test(dir)) {
      fail(`vendor/provenance.json ${name} has no safe vendor directory`);
    }
    if (!Array.isArray(entry.files) || entry.files.length === 0) {
      fail(`vendor/provenance.json ${name} lists no files`);
    }
    for (const file of entry.files) {
      const rel = file?.path;
      if (typeof rel !== 'string' || !/^[a-z0-9-]+\/[A-Za-z0-9.-]+$/.test(rel) || rel.split('/').includes('..')) {
        fail(`vendor/provenance.json ${name} lists an unsafe path ${JSON.stringify(rel)}`);
      }
      if (!rel.startsWith(`${dir}/`)) {
        fail(`vendor/provenance.json ${name} lists ${rel} outside vendor/${dir}/`);
      }
      if (typeof file.sha512 !== 'string' || !/^[0-9a-f]{128}$/.test(file.sha512)) {
        fail(`vendor/provenance.json ${rel} has no sha512 hex digest`);
      }
      if (verified.has(rel)) {
        fail(`vendor/provenance.json lists ${rel} twice`);
      }
      const data = readRegular(path.join(vendorDir, rel));
      const actual = sha512Hex(data);
      if (actual !== file.sha512) {
        fail(`vendor/${rel} sha512 mismatch: expected ${file.sha512}, got ${actual}`);
      }
      verified.set(rel, data);
    }
  }
  for (const [rel] of VENDOR_OUTPUTS) {
    if (!verified.has(rel)) {
      fail(`vendor/provenance.json does not cover vendor/${rel}`);
    }
  }
  return verified;
}

/** index.html: the fixed asset references, in order, and no inline script or style. */
export function checkIndexHtml(html) {
  if (!/<div id="?root"?>\s*<\/div>/.test(html)) {
    fail('src/index.html has no <div id="root"></div>');
  }
  if (/<style\b/i.test(html)) fail('src/index.html contains a <style> element');
  if (/\sstyle\s*=/i.test(html)) fail('src/index.html contains a style attribute');
  if (/\son[a-z]+\s*=/i.test(html)) fail('src/index.html contains an inline event handler');
  if (/javascript:/i.test(html)) fail('src/index.html contains a javascript: URL');

  const openings = html.match(/<script\b/gi) ?? [];
  const scripts = [...html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script\s*>/gi)];
  if (openings.length !== scripts.length) fail('src/index.html has an unterminated <script>');
  if (scripts.length !== SCRIPT_ORDER.length) {
    fail(`src/index.html must load exactly ${SCRIPT_ORDER.length} scripts`);
  }
  scripts.forEach(([, attributes, body], index) => {
    const expected = SCRIPT_ORDER[index];
    if (body.trim() !== '') fail('src/index.html contains an inline script');
    const src = /\ssrc="([^"]*)"/.exec(attributes)?.[1];
    if (src !== expected.src) {
      fail(`src/index.html script ${index + 1} must be ${expected.src}, found ${src ?? 'no src'}`);
    }
    const isModule = /\stype="module"/.test(attributes);
    if (isModule !== expected.module) {
      fail(`src/index.html ${expected.src} must ${expected.module ? '' : 'not '}be type="module"`);
    }
  });
  const csp = /<meta http-equiv="Content-Security-Policy" content="([^"]*)">/.exec(html)?.[1];
  if (csp === undefined) fail('src/index.html has no Content-Security-Policy meta');
  for (const directive of ["default-src 'none'", "script-src 'self'", "style-src 'self'", "font-src 'self'", "connect-src 'self'"]) {
    if (!csp.split(';').map((part) => part.trim()).includes(directive)) {
      fail(`src/index.html Content-Security-Policy lacks ${directive}`);
    }
  }
  if (!new RegExp(`<link rel="stylesheet" href="${STYLESHEET}">`).test(html)) {
    fail(`src/index.html must link the stylesheet ${STYLESHEET}`);
  }
  const allowed = new Set([STYLESHEET, ...SCRIPT_ORDER.map((script) => script.src)]);
  for (const [, , value] of html.matchAll(/\s(src|href)="([^"]*)"/gi)) {
    if (!allowed.has(value)) fail(`src/index.html references ${value}, which is not an allowlisted asset`);
  }
}

/**
 * style.css may load only the vendored Inter faces, by ./<file> url(): no
 * @import, no other url() and no absolute URL text. Every face is used.
 */
export function checkStyles(css) {
  if (/@import\b/i.test(css)) fail('style.css uses @import');
  if (/[a-z][a-z0-9+.-]*:\/\//i.test(css)) fail('style.css contains an absolute URL');
  const used = new Set();
  for (const [, , url] of css.matchAll(/\burl\(\s*(['"]?)(.*?)\1\s*\)/gi)) {
    const name = url.startsWith('./') ? url.slice(2) : null;
    if (name === null || !INTER_FONTS.includes(name)) {
      fail(`style.css references ${url}; only ./<vendored Inter woff2> is allowed`);
    }
    used.add(name);
  }
  for (const name of INTER_FONTS) {
    if (!used.has(name)) fail(`style.css does not load ${name}`);
  }
}

/** app.js may import only ./api.js; api.js imports nothing; no absolute URLs in either. */
export function checkModules(sources) {
  const allowedImports = { 'app.js': ['./api.js'], 'api.js': [] };
  for (const [name, text] of Object.entries(sources)) {
    if (/\bimport\s*\(/.test(text)) fail(`${name} uses a dynamic import`);
    if (/\bhttps?:\/\//i.test(text)) fail(`${name} contains an absolute URL`);
    const specifiers = [
      ...[...text.matchAll(/^\s*(?:import|export)\b[^'";]*?\bfrom\s*['"]([^'"]+)['"]/gm)].map((m) => m[1]),
      ...[...text.matchAll(/^\s*import\s*['"]([^'"]+)['"]/gm)].map((m) => m[1]),
    ];
    for (const specifier of specifiers) {
      if (!allowedImports[name].includes(specifier)) {
        fail(`${name} imports ${specifier}; only ${allowedImports[name].join(', ') || 'nothing'} is allowed`);
      }
    }
  }
}

function writeOutputs(root, outputs) {
  const staging = fs.mkdtempSync(path.join(root, '.dist-'));
  try {
    fs.mkdirSync(path.join(staging, 'assets'));
    for (const [rel, data] of outputs) {
      const target = path.join(staging, rel);
      fs.writeFileSync(target, data, { flag: 'wx', mode: 0o644 });
      if (!readRegular(target).equals(data)) fail(`dist/${rel} was not written correctly`);
    }
    const dist = path.join(root, 'dist');
    fs.rmSync(dist, { recursive: true, force: true });
    fs.renameSync(staging, dist);
    fs.chmodSync(dist, 0o755);
  } catch (error) {
    fs.rmSync(staging, { recursive: true, force: true });
    throw error;
  }
}

export function build(root = ROOT) {
  const vendorDir = path.join(root, 'vendor');
  const assetsDir = path.join(root, 'src', 'assets');
  const provenance = readJson(path.join(vendorDir, 'provenance.json'));
  checkDependencyPins(
    readJson(path.join(root, 'package.json')),
    readJson(path.join(root, 'package-lock.json')),
    provenance,
  );
  const vendored = verifyVendor(vendorDir, provenance);

  const html = readRegular(path.join(root, 'src', 'index.html'));
  checkIndexHtml(html.toString('utf8'));
  const sources = new Map(SOURCE_ASSETS.map((name) => [name, readRegular(path.join(assetsDir, name))]));
  checkModules({ 'app.js': sources.get('app.js').toString('utf8'), 'api.js': sources.get('api.js').toString('utf8') });
  checkStyles(sources.get('style.css').toString('utf8'));

  // Everything is verified; only now is dist/ replaced.
  const outputs = [['index.html', html]];
  for (const [rel, name] of VENDOR_OUTPUTS) outputs.push([`assets/${name}`, vendored.get(rel)]);
  for (const [name, data] of sources) outputs.push([`assets/${name}`, data]);
  writeOutputs(root, outputs);
  return outputs.map(([rel, data]) => ({ path: `dist/${rel}`, bytes: data.length }));
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    for (const { path: rel, bytes } of build()) {
      console.log(`wrote ${rel} (${bytes} bytes)`);
    }
    console.log('vendor integrity verified against vendor/provenance.json');
  } catch (error) {
    console.error(`build failed: ${error.message}`);
    process.exitCode = 1;
  }
}

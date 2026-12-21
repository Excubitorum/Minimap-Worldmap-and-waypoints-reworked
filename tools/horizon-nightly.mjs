#!/usr/bin/env node
// horizon-nightly: keeps Horizon native mods current with the weekly Nightly.
// Node 18 or newer, no packages. Settings: horizon-nightly.json at the repository root.
//
//   node tools/horizon-nightly.mjs latest  [--horizon <sha>]
//       The current Nightly: its commit, name and the Rust toolchain its SDK wants.
//   node tools/horizon-nightly.mjs status  [--horizon <sha>] [--mod <id>]...
//       For each mod: does it fit that build, and does its registry lock agree with the game's?
//       A mod that fits and agrees needs nothing: the launcher carries it forward as it is.
//   node tools/horizon-nightly.mjs update  [--horizon <sha>] [--mod <id>]... [--force] [--skip-check]
//       Moves the mods that need it (all named ones with --force): pin, `=` pins of crates the
//       game also uses, registry lock, patch version; then packs (uses.json) and checks them.
//   node tools/horizon-nightly.mjs release [--plan] [--dry-run] [--tag <tag>]
//       Publishes a GitHub release for every mod whose version has no tag yet (needs `gh`).
//       --plan only names them (and, with --github-output, the Rust toolchains they need).
//   node tools/horizon-nightly.mjs install [--mod <id>]... [--to <folder>] [--dry-run]
//       Copies the packed mods into Horizon's horizon-native-mods folder; replaced files are
//       moved to target/replaced-mods/.
//
// Common options: --horizon <sha> with --name <name> (another build than the current Nightly),
// --github-output (write step outputs), --summary <file> (append Markdown),
// --report <file> (update: write the Markdown report), --game-lock <file> (use this game
// Cargo.lock instead of fetching it), --no-assemble (use an already assembled project).
// Exit codes: 0 done, 1 a mod failed or needs work that couldn't be done, 2 usage or other error.
//
// horizon-nightly.json (every key but "mods" and "dir" is optional):
//   "tag":  release tag, default "v{version}" for one mod and "{id}-v{version}" for several
//   "mods": [{ "dir": "<folder with horizon-mod.toml, Cargo.toml and Cargo.lock>",
//     "uses": "<where the repository keeps a copy of the package's uses.json>",
//     "usesOverrides": { "<item id>": { "<key>": <value, or null to drop it> } },
//     "project": "<folder Cargo and cargo horizon-mod run in>", "assemble": [<command making it>],
//     "cargoToml": "<the mod crate's Cargo manifest>", "lock": "<its registry lock>",
//     "versionFiles": [<more files carrying the version>],
//     "package": { "run": [<command>], "cwd": ".", "file": "target/{id}-{version}.hmod" },
//         (default: `cargo horizon-mod build`, --wasm without [native], in "project")
//     "repin": true, "bump": true, "release": true }]
// The registry lock keeps the form it has: Cargo's full lock, or only the mod's own crates.
import { readFileSync, writeFileSync, existsSync, mkdirSync, copyFileSync, renameSync, readdirSync, appendFileSync } from 'node:fs';
import { join, dirname, resolve, relative, basename } from 'node:path';
import { spawnSync } from 'node:child_process';
import { inflateRawSync } from 'node:zlib';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { homedir } from 'node:os';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const HORIZON = 'horizon-rust/horizon';

// ---------- arguments and settings ----------

function parseArgs(argv) {
  const [command, ...rest] = argv;
  const opts = { command, mods: [] };
  const flags = new Set(['force', 'skip-check', 'dry-run', 'github-output', 'no-assemble', 'plan']);
  for (let i = 0; i < rest.length; i++) {
    const a = rest[i];
    if (!a.startsWith('--')) throw usage(`unexpected argument ${a}`);
    const key = a.slice(2);
    if (flags.has(key)) { opts[key] = true; continue; }
    const value = rest[++i];
    if (value === undefined) throw usage(`${a} needs a value`);
    if (key === 'mod') opts.mods.push(value);
    else opts[key] = value;
  }
  if (opts.horizon === '') delete opts.horizon;
  return opts;
}

function usage(message) {
  const e = new Error(`${message}\nusage: node tools/horizon-nightly.mjs latest|status|update|release|install [options] (see the file's header)`);
  e.code = 2;
  return e;
}

function loadSettings() {
  const path = join(ROOT, 'horizon-nightly.json');
  const raw = existsSync(path) ? JSON.parse(readFileSync(path, 'utf8').replace(/^\uFEFF/, '')) : {};
  const list = raw.mods ?? [{ dir: '.' }];
  const mods = list.map((m) => {
    const dir = m.dir ?? '.';
    const project = m.project ?? dir;
    return {
      dir,
      project,
      assemble: m.assemble ?? null,
      cargoToml: m.cargoToml ?? join(dir, 'Cargo.toml'),
      lock: m.lock ?? join(dir, 'Cargo.lock'),
      versionFiles: m.versionFiles ?? [],
      uses: m.uses ?? null,
      usesOverrides: m.usesOverrides ?? {},
      repin: m.repin ?? true,
      bump: m.bump ?? true,
      release: m.release ?? true,
      package: {
        // The default: `cargo horizon-mod build`, with --wasm for a mod without a [native] table.
        run: m.package?.run ?? null,
        cwd: m.package?.cwd ?? (m.package ? '.' : project),
        file: m.package?.file ?? join(project, 'target', 'horizon-mod', '{id}.hmod'),
      },
    };
  });
  const tag = raw.tag ?? (mods.length === 1 ? 'v{version}' : '{id}-v{version}');
  return { mods, tag };
}

// ---------- small helpers ----------

const abs = (p) => resolve(ROOT, p);
const readText = (p) => readFileSync(abs(p), 'utf8').replace(/^\uFEFF/, '');

/** Edits a text file with LF line ends and writes it back with the line ends it had. */
function editText(p, fn) {
  const before = readText(p);
  const crlf = before.includes('\r\n');
  const after = fn(before.replace(/\r\n/g, '\n'));
  const out = crlf ? after.replace(/\n/g, '\r\n') : after;
  if (out !== before) writeFileSync(abs(p), out);
  return out !== before;
}

function run(cmd, args, cwd, { allowFail = false } = {}) {
  const r = spawnSync(cmd, args, { cwd: abs(cwd), encoding: 'utf8', maxBuffer: 256 << 20 });
  if (r.error) {
    if (allowFail) return { code: 127, out: String(r.error.message) };
    throw new Error(`${cmd}: ${r.error.message}`);
  }
  const out = `${r.stdout ?? ''}${r.stderr ?? ''}`.trim();
  if (r.status !== 0 && !allowFail) throw new Error(`${[cmd, ...args].join(' ')} failed (${r.status}):\n${tail(out)}`);
  return { code: r.status, out };
}

const tail = (text, lines = 40) => text.split('\n').slice(-lines).join('\n');
const fmt = (s) => s.replace(/\{(\w+)\}/g, (_, k) => fmt.vars[k] ?? `{${k}}`);
fmt.vars = {};

function githubOutput(values) {
  const file = process.env.GITHUB_OUTPUT;
  if (!file) return;
  for (const [k, v] of Object.entries(values)) {
    const text = String(v);
    if (text.includes('\n')) appendFileSync(file, `${k}<<__EOF__\n${text}\n__EOF__\n`);
    else appendFileSync(file, `${k}=${text}\n`);
  }
}

async function http(url, kind = 'text') {
  const headers = { 'user-agent': 'horizon-nightly' };
  const token = process.env.GH_TOKEN || process.env.GITHUB_TOKEN;
  if (token && url.startsWith('https://api.github.com/')) headers.authorization = `Bearer ${token}`;
  if (url.startsWith('https://api.github.com/')) headers.accept = 'application/vnd.github+json';
  const r = await fetch(url, { headers });
  if (!r.ok) throw new Error(`${url}: HTTP ${r.status}`);
  return kind === 'json' ? r.json() : r.text();
}

// ---------- the mod's manifest ----------

/** A TOML table header line: `[a.b]` or `[[a.b]]`, maybe with a comment. */
const HEADER = /^\[{1,2}\s*[\w.\-" ]+\s*\]{1,2}\s*(#.*)?$/;

/** The text of a TOML table `[name]` up to the next table header. */
function table(text, name) {
  const lines = text.split('\n');
  const start = lines.findIndex((l) => HEADER.test(l.trim()) && l.trim().replace(/\s*#.*$/, '') === `[${name}]`);
  if (start < 0) return null;
  let end = start + 1;
  while (end < lines.length && !HEADER.test(lines[end].trim())) end++;
  return { start, end, text: lines.slice(start + 1, end).join('\n') };
}

/** Everything before the first table header: the top-level keys. */
function topLevel(text) {
  const lines = text.split('\n');
  const at = lines.findIndex((l) => HEADER.test(l.trim()));
  return at < 0 ? text : lines.slice(0, at).join('\n');
}

function readManifest(m) {
  const text = readText(join(m.dir, 'horizon-mod.toml')).replace(/\r\n/g, '\n');
  const top = topLevel(text);
  const nativeTable = table(text, 'native');
  const native = nativeTable?.text ?? '';
  return {
    // A mod without a [native] table ships as mod.wasm, built against Cargo.toml's sdk.
    native: Boolean(nativeTable),
    id: /^id\s*=\s*"([^"]+)"/m.exec(top)?.[1],
    name: /^name\s*=\s*"([^"]+)"/m.exec(top)?.[1],
    version: /^version\s*=\s*"([^"]+)"/m.exec(top)?.[1],
    pin: /^horizon\s*=\s*"([0-9a-f]{40})"/m.exec(native)?.[1],
    game: /^game\s*=\s*"([^"]+)"/m.exec(native)?.[1],
    // These reach into the game itself: such a mod is made for exactly one build.
    exact: /^\s*\[\[native\.(mixin|module|loop|bridge)\]\]/m.test(text),
  };
}

function cratePackageName(m) {
  const t = table(readText(m.cargoToml).replace(/\r\n/g, '\n'), 'package');
  return t && /^name\s*=\s*"([^"]+)"/m.exec(t.text)?.[1];
}

function setPin(m, sha) {
  return editText(join(m.dir, 'horizon-mod.toml'), (text) => {
    const lines = text.split('\n');
    const t = table(text, 'native');
    if (!t) throw new Error(`${m.dir}/horizon-mod.toml has no [native] table`);
    for (let i = t.start + 1; i < t.end; i++) lines[i] = lines[i].replace(/^(\s*horizon\s*=\s*")[0-9a-f]{40}(")/, `$1${sha}$2`);
    return lines.join('\n');
  });
}

function bumpPatch(v) {
  const p = /^(\d+)\.(\d+)\.(\d+)/.exec(v);
  if (!p) throw new Error(`can't bump version ${v}`);
  return `${p[1]}.${p[2]}.${Number(p[3]) + 1}`;
}

/** Writes `next` where `file` keeps the mod's version: the manifest, a Cargo manifest or a lock. */
function setVersion(file, from, next, names) {
  return editText(file, (text) => {
    if (basename(file) === 'horizon-mod.toml') {
      const head = topLevel(text);
      return head.replace(new RegExp(`^(version\\s*=\\s*")${esc(from)}(")`, 'm'), `$1${next}$2`) + text.slice(head.length);
    }
    if (/\.lock$/.test(file)) {
      return text.replace(/(\[\[package\]\]\n)([\s\S]*?)(?=\n\n|\n?$)/g, (all, h, body) => {
        const name = /^name = "([^"]+)"/m.exec(body)?.[1];
        if (!names.has(name) || /^source = /m.test(body)) return all;
        return h + body.replace(new RegExp(`^version = "${esc(from)}"`, 'm'), `version = "${next}"`);
      });
    }
    const lines = text.split('\n');
    const t = table(text, 'package');
    if (!t) return text;
    for (let i = t.start + 1; i < t.end; i++) lines[i] = lines[i].replace(new RegExp(`^(\\s*version\\s*=\\s*")${esc(from)}(")`), `$1${next}$2`);
    return lines.join('\n');
  });
}

const esc = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

// ---------- Cargo.lock ----------

function parseLock(text) {
  const norm = text.replace(/\r\n/g, '\n');
  const parts = norm.split(/\n\[\[package\]\]\n/);
  const head = parts[0].replace(/\s+$/, '');
  const pkgs = parts.slice(1).map((raw) => {
    const body = raw.replace(/\s+$/, '');
    const get = (k) => new RegExp(`^${k} = "([^"]*)"`, 'm').exec(body)?.[1];
    const d = /^dependencies = \[\n([\s\S]*?)\n\]/m.exec(body);
    const deps = d ? d[1].split('\n').map((l) => l.trim().replace(/,$/, '').replace(/^"|"$/g, '')).filter(Boolean) : [];
    return { name: get('name'), version: get('version'), source: get('source'), deps, body };
  });
  return { head, pkgs };
}

/** Cargo lets one version live per semver-compatible range: this is that range. */
function compat(v) {
  const [major, minor, patch] = v.split(/[.+-]/);
  if (major !== '0') return major;
  return minor !== '0' ? `0.${minor}` : `0.0.${patch}`;
}

const isRegistry = (p) => /^(registry|sparse)\+/.test(p.source ?? '');
const key = (p) => `${p.name}@${compat(p.version)}`;

/** The registry packages the mod reaches through its own dependencies. The launcher builds the
 *  mod in a workspace of its own where the SDK's crates (path packages) resolve against the
 *  game's lock, so what is reached only through them takes the game's versions anyway; what the
 *  mod reaches itself must agree with those versions, or Cargo's unification moves it and the
 *  launcher refuses the build (launcher/src/native_mods/registry_lock.rs). */
function ownPackages(pkgs, rootName) {
  const root = pkgs.find((p) => !p.source && p.name === rootName);
  if (!root) return pkgs.filter(isRegistry);
  const byName = new Map();
  for (const p of pkgs) byName.set(p.name, [...(byName.get(p.name) ?? []), p]);
  const seen = new Set();
  const out = [];
  const visit = (p) => {
    const k = `${p.name} ${p.version}`;
    if (seen.has(k)) return;
    seen.add(k);
    if (isRegistry(p)) out.push(p);
    for (const d of p.deps) {
      const [name, version] = d.split(' ');
      const found = byName.get(name) ?? [];
      const t = version ? found.find((c) => c.version === version) : found[0];
      if (t && t.source) visit(t);
    }
  };
  visit(root);
  return out;
}

/** Crates the mod reaches itself that the game locks at another version of the same range. */
function lockMismatches(modText, gameText, rootName) {
  const game = new Map(parseLock(gameText).pkgs.filter(isRegistry).map((p) => [key(p), p]));
  const out = [];
  for (const p of ownPackages(parseLock(modText).pkgs, rootName)) {
    const g = game.get(key(p));
    if (g && g.version !== p.version) out.push({ name: p.name, mod: p.version, game: g.version });
  }
  return out;
}

/** The mod's lock with every crate the game locks taken at the game's version: Cargo keeps the
 *  versions a lock holds, so resolving from this gives the game's versions where they fit and
 *  drops what the mod doesn't use. */
function seedLock(modText, gameText) {
  const mod = parseLock(modText);
  const game = parseLock(gameText).pkgs.filter(isRegistry);
  const gameKeys = new Set(game.map(key));
  const all = [...mod.pkgs.filter((p) => !isRegistry(p) || !gameKeys.has(key(p))), ...game];
  const byName = new Map();
  for (const p of all) byName.set(p.name, [...(byName.get(p.name) ?? []), p]);
  const rewrite = (p) => {
    if (!p.deps.length) return p.body;
    const deps = p.deps.map((d) => {
      const [name, version] = d.split(' ');
      const found = byName.get(name) ?? [];
      if (found.length === 1) return name;
      const match = version && found.find((c) => compat(c.version) === compat(version));
      return match ? `${name} ${match.version}` : d;
    });
    return p.body.replace(/^dependencies = \[\n[\s\S]*?\n\]/m, `dependencies = [\n${deps.map((d) => ` "${d}",`).join('\n')}\n]`);
  };
  all.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : a.version < b.version ? -1 : 1));
  return `${mod.head}\n\n${all.map((p) => `[[package]]\n${rewrite(p)}`).join('\n\n')}\n`;
}

/** Whether a lock carries the SDK's path packages (Cargo's full lock) or only the mod's own
 *  registry packages (the launcher's registry dependency lock, as `horizon-launcher native-lock`
 *  writes it). An update keeps the form the repository uses. */
const hasSdkPackages = (text, rootName) => parseLock(text).pkgs.some((p) => !p.source && p.name !== rootName);

/** Cargo's full lock cut down to the launcher's form: the mod's root and the registry packages
 *  it reaches itself. */
function registryOnly(text, rootName) {
  const lock = parseLock(text);
  const root = lock.pkgs.find((p) => !p.source && p.name === rootName);
  if (!root) return text;
  const keep = [root, ...ownPackages(lock.pkgs, rootName)];
  const byName = new Map();
  for (const p of keep) byName.set(p.name, [...(byName.get(p.name) ?? []), p]);
  const body = (p) => {
    const deps = p.deps.filter((d) => {
      const [name, version] = d.split(' ');
      return (byName.get(name) ?? []).some((c) => !version || c.version === version);
    }).map((d) => {
      const [name, version] = d.split(' ');
      return byName.get(name).length === 1 ? name : `${name} ${version}`;
    });
    const without = p.body.replace(/\ndependencies = \[\n[\s\S]*?\n\]/m, '');
    return deps.length ? `${without}\ndependencies = [\n${deps.map((d) => ` "${d}",`).join('\n')}\n]` : without;
  };
  keep.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : a.version < b.version ? -1 : 1));
  return `${lock.head}\n\n${keep.map((p) => `[[package]]\n${body(p)}`).join('\n\n')}\n`;
}

/** `=x.y.z` requirements on crates the game locks follow the game's version in the same range. */
function alignExactPins(m, gameText) {
  const game = parseLock(gameText).pkgs.filter(isRegistry);
  const changes = [];
  editText(m.cargoToml, (text) => text.replace(
    /^(\s*([A-Za-z0-9_-]+)\s*=\s*(?:\{[^}\n]*?\bversion\s*=\s*)?")=(\d[^"]*)(")/gm,
    (all, pre, name, version, post) => {
      const g = game.filter((p) => p.name === name && compat(p.version) === compat(version));
      if (g.length !== 1 || g[0].version === version) return all;
      changes.push(`${name} =${version} → =${g[0].version}`);
      return `${pre}=${g[0].version}${post}`;
    },
  ));
  return changes;
}

const gameLocks = new Map();
async function gameLock(sha, opts) {
  if (opts['game-lock']) return readFileSync(resolve(opts['game-lock']), 'utf8');
  if (!gameLocks.has(sha)) gameLocks.set(sha, await http(`https://raw.githubusercontent.com/${HORIZON}/${sha}/Cargo.lock`));
  return gameLocks.get(sha);
}

// ---------- packages ----------

/** One file out of a zip archive (stored or deflated), or null. */
function zipEntry(buf, name) {
  let eocd = -1;
  for (let i = buf.length - 22; i >= Math.max(0, buf.length - 65557); i--) {
    if (buf.readUInt32LE(i) === 0x06054b50) { eocd = i; break; }
  }
  if (eocd < 0) throw new Error('not a zip archive');
  let off = buf.readUInt32LE(eocd + 16);
  for (let n = buf.readUInt16LE(eocd + 10); n > 0; n--) {
    if (buf.readUInt32LE(off) !== 0x02014b50) throw new Error('bad zip central directory');
    const method = buf.readUInt16LE(off + 10), size = buf.readUInt32LE(off + 20);
    const nameLen = buf.readUInt16LE(off + 28), extra = buf.readUInt16LE(off + 30), comment = buf.readUInt16LE(off + 32);
    const local = buf.readUInt32LE(off + 42);
    if (buf.toString('utf8', off + 46, off + 46 + nameLen) === name) {
      const start = local + 30 + buf.readUInt16LE(local + 26) + buf.readUInt16LE(local + 28);
      const data = buf.subarray(start, start + size);
      if (method === 0) return data;
      if (method === 8) return inflateRawSync(data);
      throw new Error(`zip entry ${name}: compression ${method}`);
    }
    off += 46 + nameLen + extra + comment;
  }
  return null;
}

function packageFile(m, man) {
  fmt.vars = { id: man.id, version: man.version };
  return fmt(m.package.file);
}

function pack(m, man) {
  const cmd = m.package.run ?? ['cargo', 'horizon-mod', 'build', ...(man.native ? [] : ['--wasm'])];
  const r = run(cmd[0], cmd.slice(1), m.package.cwd);
  const file = packageFile(m, man);
  if (!existsSync(abs(file))) throw new Error(`${cmd.join(' ')} made no ${file}`);
  return { file, out: r.out };
}

/** `cargo horizon-mod check`: compiles the mod against its pinned build's SDK, for the host and
 *  for wasm32. A toolchain without the wasm32 target (the launcher's own Rust) only skips that part.
 *  This is what tells whether the code still builds: `fits` judges by names and can't. */
function compileCheck(m) {
  const r = run('cargo', ['horizon-mod', 'check'], m.project, { allowFail: true });
  if (r.code === 0) return null;
  if (/cargo check for wasm32-unknown-unknown failed/.test(r.out) && /wasm32-unknown-unknown` target may not be installed/.test(r.out)) {
    return 'compiles for the host; the wasm32 check was skipped (this toolchain has no wasm32-unknown-unknown target)';
  }
  const errors = r.out.split('\n').filter((l) => /^error/.test(l) || /^\s+--> /.test(l));
  throw new Error(`it doesn't compile against this build:\n${tail(errors.length ? errors.join('\n') : r.out, 40)}`);
}

/** The Horizon build whose SDK the mod is built with: [native] horizon, else Cargo.toml's sdk. */
function sdkRev(m, man) {
  if (man.pin) return man.pin;
  const text = existsSync(abs(m.cargoToml)) ? readText(m.cargoToml) : '';
  return /^\s*sdk\s*=\s*"([0-9a-f]{40})"/m.exec(text)?.[1];
}

/** Writes the package's uses.json where the repository keeps a copy, with its overrides. */
function keepUses(m, file) {
  const data = zipEntry(readFileSync(abs(file)), 'uses.json');
  if (!data) throw new Error(`${file} carries no uses.json`);
  let text = data.toString('utf8');
  if (Object.keys(m.usesOverrides).length) {
    const doc = JSON.parse(text);
    for (const e of doc.entries ?? []) {
      for (const [k, v] of Object.entries(m.usesOverrides[e.id] ?? {})) {
        if (v === null) delete e[k];
        else e[k] = v;
      }
    }
    text = `${JSON.stringify(doc, null, 2)}\n`;
  }
  const items = JSON.parse(text).entries?.length ?? 0;
  if (!existsSync(abs(m.uses))) {
    writeFileSync(abs(m.uses), text);
    return { changed: true, items };
  }
  return { changed: editText(m.uses, () => text.replace(/\r\n/g, '\n')), items };
}

// ---------- the checks ----------

function assemble(m, opts) {
  if (m.assemble && !opts['no-assemble']) run(m.assemble[0], m.assemble.slice(1), '.');
}

/** `cargo horizon-mod fits [<package>] --build <sha>`: on the package when given (what players
 *  get, with its uses.json), else on the mod's source. */
function fits(m, sha, file) {
  const args = ['horizon-mod', 'fits', ...(file ? [abs(file)] : []), '--build', sha];
  const r = run('cargo', args, m.project, { allowFail: true });
  if (r.code === 127) return { state: 'unknown', detail: 'cargo horizon-mod is not installed' };
  const lines = r.out.split('\n');
  const at = lines.findIndex((l) => !/^\s/.test(l) && l.includes(sha.slice(0, 7)) && /\s(made for|fits|does not fit)/.test(l));
  if (at < 0) return { state: 'unknown', detail: tail(r.out, 12) };
  const state = /(made for|fits|does not fit)/.exec(lines[at])[1];
  const detail = [lines[at].trim(), ...lines.slice(at + 1).filter((l) => /^\s/.test(l)).map((l) => l.trim())].join('\n');
  return { state, detail };
}

async function inspect(m, target, opts) {
  const man = readManifest(m);
  // A wasm mod runs on every build that has its API version: nothing to move with a Nightly.
  if (!man.native) return { m, man, fit: { state: 'wasm', detail: '' }, lock: [], reasons: [] };
  assemble(m, opts);
  let fit;
  try {
    fit = fits(m, target.sha, pack(m, man).file);
  } catch (e) {
    fit = { state: 'unknown', detail: `packing failed: ${tail(e.message, 12)}` };
  }
  const lock = existsSync(abs(m.lock)) ? lockMismatches(readText(m.lock), await gameLock(target.sha, opts), cratePackageName(m)) : [];
  const reasons = [];
  if (fit.state === 'does not fit') reasons.push('API changed');
  if (lock.length) reasons.push(`lock: ${lock.map((l) => `${l.name} ${l.mod}→${l.game}`).join(', ')}`);
  if (man.exact && man.pin !== target.sha) reasons.push('made for exactly one build');
  return { m, man, fit, lock, reasons };
}

// ---------- commands ----------

async function latest(opts) {
  let sha = opts.horizon;
  let name;
  if (sha && !/^[0-9a-f]{40}$/.test(sha)) throw usage('--horizon takes a full 40-digit commit sha');
  if (!sha) {
    const ref = await http(`https://api.github.com/repos/${HORIZON}/git/ref/tags/nightly`, 'json');
    sha = ref.object.type === 'tag'
      ? (await http(`https://api.github.com/repos/${HORIZON}/git/tags/${ref.object.sha}`, 'json')).object.sha
      : ref.object.sha;
    const rel = await http(`https://api.github.com/repos/${HORIZON}/releases/tags/nightly`, 'json');
    const date = /\d{4}-\d{2}-\d{2}/.exec(rel.name ?? '')?.[0];
    name = date ? `nightly-${date}-${sha.slice(0, 7)}` : `nightly-${sha.slice(0, 7)}`;
  }
  let sdk;
  try {
    sdk = await http(`https://github.com/${HORIZON}/releases/download/sdk-${sha}/sdk.json`, 'json');
  } catch {
    throw new Error(`Horizon ${sha.slice(0, 7)} has no SDK release (sdk-${sha}): no mod tools for it yet`);
  }
  return { sha, short: sha.slice(0, 7), name: opts.name || name || `horizon-${sha.slice(0, 7)}`, rust: sdk.toolchain?.rust ?? '' };
}

function selected(settings, opts) {
  if (!opts.mods.length) return settings.mods;
  const chosen = settings.mods.filter((m) => opts.mods.includes(readManifest(m).id));
  if (chosen.length !== opts.mods.length) throw usage(`unknown mod in --mod ${opts.mods.join(', ')}`);
  return chosen;
}

async function status(settings, opts) {
  const target = await latest(opts);
  const rows = [];
  for (const m of selected(settings, opts)) rows.push(await inspect(m, target, opts));
  const needs = rows.filter((r) => r.reasons.length);
  const md = [
    `### Horizon ${target.name}`,
    '',
    '| Mod | Version | Made for | Fit | Lock | Needs |',
    '|---|---|---|---|---|---|',
    ...rows.map((r) => `| ${r.man.id} | ${r.man.version} | ${r.man.pin?.slice(0, 7) ?? '?'} | ${r.fit.state} | ${r.lock.length ? `${r.lock.length} differ` : 'agrees'} | ${r.reasons.join('; ') || 'nothing'} |`),
    '',
  ].join('\n');
  console.log(md);
  for (const r of rows) {
    if (r.fit.state === 'does not fit' || r.fit.state === 'unknown') console.log(`${r.man.id}:\n${r.fit.detail}\n`);
  }
  if (opts.summary) appendFileSync(opts.summary, `${md}\n`);
  if (opts['github-output']) githubOutput({ sha: target.sha, name: target.name, rust: target.rust, needs: needs.map((r) => r.man.id).join(' ') });
  if (!needs.length) console.log('Nothing to do: every mod fits and agrees with the game.');
  return 0;
}

async function update(settings, opts) {
  const target = await latest(opts);
  const game = await gameLock(target.sha, opts);
  const results = [];
  for (const m of selected(settings, opts)) {
    const before = await inspect(m, target, opts);
    if (!before.man.native || (!before.reasons.length && !opts.force)) continue;
    const man = before.man;
    const res = { id: man.id, from: man.version, to: man.version, pin: man.pin, reasons: before.reasons, fit: before.fit, notes: [], ok: true, release: m.release };
    results.push(res);
    try {
      if (man.exact) res.notes.push('Has [[native.mixin]], module, loop or bridge tables: made for exactly one build. Its code needs a look before this build.');
      if (m.repin && man.pin !== target.sha) {
        setPin(m, target.sha);
        res.pin = target.sha;
      }
      if (m.bump) {
        res.to = bumpPatch(man.version);
        const names = new Set([man.id, cratePackageName(m)].filter(Boolean));
        for (const f of [join(m.dir, 'horizon-mod.toml'), m.cargoToml, m.lock, ...m.versionFiles]) {
          if (existsSync(abs(f))) setVersion(f, man.version, res.to, names);
        }
      }
      res.notes.push(...alignExactPins(m, game).map((c) => `Cargo.toml: ${c}`));
      assemble(m, opts);
      fits(m, target.sha); // fetches the SDK of the (new) pin into the project
      if (existsSync(abs(m.lock))) {
        const projectLock = join(m.project, 'Cargo.lock');
        const old = readText(m.lock);
        writeFileSync(abs(projectLock), seedLock(old, game));
        run('cargo', ['metadata', '--format-version', '1', '--manifest-path', join(abs(m.project), 'Cargo.toml')], '.');
        const rootName = cratePackageName(m);
        let fresh = readText(projectLock).replace(/\r\n/g, '\n');
        if (!hasSdkPackages(old, rootName)) fresh = registryOnly(fresh, rootName);
        writeFileSync(abs(projectLock), fresh);
        // The repository's copy keeps its own line ends.
        writeFileSync(abs(m.lock), old.includes('\r\n') ? fresh.replace(/\n/g, '\r\n') : fresh);
        const moved = diffLock(old, fresh);
        if (moved.length) res.notes.push(`Cargo.lock: ${moved.join(', ')}`);
        const left = lockMismatches(fresh, game, cratePackageName(m));
        if (left.length) throw new Error(`the lock still differs from the game's: ${left.map((l) => `${l.name} ${l.mod} (game ${l.game})`).join(', ')}`);
      }
      // Compiled against the new build only where the pin moved there; a mod kept on its pin
      // (repin: false) goes through its own validation for a new build.
      if (!opts['skip-check'] && readManifest(m).pin === target.sha) {
        const note = compileCheck(m);
        res.notes.push(note ? `Compile check: ${note}` : 'Compiles against this build (host and wasm32)');
      }
      const after = readManifest(m);
      const packed = pack(m, after);
      res.file = packed.file;
      if (m.uses) {
        const u = keepUses(m, packed.file);
        res.notes.push(`${m.uses}: ${u.items} items${u.changed ? ', updated' : ''}`);
      }
      if (!opts['skip-check']) run('cargo', ['horizon-mod', 'check', abs(packed.file)], m.project);
      const now = fits(m, target.sha, packed.file);
      res.fitAfter = now.state;
      if (now.state === 'does not fit') throw new Error(`the package still doesn't fit:\n${now.detail}`);
      if (man.exact) throw new Error('made for exactly one build: only a launcher build (horizon-launcher native-build) shows whether its game changes still apply');
    } catch (e) {
      res.ok = false;
      res.error = e.message;
    }
  }
  const report = updateReport(target, results);
  console.log(report);
  if (opts.report) writeFileSync(resolve(opts.report), report);
  const failed = results.filter((r) => !r.ok);
  if (opts['github-output']) {
    const title = results.length
      ? `Horizon ${target.name}: ${results.map((r) => `${r.id} ${r.to}`).join(', ')}`
      : `Horizon ${target.name}`;
    githubOutput({ changed: results.length ? 'true' : '', failed: failed.length ? 'true' : '', title });
  }
  return failed.length ? 1 : 0;
}

function diffLock(oldText, newText) {
  const a = new Map(parseLock(oldText).pkgs.filter(isRegistry).map((p) => [p.name, p.version]));
  const b = new Map(parseLock(newText).pkgs.filter(isRegistry).map((p) => [p.name, p.version]));
  const out = [];
  for (const [n, v] of b) if (!a.has(n)) out.push(`+${n} ${v}`); else if (a.get(n) !== v) out.push(`${n} ${a.get(n)}→${v}`);
  for (const [n, v] of a) if (!b.has(n)) out.push(`−${n} ${v}`);
  return out;
}

function updateReport(target, results) {
  const lines = [`## Horizon ${target.name}`, '', `Commit \`${target.sha}\`, Rust ${target.rust}.`, ''];
  if (!results.length) return [...lines, 'Every mod fits this build and its lock agrees with the game: nothing to move.', ''].join('\n');
  lines.push('| Mod | Version | Why | Result |', '|---|---|---|---|');
  for (const r of results) {
    lines.push(`| ${r.id} | ${r.from} → ${r.to} | ${r.reasons.join('; ') || 'forced'} | ${r.ok ? `built and checked${r.fitAfter ? ` (${r.fitAfter})` : ''}` : '**needs a fix**'} |`);
  }
  for (const r of results) {
    lines.push('', `### ${r.id}`, '');
    if (r.pin) lines.push(`- Made for \`${r.pin.slice(0, 7)}\``);
    for (const n of r.notes) lines.push(`- ${n}`);
    if (r.fit.state === 'does not fit') {
      const head = r.ok
        ? 'What changed in the API it uses (it still compiles: worth a look whether its behavior changed):'
        : 'What changed in the API it uses:';
      lines.push('', head, '', '```', r.fit.detail, '```');
    }
    if (r.error) lines.push('', '**Failed:**', '', '```', tail(r.error, 60), '```');
  }
  if (results.some((r) => r.ok && r.release && r.from !== r.to)) {
    lines.push('', 'Merging publishes each new version as a GitHub release (release workflow).');
  }
  lines.push('');
  return lines.join('\n');
}

function gitTagExists(tag) {
  const local = run('git', ['tag', '--list', tag], '.', { allowFail: true }).out.trim();
  if (local) return true;
  const remote = run('git', ['ls-remote', '--tags', 'origin', `refs/tags/${tag}`], '.', { allowFail: true });
  return remote.code === 0 && remote.out.trim().length > 0;
}

async function release(settings, opts) {
  const rows = [];
  for (const m of settings.mods.filter((x) => x.release)) {
    const man = readManifest(m);
    fmt.vars = { id: man.id, version: man.version };
    const tag = fmt(settings.tag);
    if (opts.tag && opts.tag !== tag) continue;
    if (!opts.tag && gitTagExists(tag)) continue;
    rows.push({ m, man, tag });
  }
  if (opts.tag && !rows.length) throw new Error(`tag ${opts.tag} names no mod's current version`);
  if (opts['github-output']) {
    const rust = new Set();
    for (const r of rows) {
      const rev = sdkRev(r.m, r.man);
      if (!rev) continue;
      const sdk = await http(`https://github.com/${HORIZON}/releases/download/sdk-${rev}/sdk.json`, 'json');
      if (sdk.toolchain?.rust) rust.add(sdk.toolchain.rust);
    }
    githubOutput({ pending: rows.map((r) => r.man.id).join(' '), toolchains: [...rust].join(' ') });
  }
  if (!rows.length) { console.log('Every version has its release.'); return 0; }
  for (const { m, man, tag } of rows) {
    console.log(`${man.id} ${man.version} → ${tag}`);
    if (opts.plan) continue;
    assemble(m, opts);
    const packed = pack(m, man);
    if (!opts['skip-check']) run('cargo', ['horizon-mod', 'check', abs(packed.file)], m.project);
    const name = `${man.id}-${man.version}.hmod`;
    const outDir = join('target', 'release');
    mkdirSync(abs(outDir), { recursive: true });
    const out = join(outDir, name);
    copyFileSync(abs(packed.file), abs(out));
    const sha256 = createHash('sha256').update(readFileSync(abs(out))).digest('hex');
    const notes = releaseNotes(man, name, sha256);
    const notesFile = join(outDir, `${man.id}-${man.version}.md`);
    writeFileSync(abs(notesFile), notes);
    if (opts['dry-run']) { console.log(notes); continue; }
    const args = ['release', 'create', tag, abs(out), '--title', `${man.name ?? man.id} ${man.version}`, '--notes-file', abs(notesFile)];
    if (opts.tag) args.push('--verify-tag');
    else if (process.env.GITHUB_SHA) args.push('--target', process.env.GITHUB_SHA);
    run('gh', args, '.');
  }
  return 0;
}

function releaseNotes(man, file, sha256) {
  const today = new Date().toISOString().slice(0, 10);
  return [
    `${man.name ?? man.id} ${man.version}, made for Horizon \`${man.pin?.slice(0, 7) ?? '?'}\`, built by CI from this commit.`,
    '',
    `SHA-256 of \`${file}\`: \`${sha256}\``,
    '',
    'Record for the registry (horizon-rust/horizon-mods, `mods/<id>.toml`; only the entry\'s owners can add it, signed with its key if the entry has one):',
    '',
    '```toml',
    '[[versions]]',
    `version = "${man.version}"`,
    `published = "${today}"`,
    `game = "${man.game ?? '26.3'}"`,
    `file = "${file}"`,
    `sha256 = "${sha256}"`,
    `changelog = "Made for Horizon ${man.pin?.slice(0, 7) ?? ''}."`,
    '```',
    '',
  ].join('\n');
}

function horizonModsFolder(opts) {
  if (opts.to) return resolve(opts.to);
  if (process.env.HORIZON_NATIVE_MODS) return resolve(process.env.HORIZON_NATIVE_MODS);
  const appData = process.env.APPDATA;
  if (appData) return join(appData, 'horizon', 'horizon-native-mods');
  return join(homedir(), '.local', 'share', 'horizon', 'horizon-native-mods');
}

async function install(settings, opts) {
  const dest = horizonModsFolder(opts);
  if (!existsSync(dest)) throw new Error(`${dest} doesn't exist: pass --to <horizon-native-mods folder>`);
  const stamp = new Date().toISOString().replace(/[:T]/g, '-').slice(0, 19);
  const backup = join(ROOT, 'target', 'replaced-mods', stamp);
  for (const m of selected(settings, opts)) {
    const man = readManifest(m);
    assemble(m, opts);
    const file = existsSync(abs(packageFile(m, man))) ? packageFile(m, man) : pack(m, man).file;
    const name = `${man.id}-${man.version}.hmod`;
    const old = readdirSync(dest).filter((f) => f === `${man.id}.hmod` || (f.startsWith(`${man.id}-`) && /^\d/.test(f.slice(man.id.length + 1)) && f.endsWith('.hmod')));
    console.log(`${man.id}: ${relative(ROOT, abs(file))} → ${join(dest, name)}${old.length ? ` (replaces ${old.join(', ')})` : ''}`);
    if (opts['dry-run']) continue;
    if (old.length) mkdirSync(backup, { recursive: true });
    for (const f of old) renameSync(join(dest, f), join(backup, f));
    copyFileSync(abs(file), join(dest, name));
  }
  if (!opts['dry-run'] && existsSync(backup)) console.log(`Replaced files are in ${backup}`);
  return 0;
}

// ---------- main ----------

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const settings = loadSettings();
  switch (opts.command) {
    case 'latest': {
      const t = await latest(opts);
      console.log(`${t.name} ${t.sha} rust ${t.rust}`);
      if (opts['github-output']) githubOutput({ sha: t.sha, name: t.name, rust: t.rust });
      return 0;
    }
    case 'status': return status(settings, opts);
    case 'update': return update(settings, opts);
    case 'release': return release(settings, opts);
    case 'install': return install(settings, opts);
    default: throw usage(opts.command ? `unknown command ${opts.command}` : 'no command');
  }
}

main().then((code) => { process.exitCode = code; }, (e) => {
  console.error(`horizon-nightly: ${e.message}`);
  process.exitCode = 2;
});

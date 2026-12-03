#!/usr/bin/env node
// Historical migration tool for comparing Rust and TypeScript reports on
// the runner's live harness data.
//
// Usage:  node tests/parity.mjs
//
// How it works:
// 1. Discovers the oracle invocation from the reference clone's root
//    package.json (`scripts.json` — "bun run json"), after checking that
//    `bun install` has run there (reference/ is gitignored; install it with
//    your own shell if the check fails).
// 2. Builds tokenwhor-rs in release mode (scan deadlines are per-harness and
//    a debug build of the JSONL/SQLite parsers can legitimately miss them).
// 3. Classifies the installed harnesses:
//      volatile = { zcode, claude } plus any
//                 harness whose data path changed in the last 5 minutes;
//      stable   = the rest ("whose files are not being written right now").
// 4. STABLE phase — both binaries run `--json --offline --sources=<stable>`
//    back-to-back and the documents are compared STRICTLY: same key sets,
//    same types, same enum values, same hierarchy nesting; integers exact,
//    floats within 1e-9 relative (float ADDITION ORDER differs — TS sums in
//    readdir order, tokenwhor-rs in sorted order — which wobbles the last
//    ulp of a cost total; anything real is orders of magnitude bigger).
// 5. VOLATILE phase — same run shape for the volatile sources, compared
//    within 0.5% relative (live sessions land between the two runs).
// 6. Excluded everywhere: generatedAt/scannedAt/lastObservedAt/syncedAt
//    (scan wall-clocks). Rust also adds source scan health and device-sync
//    metadata to the older schema. Shared fields are compared on both sides.
//    `timezone` is compared after canonicalisation through this process's
//    own Intl (TS prints the ICU alias, e.g. Asia/Calcutta; chrono-land
//    prints the IANA link target, e.g. Asia/Kolkata — same zone).
//
// Arrays are compared order-insensitively: object rows by their identity key
// (harnesses→id, daily→day, models→key, providers/attribution→key/provider,
// projects→project, hierarchy→harness) and scalar rows as multisets — the
// TS tool's row order inside providers[].models / models[].harnesses is
// readdir-dependent, not a contract.
//
// Exit 0 on parity, 1 with a readable diff report otherwise.

import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const reference = path.join(repo, 'reference', 'tokenwhor');
const rsBin = path.join(repo, 'target', 'release', 'tokenwhor-rs');

const ALWAYS_VOLATILE = ['zcode', 'claude'];
const RECENT_WINDOW_MS = 5 * 60_000; // "being written right now"
const STRICT_FLOAT_REL = 1e-9;
const VOLATILE_REL = 0.005;
const EXCLUDED_KEYS = new Set(['generatedAt', 'scannedAt', 'lastObservedAt', 'syncedAt']);
const ARRAY_KEYS = {
  '': new Map([['harnesses', 'id'], ['daily', 'day'], ['models', 'key'], ['providers', 'provider'], ['attribution', 'key'], ['projects', 'project'], ['hierarchy', 'harness']]),
  'hierarchy.providers': new Map([['accounts', null]]),
};

const log = (...a) => process.stdout.write(a.join(' ') + '\n');

function die(message) {
  process.stderr.write(`parity: ${message}\n`);
  process.exit(1);
}

// --- 1. the oracle ---------------------------------------------------------

if (!fs.existsSync(path.join(reference, 'package.json'))) {
  die(`reference clone missing at ${reference}; clone tokenwhor-ts there before running this comparison`);
}
if (!fs.existsSync(path.join(reference, 'node_modules'))) {
  die(`the oracle has no dependencies yet — run \`bun install\` inside ${reference} first`);
}
const scripts = JSON.parse(fs.readFileSync(path.join(reference, 'package.json'), 'utf8')).scripts ?? {};
const jsonScript = scripts.json;
if (typeof jsonScript !== 'string' || !jsonScript.startsWith('bun ') || !jsonScript.endsWith('--json')) {
  die(`cannot find the oracle invocation: reference package.json scripts.json = ${JSON.stringify(jsonScript)}`);
}
// "bun apps/cli/src/index.tsx --json" -> entry "apps/cli/src/index.tsx"
const oracleEntry = jsonScript.slice('bun '.length, -' --json'.length);
// The oracle invocation from the reference package.json (`bun run json`).
// NOTE: stdout goes to a FILE descriptor, never a pipe — the TS CLI does
// `process.stdout.write(...); process.exit(0)`, and everything past the
// 64 KiB pipe buffer is dropped when stdout is a pipe (`bun run json | jq`
// truncates on big machines). Writing to a file is the only faithful way to
// capture the whole document.
const oracle = (extraArgs) => {
  const out = capture('bun', [oracleEntry, '--json', ...extraArgs], reference);
  return JSON.parse(out);
};

const rs = (extraArgs) => {
  // Live-only parity must not retain scanned personal data or contact cloud.
  const out = capture(rsBin, ['--json', '--no-history', ...extraArgs], repo);
  return JSON.parse(out);
};

const scratch = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), 'tw-parity-'));
process.on('exit', () => fs.rmSync(scratch, { recursive: true, force: true }));

function capture(program, args, cwd) {
  const file = path.join(scratch, `${path.basename(program)}-${process.hrtime.bigint()}.json`);
  const fd = fs.openSync(file, 'w');
  try {
    const out = spawnSync(program, args, { cwd, encoding: 'utf8', stdio: ['ignore', fd, 'pipe'] });
    if (out.status !== 0) {
      die(`${program} failed (${out.status}): ${out.stderr.slice(0, 2000)}`);
    }
  } finally {
    fs.closeSync(fd);
  }
  return fs.readFileSync(file, 'utf8');
}

// --- 2. tokenwhor-rs -------------------------------------------------------

log(`parity: building tokenwhor-rs (release)…`);
execFileSync('cargo', ['build', '--release', '--quiet', '--bin', 'tokenwhor-rs'], {
  cwd: repo,
  stdio: 'inherit',
});

// --- 3. classify the machine's harnesses -----------------------------------

const discovery = rs(['--offline']);
const installed = discovery.harnesses.filter((h) => h.installed).map((h) => h.id);
if (installed.length === 0) die('no harness data on this machine — parity needs live sources');

const mtimeOf = (dataPath) => {
  try {
    return fs.statSync(dataPath).mtimeMs;
  } catch {
    return 0;
  }
};
const now = Date.now();
const volatile = new Set(installed.filter((id) => ALWAYS_VOLATILE.includes(id)));
for (const h of discovery.harnesses) {
  if (!h.installed) continue;
  const mtime = mtimeOf(h.dataPath);
  if (mtime > 0 && now - mtime < RECENT_WINDOW_MS) volatile.add(h.id);
}
const stable = installed.filter((id) => !volatile.has(id));
log(`parity: installed: ${installed.join(', ')}`);
log(`parity: volatile:  ${[...volatile].join(', ') || '(none)'}${'  (tolerance 0.5%)'}`);
log(`parity: stable:    ${stable.join(', ') || '(none — everything is being written right now)'}${'  (exact)'}`);

// --- the comparator ---------------------------------------------------------

const canonicalZone = (name) => {
  try {
    return new Intl.DateTimeFormat('en-US', { timeZone: name }).resolvedOptions().timeZone;
  } catch {
    return `<invalid:${name}>`;
  }
};

const keyFieldsAt = (pathStr) => ARRAY_KEYS[pathStr] ?? ARRAY_KEYS[''];
const keyFieldFor = (pathStr, rows) => {
  const map = keyFieldsAt(pathStr);
  const field = map.get(pathStr.split('.').pop());
  if (field) return field;
  if (rows.every((r) => r && typeof r === 'object' && !Array.isArray(r) && 'key' in r)) return 'key';
  return null;
};

class Diffs {
  constructor(max = 200) {
    this.items = [];
    this.max = max;
    this.warnings = [];
  }
  add(path, kind, ts, rs) {
    if (this.items.length < this.max) this.items.push({ path: path.join('.'), kind, ts, rs });
    this.items.length === this.max && this.warnings.push('(diff list truncated)');
  }
  get ok() {
    return this.items.length === 0;
  }
}

function compare(ts, rsValue, path, mode, diffs) {
  const where = path.join('.');
  if (where === 'timezone') {
    if (canonicalZone(ts) !== canonicalZone(rsValue)) {
      diffs.add(path, 'timezone', ts, rsValue);
    }
    return;
  }
  if (ts === null || rsValue === null) {
    if (ts !== rsValue) diffs.add(path, 'null-ness', ts, rsValue);
    return;
  }
  if (typeof ts === 'boolean' || typeof rsValue === 'boolean') {
    if (ts !== rsValue) diffs.add(path, 'type/enum', ts, rsValue);
    return;
  }
  if (typeof ts === 'number' && typeof rsValue === 'number') {
    const bothInt = Number.isInteger(ts) && Number.isInteger(rsValue);
    if (mode === 'strict') {
      if (bothInt ? ts !== rsValue : !closeEnough(ts, rsValue, STRICT_FLOAT_REL, 0)) {
        diffs.add(path, bothInt ? 'integer' : 'float', ts, rsValue);
      }
    } else {
      const tolerance = bothInt ? 0 : 0.5; // small integer counts may drift by 1 between runs
      if (!closeEnough(ts, rsValue, VOLATILE_REL, tolerance)) {
        diffs.add(path, 'volatile-number', ts, rsValue);
      }
    }
    return;
  }
  if (typeof ts === 'string' || typeof rsValue === 'string') {
    if (ts !== rsValue) diffs.add(path, 'string', ts, rsValue);
    return;
  }
  if (Array.isArray(ts) && Array.isArray(rsValue)) {
    compareArray(ts, rsValue, path, mode, diffs);
    return;
  }
  if (typeof ts === 'object' && typeof rsValue === 'object') {
    const tsKeys = new Set(Object.keys(ts));
    const rsKeys = new Set(Object.keys(rsValue));
    for (const k of tsKeys) {
      if (EXCLUDED_KEYS.has(k)) continue;
      if (!rsKeys.has(k)) diffs.add([...path, k], 'missing-in-rs', '<present>', null);
    }
    for (const k of rsKeys) {
      if (EXCLUDED_KEYS.has(k)) continue;
      if (tsKeys.has(k)) continue;
      const deviceField = path.length === 1 && path[0] === 'hosted'
        && ['selectedDevice', 'pendingChanges', 'error'].includes(k);
      const scanField = path.length === 3 && path[0] === 'harnesses' && k === 'lastSuccessfulScanAt';
      if (!deviceField && !scanField) diffs.add([...path, k], 'extra-in-rs', null, '<present>');
    }
    for (const k of tsKeys) {
      if (EXCLUDED_KEYS.has(k) || !rsKeys.has(k)) continue;
      compare(ts[k], rsValue[k], [...path, k], mode, diffs);
    }
    return;
  }
  if (ts !== rsValue) diffs.add(path, 'value', ts, rsValue);
}

function compareArray(ts, rsValue, path, mode, diffs) {
  const where = path.join('.');
  if (ts.length === 0 && rsValue.length === 0) return;
  const scalar = ts.every((x) => typeof x !== 'object' || x === null);
  if (scalar) {
    // scalar rows (providers[].models, models[].harnesses): multiset
    const a = [...ts].map(String).sort();
    const b = [...rsValue].map(String).sort();
    const drop = (list) => {
      const seen = new Set();
      return list.filter((x) => (seen.has(x) ? false : (seen.add(x), true)));
    };
    const onlyTs = drop(a.filter((x) => !b.includes(x)));
    const onlyRs = drop(b.filter((x) => !a.includes(x)));
    if (onlyTs.length || onlyRs.length) diffs.add(path, 'scalar-set', onlyTs, onlyRs);
    return;
  }
  const field = keyFieldFor(where, [...ts, ...rsValue]);
  if (!field) {
    // keyed comparison impossible (e.g. hierarchy accounts): index compare,
    // tolerant mode allows the tail to differ in length
    const n = mode === 'strict' ? Math.max(ts.length, rsValue.length) : Math.min(ts.length, rsValue.length);
    if (mode === 'strict' && ts.length !== rsValue.length) {
      diffs.add(path, 'array-length', ts.length, rsValue.length);
    } else if (mode !== 'strict' && ts.length !== rsValue.length) {
      diffs.warnings.push(`${where}: length ${ts.length} vs ${rsValue.length} (live drift, tolerated)`);
    }
    for (let i = 0; i < n; i++) compare(ts[i], rsValue[i], [...path, i], mode, diffs);
    return;
  }
  const byKey = (rows) => {
    const map = new Map();
    for (const row of rows) {
      const k = row && typeof row === 'object' ? JSON.stringify(row[field] ?? null) : String(row);
      if (!map.has(k)) map.set(k, []);
      map.get(k).push(row);
    }
    return map;
  };
  const tsMap = byKey(ts);
  const rsMap = byKey(rsValue);
  const onlyTs = [...tsMap.keys()].filter((k) => !rsMap.has(k));
  const onlyRs = [...rsMap.keys()].filter((k) => !tsMap.has(k));
  if (onlyTs.length || onlyRs.length) {
    if (mode === 'strict') {
      diffs.add(path, `rows-by-${field}`, { tsOnly: onlyTs }, { rsOnly: onlyRs });
    } else if (onlyTs.length + onlyRs.length > Math.max(2, 0.25 * (tsMap.size + rsMap.size))) {
      diffs.add(path, `rows-by-${field}`, { tsOnly: onlyTs }, { rsOnly: onlyRs });
    } else {
      diffs.warnings.push(`${where}: ${onlyTs.length}+${onlyRs.length} live rows on one side only (tolerated)`);
    }
  }
  for (const [k, rows] of tsMap) {
    const other = rsMap.get(k);
    if (!other) continue;
    const n = Math.min(rows.length, other.length);
    if (mode === 'strict' && rows.length !== other.length) {
      diffs.add([...path, `${field}=${k}`], 'duplicate-rows', rows.length, other.length);
    }
    for (let i = 0; i < n; i++) compare(rows[i], other[i], [...path, `${field}=${JSON.parse(k) ?? k}`, i], mode, diffs);
  }
}

function closeEnough(a, b, rel, abs) {
  if (a === b) return true;
  const scale = Math.max(Math.abs(a), Math.abs(b));
  return Math.abs(a - b) <= Math.max(abs, rel * scale);
}

// --- 4/5. run the phases ----------------------------------------------------

function phase(name, sources, mode, attempts) {
  const args = ['--offline', `--sources=${sources.join(',')}`];
  for (let attempt = 1; attempt <= attempts; attempt++) {
    // back-to-back: the shorter the window, the less live data moves
    const tsDoc = oracle(args);
    const rsDoc = rs(args);
    const diffs = new Diffs();
    compare(tsDoc, rsDoc, [], mode, diffs);
    if (diffs.ok) {
      log(`parity: ${name}: PASS${attempt > 1 ? ` (attempt ${attempt})` : ''} — ${sources.length} source(s), ${diffs.warnings.length} tolerated drift note(s)`);
      for (const w of diffs.warnings.slice(0, 6)) log(`parity:   · ${w}`);
      return true;
    }
    if (attempt < attempts) {
      log(`parity: ${name}: ${diffs.items.length} diff(s) — live data may have moved; retrying back-to-back…`);
    } else {
      log(`parity: ${name}: FAIL after ${attempts} attempt(s)`);
      report(diffs);
    }
  }
  return false;
}

function report(diffs) {
  process.stdout.write('\nparity diff report (TS ← → tokenwhor-rs):\n');
  for (const d of diffs.items) {
    const ts = JSON.stringify(d.ts);
    const rs = JSON.stringify(d.rs);
    process.stdout.write(`  ${d.path || '<root>'}  [${d.kind}]\n    ts: ${ts && ts.length > 160 ? ts.slice(0, 160) + '…' : ts}\n    rs: ${rs && rs.length > 160 ? rs.slice(0, 160) + '…' : rs}\n`);
  }
  for (const w of diffs.warnings) process.stdout.write(`  note: ${w}\n`);
  process.stdout.write('\n');
}

// --- 6. verdict --------------------------------------------------------------

let ok = true;
if (stable.length > 0) {
  ok = phase('stable (exact)', stable, 'strict', 3) && ok;
} else {
  log('parity: stable (exact): SKIPPED — every installed harness is being written right now');
}
if (volatile.size > 0) {
  ok = phase('volatile (0.5%)', [...volatile], 'tolerant', 4) && ok;
} else {
  log('parity: volatile (0.5%): SKIPPED — no volatile sources installed');
}
// and one structural pass over the whole machine with every source, tolerant:
// the union must still be shape-identical even where numbers move
ok = phase('all sources (structure, 0.5%)', installed, 'tolerant', 2) && ok;

if (ok) {
  log('parity: PASS — tokenwhor-rs --json matches the TS oracle');
  process.exit(0);
}
log('parity: FAIL');
process.exit(1);

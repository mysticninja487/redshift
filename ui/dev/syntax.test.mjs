// Every UI script must at least parse. A stray apostrophe in one string once stopped Settings from opening,
// and nothing else in the checks loads that file. Run: node ui/dev/syntax.test.mjs
import { readdirSync, statSync, copyFileSync, mkdtempSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const tmp = mkdtempSync(join(tmpdir(), 'redshift-syntax-'));
const files = [];
(function walk(dir) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) { if (name !== 'node_modules') walk(p); }
    else if (/\.(m?js)$/.test(name) && !/ \(\d+\)\./.test(name)) files.push(p);
  }
})(root);

let bad = 0;
files.forEach((f, i) => {
  const copy = join(tmp, `${i}.mjs`);
  copyFileSync(f, copy);
  const r = spawnSync(process.execPath, ['--check', copy], { encoding: 'utf8' });
  if (r.status !== 0) { bad++; console.error(`FAIL ${f}\n${r.stderr.split('\n').slice(0, 6).join('\n')}`); }
});
if (bad) { console.error(`${bad} file(s) do not parse`); process.exit(1); }
console.log(`ok: ${files.length} scripts parse`);

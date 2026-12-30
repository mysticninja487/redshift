// Finds names a UI script uses without importing or defining them (a missing import only fails when that line
// runs: Previous did nothing for several releases because of one). Needs `eslint` on the PATH; skipped without it.
// Run from anywhere: node ui/dev/undef.test.mjs

import { spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const run = spawnSync('eslint', ['-c', join(here, 'eslint.config.mjs'), join(here, '..', 'js')], { encoding: 'utf8' });
if (run.error) {
  console.log('skipped: eslint is not installed');
} else if (run.status === 0) {
  console.log('ok: no undefined names in the UI scripts');
} else {
  console.log(run.stdout || run.stderr);
  process.exit(1);
}

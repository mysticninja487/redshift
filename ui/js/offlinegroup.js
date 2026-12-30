// Settings > Online > Offline songs: what is kept, the size limit, and what is being fetched.

import { api } from './api.js';
import { act } from './controller.js';
import { h, toast } from './util.js';
import { button, select } from './ui/controls.js';
import { confirmDialog } from './ui/dialog.js';

const LIMITS = [[1024, '1 GB'], [2048, '2 GB'], [5120, '5 GB'], [10240, '10 GB'], [51200, '50 GB'], [0, 'No limit']];
const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

export function fmtBytes(n) {
  if (n >= 1e9) return `${(n / 1e9).toFixed(1)} GB`;
  if (n >= 1e6) return `${Math.round(n / 1e6)} MB`;
  return `${Math.max(0, Math.round(n / 1e3))} kB`;
}

/** `row` and `group` are the settings page's own builders. */
export function offlineGroup({ row, group }) {
  let st = null;
  let shown = '';
  const box = h('div', { class: 'offline-box' });

  function paint() {
    const sig = JSON.stringify(st);
    if (sig === shown) return;
    shown = sig;
    if (!st) { box.replaceChildren(h('p', { class: 'hint' }, 'Loading…')); return; }
    const limit = select({ label: 'Offline size limit', value: String(st.cap_mb), options: LIMITS.map(([v, l]) => ({ value: String(v), label: l })), onChange: async (v) => { st = await act(api.offlineSetCap(Number(v))) ?? st; paint(); } });
    const busy = st.active ? 1 : 0;
    const line = st.kept.length ? `${plural(st.kept.length, 'song')} kept, ${fmtBytes(st.bytes)}.` : 'No songs kept yet.';
    const work = busy || st.queued.length ? ` Fetching ${plural(st.queued.length + busy, 'song')}…` : '';
    box.replaceChildren(...[
      h('p', { class: 'hint' }, line + work),
      st.errors.length ? h('div', { class: 'rd-note is-error' }, ...st.errors.map((e) => h('p', null, `${e.path.replace(/^[a-z]+:\/\//i, '')}: ${e.message}`))) : null,
      row('Size limit', limit, { hint: 'New copies stop when this is full. Nothing is ever deleted on its own.' }),
      h('div', { class: 'set-row set-actions' },
        button('Remove all offline copies', async () => {
          if (!st.kept.length && !st.queued.length) return;
          if (!await confirmDialog('Remove all offline copies?', 'The songs stay in your lists and play by streaming again. Only the saved files are deleted.', { ok: 'Remove', danger: true })) return;
          const n = await act(api.offlineClear());
          toast(`Removed ${n ?? 0} offline ${n === 1 ? 'copy' : 'copies'}`);
          await refresh();
        })),
    ].filter(Boolean));
  }

  let alive = false;
  async function refresh() {
    try { st = await api.offlineStatus(); } catch { /* the block stays as it was */ }
    paint();
  }
  async function loop() {
    if (alive && !box.isConnected) { alive = false; return; } // the page was left
    alive = true;
    await refresh();
    setTimeout(loop, 3000);
  }
  paint();
  setTimeout(loop, 0);

  return group('Offline songs',
    h('p', { class: 'hint' }, 'Right-click a song from your server, the Internet Archive or YouTube Music and choose Keep offline. The song is saved as a file in this app’s data folder (offline) exactly as the source sends it, nothing converted, and from then on it plays from that file: no network, instant start, even with Go online off. It stays in your queue, playlists and history as before. Needs Go online while it is being saved, one song at a time. YouTube Music copies are lossy, like its stream, and keeping them breaks YouTube’s terms just as streaming does; use an account you can spare.'),
    box);
}

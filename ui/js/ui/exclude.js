// Leaving songs, albums, artists, genres, folders and playlists out of the listening history.

import { api } from '../api.js';
import { act, refreshStats } from '../controller.js';
import { emit } from '../bus.js';
import { h, toast } from '../util.js';
import { icon } from './icons.js';

const low = (s) => String(s ?? '').trim().toLowerCase();
const slashed = (p) => low(p).replace(/\\/g, '/').replace(/\/+$/, '');

/** Do two rules say the same thing? Mirrors Rule::same in the core. */
export function sameRule(a, b) {
  if (a.kind !== b.kind) return false;
  if (a.kind === 'song') return a.path === b.path;
  if (a.kind === 'folder') return slashed(a.path) === slashed(b.path);
  if (a.kind === 'album') return low(a.album) === low(b.album) && low(a.artist) === low(b.artist);
  if (a.kind === 'playlist') return a.id === b.id;
  return low(a.name) === low(b.name);
}

const OFF = {
  song: 'Don\u2019t count in listening history', album: 'Don\u2019t count this album in history', artist: 'Don\u2019t count this artist in history',
  genre: 'Don\u2019t count this genre in history', folder: 'Don\u2019t count this folder in history', playlist: 'Don\u2019t count this playlist in history',
};
const ON = {
  song: 'Count in listening history again', album: 'Count this album in history again', artist: 'Count this artist in history again',
  genre: 'Count this genre in history again', folder: 'Count this folder in history again', playlist: 'Count this playlist in history again',
};

/** Adds or removes rules and brings the counts on screen up to date. */
export async function setExcluded(rules, on) {
  if (await act(api.setHistoryExclusion(rules, on)) === undefined) return;
  try { await refreshStats(); } catch { /* the counts catch up on the next change */ }
  emit('exclusions');
  toast(on ? 'Left out of your listening history' : 'Counted in your listening history again');
}

/** The rules `scope` (or else each of `paths`) stands for, and whether all of them are in force. */
async function lookUp(paths, scope) {
  const want = scope ? [scope] : paths.map((path) => ({ kind: 'song', path }));
  const have = (await api.historyExclusions()).map((e) => e.rule);
  return { want, excluded: want.length > 0 && want.every((w) => have.some((r) => sameRule(r, w))) };
}

/** The right-click menu item, or null if there is nothing to act on. */
export async function excludeMenuItem(paths, scope) {
  if (!scope && !paths.length) return null;
  let found;
  try { found = await lookUp(paths, scope); } catch { return null; }
  const { want, excluded } = found;
  return { label: (excluded ? ON : OFF)[want[0].kind], onClick: () => setExcluded(want, !excluded) };
}

/** A button for the head of an album, artist, folder or playlist page. */
export function excludeButton(scope) {
  const text = h('span', null, 'Leave out of history');
  const b = h('button', { class: 'btn', type: 'button' }, icon('eyeOff', 16), text);
  let excluded = false;
  const paint = async () => {
    try { ({ excluded } = await lookUp([], scope)); } catch { return; }
    text.textContent = excluded ? 'Count in history again' : 'Leave out of history';
    b.setAttribute('aria-pressed', String(excluded));
  };
  b.addEventListener('click', async () => { await setExcluded([scope], !excluded); paint(); });
  paint();
  return b;
}

// Songs kept for offline listening: what is kept (asked once and remembered for a moment), the menu item
// and the toast. The copies themselves are made by the core, one at a time, in the background.

import { api } from './api.js';
import { act } from './controller.js';
import { isServerPath } from './state.js';
import { toast } from './util.js';

const plural = (n, one) => `${n} ${n === 1 ? one : `${one}s`}`;

/** The "Keep offline" / "Remove offline copy" item for `paths`, or null when none of them is an online song. */
export async function offlineMenuItem(paths) {
  const online = paths.filter(isServerPath);
  if (!online.length) return null;
  let kept = new Set();
  try { kept = new Set((await api.offlineStatus()).kept); } catch { /* offered anyway */ }
  const missing = online.filter((p) => !kept.has(p));
  if (!missing.length) {
    return { label: online.length > 1 ? 'Remove offline copies' : 'Remove offline copy', onClick: async () => { const n = await act(api.offlineRemove(online)); toast(n ? `Removed ${n} offline ${n === 1 ? 'copy' : 'copies'}` : 'Nothing was removed'); } };
  }
  return {
    label: missing.length > 1 ? `Keep ${missing.length} songs offline` : 'Keep offline',
    onClick: async () => {
      const n = await act(api.offlineKeep(missing));
      if (n === undefined) return; // act() showed the reason
      toast(n ? `Keeping ${plural(n, 'song')} offline. Progress is in Settings > Online.` : 'Already kept or waiting');
    },
  };
}

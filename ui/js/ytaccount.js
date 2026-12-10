// The YouTube Music account. Redshift opens Google's own sign-in page in a separate window, reads
// the session afterwards and keeps it sealed by Windows (the backend does all of that); this file is
// the page's side: what is known about the account, and the few things a person can do with it.

import { api, listen } from './api.js';
import { emit } from './bus.js';
import { plural, toast } from './util.js';

/** `{ signedIn, account: { name, handle, photo } | null, busy, error }`. */
export const ytAccount = { signedIn: false, account: null, busy: false, error: '', lastSync: 0, syncing: false };

const changed = () => emit('ytmusic-account', ytAccount);

function take(status) {
  ytAccount.signedIn = !!status?.signed_in;
  ytAccount.account = status?.account ?? null;
  ytAccount.lastSync = status?.last_sync ?? 0;
  ytAccount.syncing = !!status?.syncing;
}

/** A sync finished (this window asked for it, or the regular check did): remembers when and tells the screens. */
function applySync(r) {
  if (!r) return;
  ytAccount.lastSync = r.at; ytAccount.syncing = false;
  changed();
  emit('ytm-synced', r);
}

const said = (r) => (r.added + r.removed === 0
  ? 'Everything is up to date'
  : [r.added ? `${plural(r.added, 'liked song')} added to your favourites` : '', r.removed ? `${plural(r.removed, 'like')} taken back` : ''].filter(Boolean).join(', '));

/** A look at the account's likes without a message: when the Library opens and the last look is more than a minute old. */
export async function syncQuietly() {
  if (!ytAccount.signedIn || ytAccount.syncing || Date.now() / 1000 - ytAccount.lastSync < 60) return null;
  ytAccount.syncing = true; changed();
  try {
    const r = await api.ytmSync();
    applySync(r);
    return r;
  } catch { ytAccount.syncing = false; changed(); return null; }
}

/** "Sync now": compares the account's liked songs with the hearts here, both ways. */
export async function syncNow() {
  if (!ytAccount.signedIn || ytAccount.syncing) return null;
  ytAccount.syncing = true; ytAccount.error = ''; changed();
  try {
    const r = await api.ytmSync();
    if (ytAccount.lastSync !== r.at || ytAccount.syncing) applySync(r);
    toast(r.first && r.added ? `Synced: ${plural(r.liked, 'liked song')} on your account, ${r.added} added to your favourites` : said(r));
    return r;
  } catch (e) {
    ytAccount.syncing = false; ytAccount.error = String(e?.message ?? e); changed();
    toast(`Sync did not work: ${ytAccount.error}`, 'error');
    return null;
  }
}

/** What is saved on this computer (no network). */
export async function loadAccount() {
  try { take(await api.ytmAccountStatus()); } catch { /* it stays as it was */ }
  changed();
}

/** Asks YouTube Music who is signed in, which also shows whether the saved session still works. */
export async function checkAccount() {
  ytAccount.busy = true; ytAccount.error = ''; changed();
  try { ytAccount.account = await api.ytmAccount(); ytAccount.signedIn = true; }
  catch (e) { ytAccount.error = String(e?.message ?? e); }
  ytAccount.busy = false; changed();
}

/** Opens Google's sign-in window. The answer comes back as a `ytm-signin` event. */
export async function signIn() {
  ytAccount.error = ''; ytAccount.busy = true; changed();
  try { await api.ytmSignInOpen(); }
  catch (e) { ytAccount.busy = false; ytAccount.error = String(e?.message ?? e); changed(); }
}

export async function cancelSignIn() {
  try { await api.ytmSignInCancel(); } catch { /* nothing to cancel */ }
  ytAccount.busy = false; changed();
}

/** The fallback: cookies pasted by hand. */
export async function signInWithCookies(text) {
  ytAccount.error = ''; ytAccount.busy = true; changed();
  try { ytAccount.account = await api.ytmSignInCookies(text); ytAccount.signedIn = true; toast('Signed in'); }
  catch (e) { ytAccount.error = String(e?.message ?? e); }
  ytAccount.busy = false; changed();
  return ytAccount.signedIn;
}

export async function signOut() {
  try { await api.ytmSignOut(); } catch { /* nothing was kept */ }
  ytAccount.signedIn = false; ytAccount.account = null; ytAccount.error = ''; ytAccount.busy = false;
  changed();
}

/** Once, at start: loads what is saved and listens for the sign-in window's answer. */
export function initYtAccount() {
  loadAccount();
  try {
    listen('ytm-signin', (p) => {
      ytAccount.busy = false;
      if (p?.state === 'ok') { ytAccount.signedIn = true; ytAccount.account = p.detail; ytAccount.error = ''; toast('Signed in'); }
      else if (p?.state === 'error') ytAccount.error = String(p.detail ?? 'The sign-in did not work.');
      changed();
    });
    listen('ytm-synced', applySync);
    listen('ytm-like-failed', (msg) => toast(`The like could not be sent to YouTube Music: ${msg}`, 'error'));
  } catch (e) { console.warn(e); }
}

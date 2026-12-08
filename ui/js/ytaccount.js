// The YouTube Music account. Redshift opens Google's own sign-in page in a separate window, reads
// the session afterwards and keeps it sealed by Windows (the backend does all of that); this file is
// the page's side: what is known about the account, and the few things a person can do with it.

import { api, listen } from './api.js';
import { emit } from './bus.js';
import { toast } from './util.js';

/** `{ signedIn, account: { name, handle, photo } | null, busy, error }`. */
export const ytAccount = { signedIn: false, account: null, busy: false, error: '' };

const changed = () => emit('ytmusic-account', ytAccount);

function take(status) {
  ytAccount.signedIn = !!status?.signed_in;
  ytAccount.account = status?.account ?? null;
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
    listen('ytm-like-failed', (msg) => toast(`The like could not be sent to YouTube Music: ${msg}`, 'error'));
  } catch (e) { console.warn(e); }
}

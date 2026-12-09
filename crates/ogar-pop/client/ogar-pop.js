/*
 * ogar-pop.js: the browser half of ogar-pop (proof of possession).
 *
 * The page gets a signing key it generated itself and cannot export, and
 * proves on every request that it still holds it. A token or session cookie
 * copied into another browser lacks the key and is refused there.
 *
 * Server half: the `ogar-pop` crate. The byte layouts below must agree with
 * `request::Payload::to_signing_bytes` and `window::Payload::to_signing_bytes`
 * exactly; the crate's tests pin both against output of this file.
 *
 * WHY WebCrypto, NOT WASM
 * A key created with `extractable: false` is an opaque handle: script can ask
 * it to sign, and no API returns its bytes. A key held in wasm memory is a
 * byte array any script on the page can read and copy. That difference is the
 * point, so the key stays in WebCrypto.
 *
 * WHAT IT DOES NOT PROTECT AGAINST
 * Script injected into the page cannot steal the key, but it can use it while
 * it runs. And the browser profile is the credential, not the person.
 *
 * LOADING
 *   <script type="module" src="/path/ogar-pop.js?cookie=NAME&mode=MODE">
 *   mode=keep     keep the window-proof cookie NAME fresh while the page is
 *                 open (timer, focus, before form posts and htmx requests)
 *   mode=refresh  write a fresh window proof, then reload once; on a second
 *                 failure within 15 s, show the element #ogar-pop-failed
 *                 instead of reloading again
 *   (no mode)     load the functions only
 */

const DB_NAME = "ogar-pop";
const STORE = "keys";
const KEY_ID = "device-key";

const enc = new TextEncoder();
export const REQUEST_DOMAIN = enc.encode("OGAR-POP-REQ-v1");
export const WINDOW_DOMAIN = enc.encode("OGAR-POP-WIN-v1");

/** Whether this browser has WebCrypto and IndexedDB. */
export function isSupported() {
  return typeof crypto !== "undefined" && !!crypto.subtle && typeof indexedDB !== "undefined";
}

function idb() {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(DB_NAME, 1);
    req.onupgradeneeded = () => req.result.createObjectStore(STORE);
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

async function idbGet(key) {
  const db = await idb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE, "readonly").objectStore(STORE).get(key);
    tx.onsuccess = () => resolve(tx.result || null);
    tx.onerror = () => reject(tx.error);
  });
}

/**
 * Store `value` under `key` only if nothing is there yet. Resolves true when
 * this call stored it, false when another tab got there first.
 */
async function idbAddOnce(key, value) {
  const db = await idb();
  // Settle on the transaction, not the request: a request can succeed and
  // its transaction still abort while committing, leaving nothing stored.
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE, "readwrite");
    let stored = true;
    const req = tx.objectStore(STORE).add(value, key);
    req.onerror = (event) => {
      if (req.error && req.error.name === "ConstraintError") {
        // Another tab stored a key first. preventDefault keeps the
        // transaction alive; stopPropagation keeps the event from reaching
        // a transaction-level handler.
        event.preventDefault();
        event.stopPropagation();
        stored = false;
      }
    };
    // Any other failure aborts the transaction, so onabort is the one
    // rejection path; an error event alone is not a failed transaction.
    tx.oncomplete = () => resolve(stored);
    tx.onabort = () => reject(tx.error || req.error);
  });
}

export function b64url(bytes) {
  let s = "";
  for (const b of new Uint8Array(bytes)) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/**
 * The device key pair, created on first use. `extractable = false` is the
 * load-bearing argument: flipping it changes nothing visible and gives every
 * script on the page a copy of the key.
 */
let keyPromise = null;
async function deviceKey() {
  if (!keyPromise) {
    keyPromise = (async () => {
      const existing = await idbGet(KEY_ID);
      if (existing) return existing;
      const pair = await crypto.subtle.generateKey({ name: "Ed25519" }, /* extractable = */ false, ["sign", "verify"]);
      // The CryptoKey objects themselves are stored (structured clone); a
      // non-extractable key survives that as a handle, never as bytes.
      // Two tabs can both find the store empty and both generate. `add`
      // refuses the second write, and the loser uses the stored pair, so
      // every tab of the origin signs with one key.
      if (await idbAddOnce(KEY_ID, pair)) return pair;
      const winner = await idbGet(KEY_ID);
      if (!winner) throw new Error("ogar-pop: device key vanished");
      return winner;
    })();
  }
  return keyPromise;
}

function u32le(n) {
  return new Uint8Array([n & 255, (n >>> 8) & 255, (n >>> 16) & 255, (n >>> 24) & 255]);
}

function i64le(n) {
  // Unix seconds are far inside 2^53, so Number arithmetic is exact.
  const out = new Uint8Array(8);
  let v = n;
  for (let i = 0; i < 8; i++) {
    out[i] = v & 255;
    v = Math.floor(v / 256);
  }
  return out;
}

function concat(...parts) {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

/** Request proof bytes: DOMAIN, len+method, len+path, iat, jti, ath. */
export function requestPayload(method, path, iat, jti, ath) {
  const m = enc.encode(method);
  const p = enc.encode(path);
  return concat(REQUEST_DOMAIN, u32le(m.length), m, u32le(p.length), p, i64le(iat), jti, ath);
}

/** Window proof bytes: DOMAIN, iat, nonce. */
export function windowPayload(iat, nonce) {
  return concat(WINDOW_DOMAIN, i64le(iat), nonce);
}

async function signWire(payload) {
  const pair = await deviceKey();
  const sig = await crypto.subtle.sign({ name: "Ed25519" }, pair.privateKey, payload);
  const pub = await crypto.subtle.exportKey("raw", pair.publicKey);
  return `${b64url(pub)}.${b64url(payload)}.${b64url(sig)}`;
}

const now = () => Math.floor(Date.now() / 1000);

/** One request proof: this method, this path, this token, once. */
export async function requestProof(method, path, token) {
  const ath = new Uint8Array(await crypto.subtle.digest("SHA-384", enc.encode(token)));
  return signWire(requestPayload(method, path, now(), crypto.getRandomValues(new Uint8Array(16)), ath));
}

/** One window proof, valid for the server's window from now. */
export async function windowProof() {
  return signWire(windowPayload(now(), crypto.getRandomValues(new Uint8Array(16))));
}

/** `fetch` with a bearer token and a request proof in `header`. */
export async function signedFetch(url, options = {}, token, header) {
  const method = (options.method || "GET").toUpperCase();
  // Resolve once, against the same base `fetch` uses, and send that URL: a
  // relative URL or a <base> element would otherwise sign one path and
  // request another.
  const target = new URL(url, document.baseURI);
  const headers = new Headers(options.headers || {});
  headers.set("authorization", `Bearer ${token}`);
  headers.set(header, await requestProof(method, target.pathname, token));
  return fetch(target, { ...options, method, headers });
}

let written = 0;

/**
 * Write a fresh window proof into cookie `name`. A session cookie (no
 * Max-Age), Secure, SameSite=Strict, for the whole origin. With a `__Host-`
 * name the browser also refuses a Domain attribute.
 */
export async function writeWindowCookie(name) {
  const proof = await windowProof();
  document.cookie = `${name}=${proof}; Path=/; Secure; SameSite=Strict`;
  written = Date.now();
}

/**
 * Keep cookie `name` fresh while the page is open: now, every `everySeconds`,
 * when the page comes back into view, and before a form post or an htmx
 * request when the last write is older than `staleAfterSeconds`.
 */
export function keepFresh(name, everySeconds = 30, staleAfterSeconds = 20) {
  const write = () => writeWindowCookie(name).catch(() => {});
  const stale = () => Date.now() - written > staleAfterSeconds * 1000;
  write();
  setInterval(write, everySeconds * 1000);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") write();
  });
  addEventListener("focus", write);
  addEventListener("pageshow", write);
  // A form post is a navigation the page cannot add a header to; hold it
  // until the cookie is fresh, then send it as the browser would have. A form
  // htmx handles is left to the htmx:confirm hook below: replaying it here
  // as well could send the same POST twice.
  document.addEventListener(
    "submit",
    (e) => {
      const form = e.target;
      if (!(form instanceof HTMLFormElement) || form.dataset.ogarPopFresh || !stale()) return;
      if (htmxHandles(form, e.submitter)) return;
      e.preventDefault();
      writeWindowCookie(name)
        .catch(() => {})
        // Replay on a later task: if the write settles while the original
        // submit event is still being dispatched, the form is still firing
        // submission events and the browser silently ignores requestSubmit.
        .then(() => new Promise((resolve) => setTimeout(resolve, 0)))
        .then(() => {
          form.dataset.ogarPopFresh = "1";
          try {
            form.requestSubmit(e.submitter || undefined);
          } finally {
            delete form.dataset.ogarPopFresh;
          }
        });
    },
    true,
  );
  // htmx 2: hold the request on htmx:confirm and issue it once the cookie is
  // fresh. `issueRequest(false)` runs htmx's own confirmation again, so an
  // hx-confirm dialog is still shown; `reissuing` stops this hook from holding
  // the same request a second time when the cookie write failed.
  let reissuing = false;
  document.addEventListener("htmx:confirm", (e) => {
    if (reissuing || !stale()) return;
    e.preventDefault();
    writeWindowCookie(name)
      .catch(() => {})
      .then(() => {
        reissuing = true;
        try {
          e.detail.issueRequest(false);
        } finally {
          reissuing = false;
        }
      });
  });
}

const HX_VERBS = ["get", "post", "put", "patch", "delete"]
  .flatMap((v) => [`[hx-${v}]`, `[data-hx-${v}]`])
  .join(",");

/** Whether htmx, not the browser, sends this form's submission. */
function htmxHandles(form, submitter) {
  if (typeof htmx === "undefined") return false;
  // htmx processes nothing inside hx-disable, so the browser sends that form.
  if (form.closest("[hx-disable],[data-hx-disable]")) return false;
  if (form.matches(HX_VERBS) || (submitter && submitter.matches(HX_VERBS))) return true;
  const boost = form.closest("[hx-boost],[data-hx-boost]");
  return !!boost && (boost.getAttribute("hx-boost") ?? boost.getAttribute("data-hx-boost")) === "true";
}

/**
 * Write a fresh proof and reload, once. A second call within 15 s means the
 * server refused this browser's key (a cookie copied from elsewhere, or a
 * cleared key store), so the page shows #ogar-pop-failed instead of looping.
 */
export async function refreshAndReload(name) {
  const mark = "ogar-pop-refresh";
  const fail = () => {
    sessionStorage.removeItem(mark);
    const failed = document.getElementById("ogar-pop-failed");
    if (failed) failed.hidden = false;
  };
  const last = Number(sessionStorage.getItem(mark) || 0);
  if (Date.now() - last < 15000) return fail();
  sessionStorage.setItem(mark, String(Date.now()));
  try {
    await writeWindowCookie(name);
  } catch {
    // No Ed25519 in this browser, or no IndexedDB (private mode): say so
    // instead of waiting forever.
    return fail();
  }
  location.reload();
}

// Boot from the module's own URL: ?cookie=NAME&mode=keep|refresh.
if (typeof document !== "undefined") {
  const q = new URL(import.meta.url).searchParams;
  const name = q.get("cookie");
  const mode = q.get("mode");
  if (name && /^[A-Za-z0-9_-]+$/.test(name)) {
    if (mode === "keep" && isSupported()) {
      // Reaching a normal page means any earlier refresh worked.
      sessionStorage.removeItem("ogar-pop-refresh");
      keepFresh(name);
    }
    if (mode === "refresh") {
      if (isSupported()) refreshAndReload(name);
      else document.getElementById("ogar-pop-failed")?.removeAttribute("hidden");
    }
  }
}

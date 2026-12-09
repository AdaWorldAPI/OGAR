//! Proof of possession: a copied token or session cookie stops working.
//!
//! A token (or a session cookie) names a **device key** by its thumbprint. The
//! browser generated that key itself with WebCrypto, `extractable: false`, and
//! keeps it in IndexedDB as an opaque handle: script can ask it to sign, but no
//! API returns its bytes. The server accepts the token only together with a
//! fresh signature from that key, so a token or cookie copied to another
//! browser is refused there.
//!
//! # Two proof shapes
//!
//! * [`request`]: one proof per request, bound to the method, the path and the
//!   token, single use. For API calls a script makes with `fetch`, where it can
//!   add a header. This is the shape of DPoP (RFC 9449), deliberately **not**
//!   wire-compatible with it: a length-prefixed binary payload instead of a
//!   JWS, and a SHA-384 thumbprint of the raw Ed25519 key instead of a JWK
//!   thumbprint.
//! * [`window`]: one proof per time window, carried in a cookie the page's
//!   script refreshes. For a server-rendered application, where page loads,
//!   links and form posts are made by the browser itself and cannot carry a
//!   header. A copied cookie set then works for at most the window (two
//!   minutes by default), never for the session's lifetime.
//!
//! The two use different domain separators, so a proof of one shape never
//! verifies as the other.
//!
//! # What this does NOT defend against
//!
//! * **Script running in the page can still sign.** A non-extractable key
//!   cannot be stolen by injected script, but it can be used for as long as
//!   that script runs. Copy once, use anywhere becomes keep running code in
//!   that browser. An improvement, not immunity.
//! * **A window proof is reusable inside its window.** Whoever copies the
//!   session cookie together with the current window cookie can use both until
//!   the window closes, and never after.
//! * **The replay cache is per process.** On several instances the bound on
//!   replaying a request proof elsewhere is [`MAX_SKEW_SECONDS`], not the cache.
//! * **The device is the credential.** This authenticates the browser profile,
//!   not the person in front of it.
//!
//! # The browser half
//!
//! [`CLIENT_JS`] is the matching ES module. Serve it from your own origin and
//! load it as `<script type="module" src="…?cookie=NAME&mode=keep">`; see the
//! module's header for the modes.

use std::collections::HashMap;
use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ogar_encryption::hash::sha384;
use ogar_encryption::sign::{PUBLIC_KEY_LEN, SIGNATURE_LEN, verify as ed25519_verify};

/// The browser half: an ES module, to be served from the consumer's origin.
pub const CLIENT_JS: &str = include_str!("../client/ogar-pop.js");

/// How far a request proof's timestamp may sit from the server clock, in
/// seconds, in either direction.
pub const MAX_SKEW_SECONDS: i64 = 30;

/// Why a proof was refused.
///
/// A server answers every variant with the same refusal: a caller probing the
/// verifier learns nothing from the difference. The variants exist for the
/// server's own logs and for tests that must show which property held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopError {
    /// Not the wire form, a wrong domain separator, or a wrong length.
    Malformed,
    /// The signature does not verify under the key the proof carries.
    BadSignature,
    /// A valid proof from another key than the one the token names: the
    /// stolen-token case.
    WrongKey,
    /// Method or path differ from the request carrying the proof.
    BindingMismatch,
    /// The timestamp is outside the accepted window.
    Stale,
    /// The proof id was used before.
    Replayed,
    /// The proof belongs to another token.
    TokenMismatch,
}

impl PopError {
    /// A short description for logs.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "malformed proof",
            Self::BadSignature => "signature did not verify",
            Self::WrongKey => "proof key is not the key this token is bound to",
            Self::BindingMismatch => "method/path do not match the request",
            Self::Stale => "timestamp outside the accepted window",
            Self::Replayed => "proof id already used",
            Self::TokenMismatch => "proof is not bound to this access token",
        }
    }
}

/// The value a token or session stores to name its key: SHA-384 of the raw
/// 32-byte Ed25519 public key, base64url without padding.
#[must_use]
pub fn thumbprint(public_key: &[u8; PUBLIC_KEY_LEN]) -> String {
    URL_SAFE_NO_PAD.encode(sha384(public_key))
}

/// A proof split into its parts, signature not yet checked.
///
/// Wire form: `base64url(public key) "." base64url(payload) "." base64url(signature)`.
/// The signed bytes are kept as received, never re-serialized: verifying a
/// signature over bytes the sender never produced would turn any
/// parse/serialize asymmetry into a bypass.
struct Wire {
    public_key: [u8; PUBLIC_KEY_LEN],
    payload: Vec<u8>,
    signature: [u8; SIGNATURE_LEN],
}

impl Wire {
    fn parse(wire: &str) -> Result<Self, PopError> {
        let mut parts = wire.split('.');
        let (Some(pk), Some(pl), Some(sg), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(PopError::Malformed);
        };
        let dec = |s: &str| URL_SAFE_NO_PAD.decode(s).map_err(|_| PopError::Malformed);
        Ok(Self {
            public_key: dec(pk)?
                .as_slice()
                .try_into()
                .map_err(|_| PopError::Malformed)?,
            payload: dec(pl)?,
            signature: dec(sg)?
                .as_slice()
                .try_into()
                .map_err(|_| PopError::Malformed)?,
        })
    }

    fn encode(
        public_key: &[u8; PUBLIC_KEY_LEN],
        payload: &[u8],
        signature: &[u8; SIGNATURE_LEN],
    ) -> String {
        format!(
            "{}.{}.{}",
            URL_SAFE_NO_PAD.encode(public_key),
            URL_SAFE_NO_PAD.encode(payload),
            URL_SAFE_NO_PAD.encode(signature)
        )
    }

    fn signature_holds(&self) -> bool {
        ed25519_verify(&self.public_key, &self.payload, &self.signature)
    }
}

/// Reads fixed fields off a payload, refusing short input instead of panicking.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8], domain: &[u8]) -> Result<Self, PopError> {
        if !bytes.starts_with(domain) {
            return Err(PopError::Malformed);
        }
        Ok(Self {
            bytes,
            at: domain.len(),
        })
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], PopError> {
        let end = self.at.checked_add(n).ok_or(PopError::Malformed)?;
        let s = self.bytes.get(self.at..end).ok_or(PopError::Malformed)?;
        self.at = end;
        Ok(s)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], PopError> {
        self.take(N)?.try_into().map_err(|_| PopError::Malformed)
    }

    fn i64(&mut self) -> Result<i64, PopError> {
        Ok(i64::from_le_bytes(self.array()?))
    }

    fn string(&mut self) -> Result<String, PopError> {
        let len = u32::from_le_bytes(self.array()?) as usize;
        let s = std::str::from_utf8(self.take(len)?).map_err(|_| PopError::Malformed)?;
        Ok(s.to_string())
    }

    /// Trailing bytes are refused: two wire forms verifying to one payload
    /// would let a captured proof be extended while its signature still held.
    fn end(self) -> Result<(), PopError> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err(PopError::Malformed)
        }
    }
}

/// Seen proof ids, so one request proof cannot be used twice. Per process.
#[derive(Default)]
pub struct ReplayCache {
    seen: Mutex<HashMap<[u8; 16], i64>>,
}

impl ReplayCache {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `jti` for a proof issued at `iat`, or refuse it as
    /// [`PopError::Replayed`]. An entry is held until `iat + MAX_SKEW_SECONDS`,
    /// the last second the clock check still accepts that proof. Counting from
    /// first acceptance instead would drop the entry early when the client's
    /// clock runs ahead, and the same proof would pass a second time.
    ///
    /// # Errors
    ///
    /// [`PopError::Replayed`] when `jti` was recorded before.
    pub fn check_and_insert(&self, jti: [u8; 16], iat: i64, now: i64) -> Result<(), PopError> {
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        seen.retain(|_, &mut until| until >= now);
        if seen
            .insert(jti, iat.saturating_add(MAX_SKEW_SECONDS))
            .is_some()
        {
            return Err(PopError::Replayed);
        }
        Ok(())
    }

    /// How many ids are held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Whether no id is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// One proof per request, bound to method, path and token, single use.
pub mod request {
    use super::{MAX_SKEW_SECONDS, PopError, Reader, ReplayCache, Wire, sha384, thumbprint};
    use ogar_encryption::sign::{PUBLIC_KEY_LEN, SIGNATURE_LEN};

    /// Domain separator, version-pinned.
    pub const DOMAIN: &[u8] = b"OGAR-POP-REQ-v1";

    /// The fields a request proof commits to.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Payload {
        /// HTTP method.
        pub method: String,
        /// Request path, without the query.
        pub path: String,
        /// Unix seconds.
        pub iat: i64,
        /// Unique per proof, 16 random bytes.
        pub jti: [u8; 16],
        /// SHA-384 of the token the proof accompanies.
        pub ath: [u8; 48],
    }

    impl Payload {
        /// The signed bytes:
        /// `DOMAIN ‖ len(method) ‖ method ‖ len(path) ‖ path ‖ iat ‖ jti ‖ ath`,
        /// integers little-endian. The length prefixes keep ("GE","T/x") and
        /// ("GET","/x") apart.
        #[must_use]
        pub fn to_signing_bytes(&self) -> Vec<u8> {
            let mut b = Vec::with_capacity(DOMAIN.len() + self.method.len() + self.path.len() + 80);
            b.extend_from_slice(DOMAIN);
            for f in [self.method.as_bytes(), self.path.as_bytes()] {
                b.extend_from_slice(&u32::try_from(f.len()).unwrap_or(u32::MAX).to_le_bytes());
                b.extend_from_slice(f);
            }
            b.extend_from_slice(&self.iat.to_le_bytes());
            b.extend_from_slice(&self.jti);
            b.extend_from_slice(&self.ath);
            b
        }

        /// Read signed bytes back.
        ///
        /// # Errors
        ///
        /// [`PopError::Malformed`] for a wrong domain, a short or a long payload.
        pub fn parse(bytes: &[u8]) -> Result<Self, PopError> {
            let mut r = Reader::new(bytes, DOMAIN)?;
            let p = Self {
                method: r.string()?,
                path: r.string()?,
                iat: r.i64()?,
                jti: r.array()?,
                ath: r.array()?,
            };
            r.end()?;
            Ok(p)
        }
    }

    /// SHA-384 of a token, for [`Payload::ath`].
    #[must_use]
    pub fn token_hash(token: &str) -> [u8; 48] {
        sha384(token.as_bytes())
    }

    /// The wire form of a signed payload (tests; the browser builds its own).
    #[must_use]
    pub fn encode(
        public_key: &[u8; PUBLIC_KEY_LEN],
        payload: &Payload,
        signature: &[u8; SIGNATURE_LEN],
    ) -> String {
        Wire::encode(public_key, &payload.to_signing_bytes(), signature)
    }

    /// Verify a request proof against the request it arrived on and the token
    /// it accompanies. The path comes from the request, never from the proof.
    ///
    /// The signature is checked before the replay cache is touched, so a caller
    /// without a valid signature cannot grow the cache.
    ///
    /// # Errors
    ///
    /// The first property that does not hold.
    pub fn verify(
        wire: &str,
        method: &str,
        path: &str,
        token: &str,
        bound_thumbprint: &str,
        now: i64,
        cache: &ReplayCache,
    ) -> Result<(), PopError> {
        let w = Wire::parse(wire)?;
        let p = Payload::parse(&w.payload)?;
        if !w.signature_holds() {
            return Err(PopError::BadSignature);
        }
        // "Some key signed this" is not enough: it must be the key the token
        // names, or an attacker signs with a fresh key of their own.
        if thumbprint(&w.public_key) != bound_thumbprint {
            return Err(PopError::WrongKey);
        }
        if p.ath != token_hash(token) {
            return Err(PopError::TokenMismatch);
        }
        if p.method != method || p.path != path {
            return Err(PopError::BindingMismatch);
        }
        // Saturating: `iat` is attacker-chosen, and a wrapped difference would
        // panic in a debug build or pass the check in a release build.
        if now.saturating_sub(p.iat).unsigned_abs() > MAX_SKEW_SECONDS.unsigned_abs() {
            return Err(PopError::Stale);
        }
        cache.check_and_insert(p.jti, p.iat, now)
    }
}

/// One proof per time window, carried in a cookie the page refreshes.
pub mod window {
    use super::{PopError, Reader, Wire, thumbprint};
    use ogar_encryption::sign::{PUBLIC_KEY_LEN, SIGNATURE_LEN};

    /// Domain separator, version-pinned and distinct from the request proof's.
    pub const DOMAIN: &[u8] = b"OGAR-POP-WIN-v1";

    /// How old a window proof may be, in seconds, by default.
    pub const DEFAULT_MAX_AGE: i64 = 120;

    /// How far ahead of the server clock a window proof may be dated.
    pub const MAX_FUTURE_SKEW: i64 = 30;

    /// The fields a window proof commits to.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Payload {
        /// Unix seconds.
        pub iat: i64,
        /// 16 random bytes, so two proofs of one second differ.
        pub nonce: [u8; 16],
    }

    impl Payload {
        /// The signed bytes: `DOMAIN ‖ iat ‖ nonce`, `iat` little-endian.
        #[must_use]
        pub fn to_signing_bytes(&self) -> Vec<u8> {
            let mut b = Vec::with_capacity(DOMAIN.len() + 24);
            b.extend_from_slice(DOMAIN);
            b.extend_from_slice(&self.iat.to_le_bytes());
            b.extend_from_slice(&self.nonce);
            b
        }

        /// Read signed bytes back.
        ///
        /// # Errors
        ///
        /// [`PopError::Malformed`] for a wrong domain, a short or a long payload.
        pub fn parse(bytes: &[u8]) -> Result<Self, PopError> {
            let mut r = Reader::new(bytes, DOMAIN)?;
            let p = Self {
                iat: r.i64()?,
                nonce: r.array()?,
            };
            r.end()?;
            Ok(p)
        }
    }

    /// The wire form of a signed payload (tests; the browser builds its own).
    #[must_use]
    pub fn encode(
        public_key: &[u8; PUBLIC_KEY_LEN],
        payload: &Payload,
        signature: &[u8; SIGNATURE_LEN],
    ) -> String {
        Wire::encode(public_key, &payload.to_signing_bytes(), signature)
    }

    /// Verify a window proof and return the thumbprint of the key that signed
    /// it: at sign-in, the key a new session is bound to.
    ///
    /// # Errors
    ///
    /// [`PopError::Malformed`], [`PopError::BadSignature`], or
    /// [`PopError::Stale`] when the proof is older than `max_age` seconds or
    /// dated more than [`MAX_FUTURE_SKEW`] ahead.
    pub fn verify(wire: &str, now: i64, max_age: i64) -> Result<String, PopError> {
        let w = Wire::parse(wire)?;
        let p = Payload::parse(&w.payload)?;
        if !w.signature_holds() {
            return Err(PopError::BadSignature);
        }
        // Saturating, as in `request::verify`: `iat` comes from the proof.
        if now.saturating_sub(p.iat) > max_age || p.iat.saturating_sub(now) > MAX_FUTURE_SKEW {
            return Err(PopError::Stale);
        }
        Ok(thumbprint(&w.public_key))
    }

    /// Verify a window proof for a session bound to `bound_thumbprint`.
    ///
    /// # Errors
    ///
    /// As [`verify`], and [`PopError::WrongKey`] when another key signed it:
    /// the copied-cookie case.
    pub fn verify_bound(
        wire: &str,
        bound_thumbprint: &str,
        now: i64,
        max_age: i64,
    ) -> Result<(), PopError> {
        if verify(wire, now, max_age)? == bound_thumbprint {
            Ok(())
        } else {
            Err(PopError::WrongKey)
        }
    }
}

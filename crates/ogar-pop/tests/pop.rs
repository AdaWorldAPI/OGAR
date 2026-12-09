//! Gates for both proof shapes, and the agreement with the browser module.

use ogar_encryption::sign::Keypair;
use ogar_pop::{MAX_SKEW_SECONDS, PopError, ReplayCache, request, thumbprint, window};

const TOKEN: &str = "stand-in.for-a.token";

fn req(method: &str, path: &str, iat: i64, jti: u8) -> request::Payload {
    request::Payload {
        method: method.into(),
        path: path.into(),
        iat,
        jti: [jti; 16],
        ath: request::token_hash(TOKEN),
    }
}

fn req_wire(kp: &Keypair, p: &request::Payload) -> String {
    request::encode(&kp.public_key(), p, &kp.sign(&p.to_signing_bytes()))
}

fn win_wire(kp: &Keypair, iat: i64) -> String {
    let p = window::Payload {
        iat,
        nonce: [3; 16],
    };
    window::encode(&kp.public_key(), &p, &kp.sign(&p.to_signing_bytes()))
}

fn key() -> (Keypair, String) {
    let kp = Keypair::generate().expect("CSPRNG");
    let tp = thumbprint(&kp.public_key());
    (kp, tp)
}

// ---- request proofs -------------------------------------------------------

#[test]
fn r1_the_key_holder_is_admitted_and_a_stolen_token_is_not() {
    let (kp, tp) = key();
    let cache = ReplayCache::new();
    let ok = req_wire(&kp, &req("GET", "/api/x", 1_000, 1));
    assert_eq!(
        request::verify(&ok, "GET", "/api/x", TOKEN, &tp, 1_000, &cache),
        Ok(())
    );

    // The thief has the token and signs a perfect proof with a key of their own.
    let (thief, _) = key();
    let w = req_wire(&thief, &req("GET", "/api/x", 1_000, 2));
    assert_eq!(
        request::verify(&w, "GET", "/api/x", TOKEN, &tp, 1_000, &cache),
        Err(PopError::WrongKey)
    );
}

#[test]
fn r2_a_proof_works_once_for_one_method_path_and_token() {
    let (kp, tp) = key();
    let cache = ReplayCache::new();
    let w = req_wire(&kp, &req("GET", "/api/x", 1_000, 3));
    assert_eq!(
        request::verify(&w, "GET", "/api/x", TOKEN, &tp, 1_000, &cache),
        Ok(())
    );
    assert_eq!(
        request::verify(&w, "GET", "/api/x", TOKEN, &tp, 1_000, &cache),
        Err(PopError::Replayed)
    );
    let w = req_wire(&kp, &req("GET", "/health", 1_000, 4));
    assert_eq!(
        request::verify(&w, "POST", "/api/admin", TOKEN, &tp, 1_000, &cache),
        Err(PopError::BindingMismatch)
    );
    let w = req_wire(&kp, &req("GET", "/api/x", 1_000, 5));
    assert_eq!(
        request::verify(&w, "GET", "/api/x", "another.token", &tp, 1_000, &cache),
        Err(PopError::TokenMismatch)
    );
}

#[test]
fn r3_request_proofs_expire_both_ways_and_the_boundary_is_inside() {
    let (kp, tp) = key();
    let cache = ReplayCache::new();
    let w = req_wire(&kp, &req("GET", "/x", 1_000, 6));
    for now in [1_000 + MAX_SKEW_SECONDS + 1, 1_000 - MAX_SKEW_SECONDS - 1] {
        assert_eq!(
            request::verify(&w, "GET", "/x", TOKEN, &tp, now, &cache),
            Err(PopError::Stale)
        );
    }
    assert_eq!(
        request::verify(
            &w,
            "GET",
            "/x",
            TOKEN,
            &tp,
            1_000 + MAX_SKEW_SECONDS,
            &cache
        ),
        Ok(())
    );
}

#[test]
fn r4_tampering_truncation_and_trailing_bytes_are_refused_without_panic() {
    let (kp, tp) = key();
    let cache = ReplayCache::new();
    let p = req("GET", "/x", 1_000, 7);
    let sig = kp.sign(&p.to_signing_bytes());
    let mut bytes = p.to_signing_bytes();
    *bytes.last_mut().unwrap() ^= 1;
    let w = format!("{}.{}.{}", b64(&kp.public_key()), b64(&bytes), b64(&sig));
    assert_eq!(
        request::verify(&w, "GET", "/x", TOKEN, &tp, 1_000, &cache),
        Err(PopError::BadSignature)
    );

    let full = p.to_signing_bytes();
    for n in 0..full.len() {
        assert!(request::Payload::parse(&full[..n]).is_err(), "cut at {n}");
    }
    let mut long = full.clone();
    long.push(0);
    assert_eq!(request::Payload::parse(&long), Err(PopError::Malformed));
    for w in ["", ".", "..", "a.b.c", "a.b.c.d", "!!!.???.***"] {
        assert!(
            request::verify(w, "GET", "/x", TOKEN, &tp, 0, &cache).is_err(),
            "{w:?}"
        );
    }
    // Length prefixes keep shifted fields apart.
    assert_ne!(
        req("GET", "/x", 1, 0).to_signing_bytes(),
        req("GE", "T/x", 1, 0).to_signing_bytes()
    );
}

#[test]
fn r5_a_bad_signature_never_reaches_the_cache_and_the_cache_forgets() {
    let (_, tp) = key();
    let (thief, _) = key();
    let cache = ReplayCache::new();
    for i in 0..16u8 {
        let _ = request::verify(
            &req_wire(&thief, &req("GET", "/x", 1_000, i)),
            "GET",
            "/x",
            TOKEN,
            &tp,
            1_000,
            &cache,
        );
    }
    assert!(cache.is_empty());
    for i in 0..10u8 {
        cache.check_and_insert([i; 16], 1_000, 1_000).unwrap();
    }
    cache
        .check_and_insert([99; 16], 1_000, 1_000 + MAX_SKEW_SECONDS + 1)
        .unwrap();
    assert_eq!(cache.len(), 1);
}

#[test]
fn r6_a_proof_from_a_fast_clock_stays_single_use_for_its_whole_life() {
    // The client's clock is 30 s ahead: issued at 1000, first seen at 970.
    let (sk, tp) = key();
    let cache = ReplayCache::new();
    let wire = req_wire(&sk, &req("GET", "/x", 1_000, 7));
    let at = |now| request::verify(&wire, "GET", "/x", TOKEN, &tp, now, &cache);
    at(970).unwrap();
    // 31 s after first acceptance the proof is still inside the skew window.
    assert_eq!(at(1_001), Err(PopError::Replayed));
    assert_eq!(at(1_030), Err(PopError::Replayed));
    // Past iat + skew the clock check refuses it on its own.
    assert_eq!(at(1_031), Err(PopError::Stale));
}

#[test]
fn r7_extreme_timestamps_are_stale_not_a_panic_or_a_pass() {
    let (kp, tp) = key();
    let cache = ReplayCache::new();
    for iat in [i64::MIN, i64::MAX, 1_000_i64.wrapping_sub(i64::MIN)] {
        let wire = req_wire(&kp, &req("GET", "/x", iat, 9));
        let r = request::verify(&wire, "GET", "/x", TOKEN, &tp, 1_000, &cache);
        assert_eq!(r, Err(PopError::Stale), "iat {iat}");
        assert_eq!(
            window::verify(&win_wire(&kp, iat), 1_000, window::DEFAULT_MAX_AGE),
            Err(PopError::Stale),
            "iat {iat}"
        );
    }
    assert!(cache.is_empty());
}

// ---- window proofs --------------------------------------------------------

#[test]
fn w1_a_window_proof_names_its_key_and_another_key_is_refused() {
    let (kp, tp) = key();
    let w = win_wire(&kp, 1_000);
    assert_eq!(window::verify(&w, 1_000, 120).as_deref(), Ok(tp.as_str()));
    assert_eq!(window::verify_bound(&w, &tp, 1_000, 120), Ok(()));
    let (other, other_tp) = key();
    assert_ne!(tp, other_tp);
    assert_eq!(
        window::verify_bound(&win_wire(&other, 1_000), &tp, 1_000, 120),
        Err(PopError::WrongKey),
        "a copied session cookie with a proof from another browser"
    );
}

#[test]
fn w2_window_age_and_future_skew_bounds_hold_at_their_edges() {
    let (kp, tp) = key();
    let w = win_wire(&kp, 1_000);
    assert_eq!(window::verify_bound(&w, &tp, 1_120, 120), Ok(()));
    assert_eq!(
        window::verify_bound(&w, &tp, 1_121, 120),
        Err(PopError::Stale)
    );
    assert_eq!(
        window::verify_bound(&w, &tp, 1_000 - window::MAX_FUTURE_SKEW, 120),
        Ok(())
    );
    assert_eq!(
        window::verify_bound(&w, &tp, 1_000 - window::MAX_FUTURE_SKEW - 1, 120),
        Err(PopError::Stale)
    );
    // A shorter max age silences a proof the longer one admits.
    assert_eq!(
        window::verify_bound(&w, &tp, 1_060, 30),
        Err(PopError::Stale)
    );
}

#[test]
fn w3_the_two_shapes_never_verify_as_each_other() {
    let (kp, tp) = key();
    let cache = ReplayCache::new();
    let w = win_wire(&kp, 1_000);
    assert_eq!(
        request::verify(&w, "GET", "/x", TOKEN, &tp, 1_000, &cache),
        Err(PopError::Malformed)
    );
    let r = req_wire(&kp, &req("GET", "/x", 1_000, 8));
    assert_eq!(window::verify(&r, 1_000, 120), Err(PopError::Malformed));
}

#[test]
fn w4_window_payloads_refuse_truncation_and_trailing_bytes() {
    let full = window::Payload {
        iat: 5,
        nonce: [1; 16],
    }
    .to_signing_bytes();
    for n in 0..full.len() {
        assert!(window::Payload::parse(&full[..n]).is_err(), "cut at {n}");
    }
    let mut long = full.clone();
    long.push(0);
    assert_eq!(window::Payload::parse(&long), Err(PopError::Malformed));
}

// ---- agreement with client/ogar-pop.js ------------------------------------
//
// Produced by running the module itself under node 22 (its requestPayload /
// windowPayload, signed with node's WebCrypto Ed25519), never by this crate.
// A change on either side that breaks the agreement fails here instead of in a
// browser that silently cannot sign in.

const JS_REQ_HEX: &str = "4f4741522d504f502d5245512d763103000000474554060000002f6170692f7800f1536500000000ababababababababababababababababcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
const JS_WIN_HEX: &str =
    "4f4741522d504f502d57494e2d763100f1536500000000abababababababababababababababab";
const JS_WIN_WIRE: &str = "jGBEpq7upPaEQZYpe3lHPcEgLC0v8kR0wy74MCFv1P8.T0dBUi1QT1AtV0lOLXYxAPFTZQAAAACrq6urq6urq6urq6urq6ur.htjln5EFnYBlJhb03h8T2XPivBYmM8i_Hli0UVppaCkSqwSZtyhgWYBpnL1hO4whnK2WjEEwq6oDnJ3spzGMAQ";
const JS_REQ_WIRE: &str = "jGBEpq7upPaEQZYpe3lHPcEgLC0v8kR0wy74MCFv1P8.T0dBUi1QT1AtUkVRLXYxBAAAAFBPU1QGAAAAL2FwaS94APFTZQAAAAAHBwcHBwcHBwcHBwcHBwcHJ6TUnJUuJ5nTsI2ow4aLYR9PMdoLfzXVJif5d4MBheHrUgQba9zye3dJZUC42UTg.yGQvpBSlh38n6sFvcAL-y9wNkkApnOPUB4DfAsEe1eceWpT1cYrOXrBM9y9vnh-YJrWjv5V21qdEMzuP57oFBg";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn b64(b: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

#[test]
fn j1_rust_builds_the_same_bytes_as_the_browser_module() {
    let r = request::Payload {
        method: "GET".into(),
        path: "/api/x".into(),
        iat: 1_700_000_000,
        jti: [0xab; 16],
        ath: [0xcd; 48],
    };
    assert_eq!(hex(&r.to_signing_bytes()), JS_REQ_HEX);
    let w = window::Payload {
        iat: 1_700_000_000,
        nonce: [0xab; 16],
    };
    assert_eq!(hex(&w.to_signing_bytes()), JS_WIN_HEX);
}

#[test]
fn j2_proofs_signed_by_browser_webcrypto_verify_here() {
    let tp = window::verify(JS_WIN_WIRE, 1_700_000_000, 120).expect("browser window proof");
    let cache = ReplayCache::new();
    assert_eq!(
        request::verify(
            JS_REQ_WIRE,
            "POST",
            "/api/x",
            "tok-1",
            &tp,
            1_700_000_000,
            &cache
        ),
        Ok(()),
        "the browser's request proof, bound to the key its window proof named"
    );
}

#[test]
fn j3_the_module_constant_is_the_client_file() {
    assert!(ogar_pop::CLIENT_JS.contains("OGAR-POP-REQ-v1"));
    assert!(ogar_pop::CLIENT_JS.contains("OGAR-POP-WIN-v1"));
    assert!(ogar_pop::CLIENT_JS.contains("/* extractable = */ false"));
}

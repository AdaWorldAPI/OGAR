//! The KV v2 protocol against a recorded transport. Synthetic data only.

use std::cell::RefCell;

use ogar_secrets::{CredentialProvider, ProviderError, SecretPath};
use ogar_secrets_vault::{
    ConfigError, HttpRequest, HttpResponse, HttpTransport, StaticToken, TransportError,
    VaultConfig, VaultProvider, VaultToken,
};
use zeroize::Zeroizing;

const PATH: &str = "kv/data/lab/tenants/1001/sentinel-rs/graph/app";

/// One recorded request: the URL and the headers.
type Seen = (String, Vec<(&'static str, String)>);

/// Answers every request with one canned response and records what it was sent.
struct Canned {
    answer: Option<(u16, String)>,
    seen: RefCell<Vec<Seen>>,
}

impl Canned {
    fn new(status: u16, body: &str) -> Self {
        Self {
            answer: Some((status, body.to_string())),
            seen: RefCell::new(Vec::new()),
        }
    }
    fn down() -> Self {
        Self {
            answer: None,
            seen: RefCell::new(Vec::new()),
        }
    }
}

impl HttpTransport for Canned {
    fn get(&self, r: &HttpRequest) -> Result<HttpResponse, TransportError> {
        let headers = r
            .headers
            .iter()
            .map(|(n, v)| (*n, v.as_str().to_string()))
            .collect();
        self.seen.borrow_mut().push((r.url.clone(), headers));
        let (status, body) = self.answer.clone().ok_or(TransportError)?;
        Ok(HttpResponse {
            status,
            body: Zeroizing::new(body.into_bytes()),
        })
    }
}

fn ok_body(secret_json: &str, version: u32) -> String {
    format!(
        r#"{{"request_id":"r","data":{{"data":{{"client_id":"synthetic-app","client_secret":{secret_json}}},"metadata":{{"created_time":"2026-12-01T00:00:00Z","deletion_time":"","destroyed":false,"version":{version}}}}}}}"#
    )
}

fn provider(t: Canned) -> VaultProvider<Canned, StaticToken> {
    let cfg = VaultConfig::new("https://vault.example:8200/", "client_secret").unwrap();
    VaultProvider::new(cfg, t, StaticToken::new("synthetic-token".into()))
}

fn path() -> SecretPath {
    SecretPath::parse(PATH).unwrap()
}

fn fetch(t: Canned, version: Option<u32>) -> Result<(u32, String), ProviderError> {
    provider(t)
        .fetch(&path(), version)
        .map(|m| (m.version, m.secret.expose().as_str().to_owned()))
}

#[test]
fn k1_latest_builds_the_kv2_request_and_reads_the_field() {
    let p = provider(Canned::new(200, &ok_body(r#""synthetic-secret-v4""#, 4)));
    let m = p.fetch(&path(), None).unwrap();
    assert_eq!(m.version, 4);
    assert_eq!(m.secret.expose().as_str(), "synthetic-secret-v4");
    let seen = p.transport().seen.borrow();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, format!("https://vault.example:8200/v1/{PATH}"));
    assert_eq!(
        seen[0].1,
        vec![("X-Vault-Token", "synthetic-token".to_string())]
    );
}

#[test]
fn k2_a_version_is_asked_and_checked() {
    let p = provider(Canned::new(200, &ok_body(r#""synthetic-secret-v3""#, 3)));
    assert_eq!(p.fetch(&path(), Some(3)).unwrap().version, 3);
    assert_eq!(
        p.transport().seen.borrow()[0].0,
        format!("https://vault.example:8200/v1/{PATH}?version=3")
    );
    // The server answers with another version than the one asked: refused.
    assert_eq!(
        fetch(Canned::new(200, &ok_body(r#""x""#, 4)), Some(3)),
        Err(ProviderError::Integrity)
    );
}

#[test]
fn k3_status_codes_map_to_provider_errors() {
    let cases: [(u16, Option<u32>, ProviderError); 7] = [
        (404, None, ProviderError::NotFound),
        (404, Some(2), ProviderError::VersionNotFound),
        (401, None, ProviderError::PermissionDenied),
        (403, None, ProviderError::PermissionDenied),
        (503, None, ProviderError::Sealed),
        (500, None, ProviderError::Unreachable),
        (429, None, ProviderError::Unreachable),
    ];
    for (status, version, want) in cases {
        assert_eq!(
            fetch(Canned::new(status, "{}"), version),
            Err(want),
            "{status}"
        );
    }
    assert_eq!(fetch(Canned::down(), None), Err(ProviderError::Unreachable));
}

#[test]
fn k4_deleted_and_destroyed_versions_are_gone() {
    let deleted = r#"{"data":{"data":null,"metadata":{"deletion_time":"2026-12-02T00:00:00Z","destroyed":false,"version":2}}}"#;
    let destroyed =
        r#"{"data":{"data":null,"metadata":{"deletion_time":"","destroyed":true,"version":2}}}"#;
    assert_eq!(
        fetch(Canned::new(200, deleted), Some(2)),
        Err(ProviderError::VersionNotFound)
    );
    assert_eq!(
        fetch(Canned::new(200, destroyed), Some(2)),
        Err(ProviderError::VersionNotFound)
    );
    assert_eq!(
        fetch(Canned::new(200, deleted), None),
        Err(ProviderError::NotFound)
    );
    // The deletion marker alone refuses, even if a stale proxy still returns data.
    let marked = r#"{"data":{"data":{"client_secret":"old"},"metadata":{"deletion_time":"2026-12-02T00:00:00Z","destroyed":false,"version":2}}}"#;
    assert_eq!(
        fetch(Canned::new(200, marked), Some(2)),
        Err(ProviderError::VersionNotFound)
    );
}

#[test]
fn k5_a_missing_or_malformed_field_is_an_integrity_failure() {
    let no_field = r#"{"data":{"data":{"client_id":"a"},"metadata":{"deletion_time":"","destroyed":false,"version":1}}}"#;
    let number = r#"{"data":{"data":{"client_secret":42},"metadata":{"deletion_time":"","destroyed":false,"version":1}}}"#;
    let no_meta = r#"{"data":{"data":{"client_secret":"a"}}}"#;
    for body in [no_field, number, no_meta, "not json", r#"{"errors":[]}"#] {
        assert_eq!(
            fetch(Canned::new(200, body), None),
            Err(ProviderError::Integrity),
            "{body}"
        );
    }
}

#[test]
fn k6_escaped_secrets_decode() {
    assert_eq!(
        fetch(Canned::new(200, &ok_body(r#""a\"b\\cé""#, 1)), None),
        Ok((1, "a\"b\\cé".to_string()))
    );
}

#[test]
fn k7_namespace_header_is_sent() {
    let cfg = VaultConfig::new("https://bao.example", "client_secret")
        .unwrap()
        .with_namespace("tenants/fabrikam")
        .unwrap();
    let p = VaultProvider::new(
        cfg,
        Canned::new(200, &ok_body(r#""s""#, 1)),
        StaticToken::new("t".into()),
    );
    p.fetch(&path(), None).unwrap();
    let seen = p.transport().seen.borrow();
    assert!(
        seen[0]
            .1
            .contains(&("X-Vault-Namespace", "tenants/fabrikam".to_string()))
    );
}

#[test]
fn k8_addresses_must_be_https_or_local() {
    for ok in [
        "https://vault.example",
        "https://10.0.0.5:8200",
        "http://127.0.0.1:8200",
        "http://localhost:8200",
        "http://[::1]:8200",
    ] {
        assert!(VaultConfig::new(ok, "value").is_ok(), "{ok}");
    }
    for (bad, why) in [
        ("http://vault.example:8200", ConfigError::InsecureAddress),
        (
            "http://127.0.0.1.attacker.example",
            ConfigError::InsecureAddress,
        ),
        ("vault.example", ConfigError::InsecureAddress),
        ("https://", ConfigError::InvalidAddress),
        ("https://vault.example/v1", ConfigError::InvalidAddress),
        ("https://user@vault.example", ConfigError::InvalidAddress),
        ("https://vault.example?x=1", ConfigError::InvalidAddress),
    ] {
        assert_eq!(VaultConfig::new(bad, "value").err(), Some(why), "{bad}");
    }
    assert_eq!(
        VaultConfig::new("https://v", "").err(),
        Some(ConfigError::InvalidName)
    );
    assert_eq!(
        VaultConfig::new("https://v", "a b").err(),
        Some(ConfigError::InvalidName)
    );
}

#[test]
fn k9_the_token_never_prints() {
    let t = StaticToken::new("synthetic-token".into());
    assert!(!format!("{t:?}").contains("synthetic-token"));
    let cfg = VaultConfig::new("https://v", "value").unwrap();
    let r = cfg.request(&path(), None, t.token().unwrap());
    assert!(!format!("{r:?}").contains("synthetic-token"));
}

/// A token source that fails: nothing is sent.
struct NoToken;
impl VaultToken for NoToken {
    fn token(&self) -> Result<Zeroizing<String>, ProviderError> {
        Err(ProviderError::PermissionDenied)
    }
}

#[test]
fn k10_no_token_sends_nothing() {
    let cfg = VaultConfig::new("https://v", "value").unwrap();
    let p = VaultProvider::new(cfg, Canned::new(200, "{}"), NoToken);
    assert_eq!(
        p.fetch(&path(), None).err(),
        Some(ProviderError::PermissionDenied)
    );
    assert!(p.transport().seen.borrow().is_empty());
}

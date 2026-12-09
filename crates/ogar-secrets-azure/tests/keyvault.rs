//! Gates for the Azure Key Vault provider, against a recorded transport.

use std::cell::RefCell;
use std::collections::BTreeMap;

use ogar_secrets::{CredentialProvider, ProviderError, SecretPath};
use ogar_secrets_azure::{
    API_VERSION, AzureKeyVaultProvider, AzureVaultConfig, ConfigError, HttpRequest, HttpResponse,
    HttpTransport, StaticToken, TransportError, secret_name,
};
use zeroize::Zeroizing;

const VAULT: &str = "https://ops.vault.azure.net";
const NAME: &str = "lab--tenants--1001--sentinel-0rs--graph--app";

type Seen = RefCell<Vec<(String, Vec<(String, String)>)>>;

#[derive(Default)]
struct Recorded {
    answers: BTreeMap<String, (u16, String)>,
    seen: Seen,
}

impl Recorded {
    fn on(mut self, url: &str, status: u16, body: &str) -> Self {
        self.answers
            .insert(url.to_string(), (status, body.to_string()));
        self
    }
    fn urls(&self) -> Vec<String> {
        self.seen.borrow().iter().map(|(u, _)| u.clone()).collect()
    }
}

impl HttpTransport for Recorded {
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
        self.seen.borrow_mut().push((
            request.url.clone(),
            request
                .headers
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.as_str().to_string()))
                .collect(),
        ));
        let (status, body) = self.answers.get(&request.url).ok_or(TransportError)?;
        Ok(HttpResponse {
            status: *status,
            body: Zeroizing::new(body.as_bytes().to_vec()),
        })
    }
}

fn path() -> SecretPath {
    SecretPath::parse("kv/data/lab/tenants/1001/sentinel-rs/graph/app").unwrap()
}

fn latest() -> String {
    format!("{VAULT}/secrets/{NAME}?api-version={API_VERSION}")
}

fn by_id(id: &str) -> String {
    format!("{VAULT}/secrets/{NAME}/{id}?api-version={API_VERSION}")
}

fn list() -> String {
    format!("{VAULT}/secrets/{NAME}/versions?api-version={API_VERSION}&maxresults=25")
}

fn bundle(value: &str, tag: &str) -> String {
    format!(
        r#"{{"value":{value},"id":"{VAULT}/secrets/{NAME}/x","tags":{{"ogar-version":"{tag}"}}}}"#
    )
}

fn item(id: &str, tag: &str, enabled: bool) -> String {
    format!(
        r#"{{"id":"{VAULT}/secrets/{NAME}/{id}","attributes":{{"enabled":{enabled}}},"tags":{{"ogar-version":"{tag}"}}}}"#
    )
}

fn page(items: &[String], next: Option<&str>) -> String {
    let next = next.map_or("null".to_string(), |n| format!("\"{n}\""));
    format!(r#"{{"value":[{}],"nextLink":{next}}}"#, items.join(","))
}

fn provider(t: Recorded) -> AzureKeyVaultProvider<Recorded, StaticToken> {
    AzureKeyVaultProvider::new(
        AzureVaultConfig::new(VAULT).unwrap(),
        t,
        StaticToken::new("tok-123".into()),
    )
}

#[test]
fn a1_latest_returns_the_value_and_its_tag_with_a_bearer_token() {
    let p = provider(Recorded::default().on(&latest(), 200, &bundle(r#""s3cret""#, "4")));
    let m = p.fetch(&path(), None).unwrap();
    assert_eq!(m.version, 4);
    assert_eq!(m.secret.expose().as_str(), "s3cret");
    let seen = p.transport().seen.borrow();
    assert_eq!(
        seen[0].1,
        vec![("Authorization".to_string(), "Bearer tok-123".to_string())]
    );
}

#[test]
fn a2_numbered_version_is_found_by_tag_across_pages_and_rechecked() {
    let next = format!("{VAULT}/secrets/{NAME}/versions?api-version={API_VERSION}&$skiptoken=p2");
    let t = Recorded::default()
        .on(
            &list(),
            200,
            &page(
                &[item("aaa1", "1", true), item("bbb2", "2", true)],
                Some(&next),
            ),
        )
        .on(&next, 200, &page(&[item("ccc3", "3", true)], None))
        .on(&by_id("ccc3"), 200, &bundle(r#""third""#, "3"));
    let p = provider(t);
    let m = p.fetch(&path(), Some(3)).unwrap();
    assert_eq!((m.version, m.secret.expose().as_str()), (3, "third"));
    assert_eq!(p.transport().urls(), vec![list(), next, by_id("ccc3")]);
}

#[test]
fn a2b_an_explicit_443_in_next_links_ids_or_the_address_is_the_same_vault() {
    // Key Vault writes `:443` into nextLink and leaves it out of item ids.
    let ported = VAULT.replace(".net", ".net:443");
    let next = format!("{ported}/secrets/{NAME}/versions?api-version={API_VERSION}&$skiptoken=p2");
    let ported_item = item("ccc3", "3", true).replace(VAULT, &ported);
    for address in [VAULT.to_string(), format!("{ported}/")] {
        let t = Recorded::default()
            .on(&list(), 200, &page(&[item("aaa1", "1", true)], Some(&next)))
            .on(&next, 200, &page(std::slice::from_ref(&ported_item), None))
            .on(&by_id("ccc3"), 200, &bundle(r#""third""#, "3"));
        let p = AzureKeyVaultProvider::new(
            AzureVaultConfig::new(&address).unwrap(),
            t,
            StaticToken::new("tok-123".into()),
        );
        let m = p.fetch(&path(), Some(3)).unwrap();
        assert_eq!(m.version, 3, "address {address}");
    }
    // Another port is another origin: the token does not follow it.
    let other =
        format!("{VAULT}:8443/secrets/{NAME}/versions?api-version={API_VERSION}&$skiptoken=p2");
    let t = Recorded::default().on(
        &list(),
        200,
        &page(&[item("aaa1", "1", true)], Some(&other)),
    );
    let p = provider(t);
    assert_eq!(
        p.fetch(&path(), Some(3)).unwrap_err(),
        ProviderError::Integrity
    );
    assert_eq!(p.transport().urls(), vec![list()]);
}

#[test]
fn a3_disabled_versions_are_skipped_and_no_match_is_version_not_found() {
    let t = Recorded::default()
        .on(
            &list(),
            200,
            &page(&[item("aaa1", "2", false), item("bbb2", "2", true)], None),
        )
        .on(&by_id("bbb2"), 200, &bundle(r#""live""#, "2"));
    assert_eq!(
        provider(t)
            .fetch(&path(), Some(2))
            .unwrap()
            .secret
            .expose()
            .as_str(),
        "live"
    );

    let t = Recorded::default().on(&list(), 200, &page(&[item("aaa1", "5", false)], None));
    assert_eq!(
        provider(t).fetch(&path(), Some(5)).unwrap_err(),
        ProviderError::VersionNotFound
    );
}

#[test]
fn a4_two_enabled_versions_with_one_tag_is_an_integrity_failure() {
    let t = Recorded::default().on(
        &list(),
        200,
        &page(&[item("aaa1", "2", true), item("bbb2", "2", true)], None),
    );
    let p = provider(t);
    assert_eq!(
        p.fetch(&path(), Some(2)).unwrap_err(),
        ProviderError::Integrity
    );
    assert_eq!(
        p.transport().urls(),
        vec![list()],
        "no secret read after an ambiguous list"
    );
}

#[test]
fn a5_a_next_link_to_another_host_is_refused_before_the_token_follows_it() {
    let t = Recorded::default().on(
        &list(),
        200,
        &page(
            &[item("aaa1", "1", true)],
            Some("https://evil.example/secrets/x/versions"),
        ),
    );
    let p = provider(t);
    assert_eq!(
        p.fetch(&path(), Some(9)).unwrap_err(),
        ProviderError::Integrity
    );
    assert_eq!(p.transport().urls(), vec![list()]);
}

#[test]
fn a6_missing_wrong_or_non_numeric_tags_and_missing_value_are_integrity_failures() {
    let untagged = format!(r#"{{"value":"x","id":"{VAULT}/secrets/{NAME}/x"}}"#);
    for body in [
        untagged,
        bundle(r#""x""#, "four"),
        r#"{"tags":{"ogar-version":"1"}}"#.to_string(),
    ] {
        let t = Recorded::default().on(&latest(), 200, &body);
        assert_eq!(
            provider(t).fetch(&path(), None).unwrap_err(),
            ProviderError::Integrity,
            "{body}"
        );
    }
    // The listing says 3, the secret itself says 4.
    let t = Recorded::default()
        .on(&list(), 200, &page(&[item("ccc3", "3", true)], None))
        .on(&by_id("ccc3"), 200, &bundle(r#""x""#, "4"));
    assert_eq!(
        provider(t).fetch(&path(), Some(3)).unwrap_err(),
        ProviderError::Integrity
    );
}

#[test]
fn a7_status_table() {
    for (status, asked, want) in [
        (404, None, ProviderError::NotFound),
        (401, None, ProviderError::PermissionDenied),
        (403, None, ProviderError::PermissionDenied),
        (500, None, ProviderError::Unreachable),
        (429, None, ProviderError::Unreachable),
        (404, Some(2), ProviderError::VersionNotFound),
        (403, Some(2), ProviderError::PermissionDenied),
    ] {
        let url = if asked.is_some() { list() } else { latest() };
        let t = Recorded::default().on(&url, status, "{}");
        assert_eq!(
            provider(t).fetch(&path(), asked).unwrap_err(),
            want,
            "{status} {asked:?}"
        );
    }
    // No answer at all.
    assert_eq!(
        provider(Recorded::default())
            .fetch(&path(), None)
            .unwrap_err(),
        ProviderError::Unreachable
    );
}

#[test]
fn a8_names_are_escaped_one_to_one() {
    assert_eq!(secret_name(&path()).unwrap(), NAME);
    let n = |env: &str, svc: &str| {
        secret_name(&SecretPath::parse(&format!("kv/data/{env}/tenants/1/c/s/{svc}")).unwrap())
    };
    // A separator, a dash, an underscore and a dot inside one segment all stay apart.
    let names = [
        n("a-b", "c"),
        n("a", "b-c"),
        n("a_b", "c"),
        n("a.b", "c"),
        n("a", "b--c"),
        n("A", "c"),
    ];
    for (i, a) in names.iter().enumerate() {
        for b in &names[i + 1..] {
            assert_ne!(a, b);
        }
    }
    assert_eq!(n("a.b_c", "d").unwrap(), "a-2b-1c--tenants--1--c--s--d");
    // Key Vault ignores case, so case must survive as characters, not as case.
    let upper = n("Lab", "c").unwrap();
    assert_eq!(upper, "-3lab--tenants--1--c--s--c");
    assert_ne!(
        upper.to_ascii_lowercase(),
        n("lab", "c").unwrap().to_ascii_lowercase()
    );
    // `a--tenants--1--c--s--` is 21 characters, so a 106-character service fits 127 exactly.
    assert_eq!(n("a", &"x".repeat(106)).unwrap().len(), 127);
    assert_eq!(n("a", &"x".repeat(107)), None, "over 127");
}

#[test]
fn a9_escaped_values_decode_and_the_address_must_be_bare_https() {
    let t = Recorded::default().on(&latest(), 200, &bundle(r#""a\"b\\c""#, "1"));
    assert_eq!(
        provider(t)
            .fetch(&path(), None)
            .unwrap()
            .secret
            .expose()
            .as_str(),
        "a\"b\\c"
    );

    for bad in [
        "http://ops.vault.azure.net",
        "https://",
        "https://ops.vault.azure.net/secrets",
        "https://user@ops.vault.azure.net",
        "https://ops.vault.azure.net?x=1",
    ] {
        assert_eq!(
            AzureVaultConfig::new(bad).unwrap_err(),
            ConfigError::InvalidAddress,
            "{bad}"
        );
    }
    assert!(AzureVaultConfig::new("https://ops.vault.azure.net/").is_ok());
}

#[test]
fn a10_the_token_and_the_secret_never_print() {
    assert_eq!(
        format!("{:?}", StaticToken::new("tok-123".into())),
        "StaticToken([redacted])"
    );
    let p = provider(Recorded::default().on(&latest(), 200, &bundle(r#""s3cret""#, "1")));
    let m = p.fetch(&path(), None).unwrap();
    assert!(!format!("{m:?}").contains("s3cret"));
    let req = &p.transport().seen.borrow()[0];
    let shown = format!(
        "{:?}",
        HttpRequest {
            url: req.0.clone(),
            headers: vec![("Authorization", Zeroizing::new(req.1[0].1.clone()))]
        }
    );
    assert!(!shown.contains("tok-123"), "{shown}");
}

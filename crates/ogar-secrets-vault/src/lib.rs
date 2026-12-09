//! A HashiCorp Vault and OpenBao provider for `ogar-secrets`, using the
//! KV version 2 secrets engine. OpenBao keeps Vault's API, so one provider
//! serves both.
//!
//! The provider does no I/O. It builds the request
//! (`GET {address}/v1/{path}[?version=N]`, with `X-Vault-Token` and, when set,
//! `X-Vault-Namespace`), hands it to an [`HttpTransport`] the service supplies,
//! and reads the response. The token comes from a [`VaultToken`] the service
//! supplies too: a JWT login with the workload's Zitadel token, AppRole, or
//! anything else Vault accepts. Neither the token nor the secret is ever
//! printed, and both, with the response body, are wiped when dropped.
//!
//! The broker's [`SecretPath`] is already a KV v2 data path
//! (`kv/data/<env>/tenants/<tenant>/<consumer>/<source>/<service>`): its first
//! segment is the mount. Every segment passed the broker's label rule, so the
//! path needs no escaping and cannot add a query.
//!
//! | Vault answer | [`ProviderError`] |
//! |---|---|
//! | 200 with the field | released |
//! | 200, version deleted or destroyed | `VersionNotFound` (`NotFound` for latest) |
//! | 200 without the field, or the wrong version | `Integrity` |
//! | 404 | `VersionNotFound` when a version was asked, else `NotFound` |
//! | 401, 403 | `PermissionDenied` |
//! | 503 | `Sealed` |
//! | anything else, or no answer | `Unreachable` |

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use ogar_secrets::{CredentialMaterial, CredentialProvider, ProviderError, Redacted, SecretPath};
use serde::Deserialize;
use serde_json::value::RawValue;
use zeroize::Zeroizing;

/// One GET request. Header values are wiped when the request is dropped.
pub struct HttpRequest {
    /// The full URL.
    pub url: String,
    /// Header names and values.
    pub headers: Vec<(&'static str, Zeroizing<String>)>,
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(n, _)| *n).collect();
        f.debug_struct("HttpRequest")
            .field("url", &self.url)
            .field("headers", &names)
            .finish()
    }
}

/// The answer to an [`HttpRequest`]. The body is wiped when dropped.
pub struct HttpResponse {
    /// The HTTP status.
    pub status: u16,
    /// The body.
    pub body: Zeroizing<Vec<u8>>,
}

/// The request got no HTTP answer (connection, TLS or timeout failure).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportError;

/// The service's HTTPS client. It must verify the server certificate.
pub trait HttpTransport {
    /// Send a GET request.
    ///
    /// # Errors
    ///
    /// [`TransportError`] when there was no HTTP answer.
    fn get(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError>;
}

/// Where the Vault token comes from.
pub trait VaultToken {
    /// A current token.
    ///
    /// # Errors
    ///
    /// The [`ProviderError`] to report when no token is available, normally
    /// [`ProviderError::Unreachable`] or [`ProviderError::PermissionDenied`].
    fn token(&self) -> Result<Zeroizing<String>, ProviderError>;
}

/// A fixed token, for a dev server or a token another process renews.
pub struct StaticToken(Zeroizing<String>);

impl StaticToken {
    /// Wrap a token.
    #[must_use]
    pub fn new(token: String) -> Self {
        Self(Zeroizing::new(token))
    }
}

impl fmt::Debug for StaticToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StaticToken([redacted])")
    }
}

impl VaultToken for StaticToken {
    fn token(&self) -> Result<Zeroizing<String>, ProviderError> {
        Ok(self.0.clone())
    }
}

/// Why a [`VaultConfig`] was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// Not `https://`, and not plain HTTP to the local host.
    InsecureAddress,
    /// The address is empty, has a path, a query, a fragment or credentials.
    InvalidAddress,
    /// The namespace or field name is empty or outside `[A-Za-z0-9._/-]`.
    InvalidName,
}

/// Where the Vault or OpenBao server is and which field holds the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultConfig {
    address: String,
    namespace: Option<String>,
    field: String,
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

fn is_loopback_http(rest: &str) -> bool {
    let host = rest.split(':').next().unwrap_or_default();
    let host = if rest.starts_with('[') {
        rest.split(']')
            .next()
            .map_or("", |h| h.trim_start_matches('['))
    } else {
        host
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

impl VaultConfig {
    /// A server at `address` (`https://vault.example:8200`), reading the
    /// secret from the KV field `field`.
    ///
    /// Plain `http://` is accepted only for `127.0.0.1`, `localhost` and
    /// `[::1]`, so a dev server works and a remote one cannot be read in clear.
    ///
    /// # Errors
    ///
    /// See [`ConfigError`].
    pub fn new(address: &str, field: &str) -> Result<Self, ConfigError> {
        let (scheme, rest) = if let Some(r) = address.strip_prefix("https://") {
            ("https://", r)
        } else if let Some(r) = address.strip_prefix("http://") {
            if !is_loopback_http(r) {
                return Err(ConfigError::InsecureAddress);
            }
            ("http://", r)
        } else {
            return Err(ConfigError::InsecureAddress);
        };
        let rest = rest.trim_end_matches('/');
        if rest.is_empty() || rest.contains(['/', '?', '#', '@', ' ']) {
            return Err(ConfigError::InvalidAddress);
        }
        if !is_name(field) {
            return Err(ConfigError::InvalidName);
        }
        Ok(Self {
            address: format!("{scheme}{rest}"),
            namespace: None,
            field: field.to_string(),
        })
    }

    /// The same configuration in a Vault Enterprise or OpenBao namespace.
    ///
    /// # Errors
    ///
    /// [`ConfigError::InvalidName`].
    pub fn with_namespace(mut self, namespace: &str) -> Result<Self, ConfigError> {
        if !is_name(namespace) {
            return Err(ConfigError::InvalidName);
        }
        self.namespace = Some(namespace.to_string());
        Ok(self)
    }

    /// The request for `path` at `version`, with `token`.
    #[must_use]
    pub fn request(
        &self,
        path: &SecretPath,
        version: Option<u32>,
        token: Zeroizing<String>,
    ) -> HttpRequest {
        let mut url = format!("{}/v1/{}", self.address, path.as_str());
        if let Some(v) = version {
            url.push_str(&format!("?version={v}"));
        }
        let mut headers = vec![("X-Vault-Token", token)];
        if let Some(ns) = &self.namespace {
            headers.push(("X-Vault-Namespace", Zeroizing::new(ns.clone())));
        }
        HttpRequest { url, headers }
    }
}

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow)]
    data: Option<Inner<'a>>,
}

#[derive(Deserialize)]
struct Inner<'a> {
    #[serde(borrow)]
    data: Option<BTreeMap<Cow<'a, str>, &'a RawValue>>,
    metadata: Option<Metadata>,
}

#[derive(Deserialize)]
struct Metadata {
    version: Option<u32>,
    #[serde(default)]
    destroyed: bool,
    #[serde(default)]
    deletion_time: String,
}

/// Read a 200 body. `asked` is the requested version.
fn read_body(
    body: &[u8],
    field: &str,
    asked: Option<u32>,
) -> Result<CredentialMaterial, ProviderError> {
    let gone = if asked.is_some() {
        ProviderError::VersionNotFound
    } else {
        ProviderError::NotFound
    };
    let env: Envelope<'_> = serde_json::from_slice(body).map_err(|_| ProviderError::Integrity)?;
    let inner = env.data.ok_or(ProviderError::Integrity)?;
    let meta = inner.metadata.ok_or(ProviderError::Integrity)?;
    if meta.destroyed || !meta.deletion_time.is_empty() {
        return Err(gone);
    }
    let Some(data) = inner.data else {
        return Err(gone);
    };
    let version = meta.version.ok_or(ProviderError::Integrity)?;
    if asked.is_some_and(|v| v != version) {
        return Err(ProviderError::Integrity);
    }
    let raw = data.get(field).ok_or(ProviderError::Integrity)?;
    // An unescaped string borrows from the body (one copy, into the wiped
    // owner); an escaped one is decoded into its own buffer and moved in.
    let value: Cow<'_, str> =
        serde_json::from_str(raw.get()).map_err(|_| ProviderError::Integrity)?;
    let secret = match value {
        Cow::Borrowed(s) => Zeroizing::new(s.to_owned()),
        Cow::Owned(s) => Zeroizing::new(s),
    };
    Ok(CredentialMaterial {
        version,
        secret: Redacted::new(secret),
    })
}

/// The Vault / OpenBao KV v2 provider.
pub struct VaultProvider<T: HttpTransport, K: VaultToken> {
    config: VaultConfig,
    transport: T,
    token: K,
}

impl<T: HttpTransport, K: VaultToken> VaultProvider<T, K> {
    /// A provider for `config`, sending through `transport` with `token`.
    #[must_use]
    pub fn new(config: VaultConfig, transport: T, token: K) -> Self {
        Self {
            config,
            transport,
            token,
        }
    }

    /// The transport (for test inspection).
    #[must_use]
    pub fn transport(&self) -> &T {
        &self.transport
    }
}

impl<T: HttpTransport, K: VaultToken> CredentialProvider for VaultProvider<T, K> {
    fn fetch(
        &self,
        path: &SecretPath,
        version: Option<u32>,
    ) -> Result<CredentialMaterial, ProviderError> {
        let token = self.token.token()?;
        let request = self.config.request(path, version, token);
        let response = self
            .transport
            .get(&request)
            .map_err(|TransportError| ProviderError::Unreachable)?;
        match response.status {
            200 => read_body(&response.body, &self.config.field, version),
            404 if version.is_some() => Err(ProviderError::VersionNotFound),
            404 => Err(ProviderError::NotFound),
            401 | 403 => Err(ProviderError::PermissionDenied),
            503 => Err(ProviderError::Sealed),
            _ => Err(ProviderError::Unreachable),
        }
    }
}

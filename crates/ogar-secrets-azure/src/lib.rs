//! An Azure Key Vault provider for `ogar-secrets`.
//!
//! The provider does no I/O. It builds Key Vault REST requests
//! (`api-version=7.4`, `Authorization: Bearer <token>`), hands them to the
//! service's [`HttpTransport`], and reads the responses. The access token comes
//! from an [`AzureToken`] the service supplies: a managed identity, or Entra
//! workload identity federation with the workload's Zitadel token. Neither the
//! token nor the secret is printed, and both, with every response body, are
//! wiped when dropped.
//!
//! # Names
//!
//! Key Vault names allow only letters, digits and `-`. The broker's
//! [`SecretPath`] (`kv/data/<env>/tenants/<tenant>/<consumer>/<source>/<service>`)
//! maps to a name without its `kv/data/` prefix: `/` becomes `--`, and inside
//! a segment `-`, `_` and `.` become `-0`, `-1` and `-2`, and an uppercase
//! letter becomes `-3` and its lowercase form. Key Vault compares names
//! without regard to case, so the name it holds is all lowercase: `Lab` and
//! `lab` would otherwise be one secret. The mapping is one-to-one, so two
//! paths never share a secret.
//! `kv/data/lab/tenants/1001/sentinel-rs/graph/app` is
//! `lab--tenants--1001--sentinel-0rs--graph--app`. [`secret_name`] computes it
//! for provisioning.
//!
//! # Versions
//!
//! Key Vault versions are opaque ids; the broker counts versions with numbers.
//! Every secret version carries the tag `ogar-version` with its number, set
//! when it is written. Latest reads the current version and returns its tag.
//! A numbered request lists the versions, picks the one enabled version with
//! that tag, reads it, and checks the tag again. A version without the tag, two
//! enabled versions with the same tag, or a tag that is not a number is an
//! integrity failure, never a guess.
//!
//! | Key Vault answer | [`ProviderError`] |
//! |---|---|
//! | 200 with `value` and a matching tag | released |
//! | 200 without `value`, without the tag, or with another tag | `Integrity` |
//! | no enabled version with the tag | `VersionNotFound` |
//! | 404 | `VersionNotFound` when a version was asked, else `NotFound` |
//! | 401, 403 (also a disabled secret) | `PermissionDenied` |
//! | anything else, or no answer | `Unreachable` |

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use ogar_secrets::{CredentialMaterial, CredentialProvider, ProviderError, Redacted, SecretPath};
use serde::Deserialize;
use serde_json::value::RawValue;
use zeroize::Zeroizing;

/// The HTTP seam, defined in `ogar-secrets` and shared with the other providers.
pub use ogar_secrets::http::{HttpRequest, HttpResponse, HttpTransport, TransportError};

/// The Key Vault REST API version used for every request.
pub const API_VERSION: &str = "7.4";

/// The tag that carries a version's number.
pub const VERSION_TAG: &str = "ogar-version";

/// The most version-list pages read for one numbered request (25 per page).
pub const MAX_PAGES: usize = 20;

/// Where the Entra access token comes from (scope `https://vault.azure.net/.default`).
pub trait AzureToken {
    /// A current access token.
    ///
    /// # Errors
    ///
    /// The [`ProviderError`] to report when no token is available.
    fn token(&self) -> Result<Zeroizing<String>, ProviderError>;
}

/// A fixed token, for tests or a token another process renews.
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

impl AzureToken for StaticToken {
    fn token(&self) -> Result<Zeroizing<String>, ProviderError> {
        Ok(self.0.clone())
    }
}

/// The Key Vault name for a broker path, or `None` when the path is not under
/// `kv/data/` or the name would pass Key Vault's 127-character limit.
#[must_use]
pub fn secret_name(path: &SecretPath) -> Option<String> {
    let rest = path.as_str().strip_prefix("kv/data/")?;
    let mut name = String::with_capacity(rest.len() * 2);
    for (i, segment) in rest.split('/').enumerate() {
        if i > 0 {
            name.push_str("--");
        }
        for c in segment.chars() {
            match c {
                '-' => name.push_str("-0"),
                '_' => name.push_str("-1"),
                '.' => name.push_str("-2"),
                c if c.is_ascii_uppercase() => {
                    name.push_str("-3");
                    name.push(c.to_ascii_lowercase());
                }
                c if c.is_ascii_lowercase() || c.is_ascii_digit() => name.push(c),
                _ => return None,
            }
        }
    }
    (!name.is_empty() && name.len() <= 127).then_some(name)
}

/// Why an [`AzureVaultConfig`] was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// Not `https://host`, with no path, query, fragment or credentials.
    InvalidAddress,
}

/// The vault's address, e.g. `https://contoso-ops.vault.azure.net`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureVaultConfig {
    address: String,
}

impl AzureVaultConfig {
    /// A vault at `address`. Key Vault is HTTPS only, so plain HTTP is refused.
    ///
    /// # Errors
    ///
    /// [`ConfigError::InvalidAddress`].
    pub fn new(address: &str) -> Result<Self, ConfigError> {
        let host = address
            .strip_prefix("https://")
            .ok_or(ConfigError::InvalidAddress)?
            .trim_end_matches('/');
        // `:443` is HTTPS's own port; one spelling keeps comparisons exact.
        let host = host.strip_suffix(":443").unwrap_or(host);
        if host.is_empty() || host.contains(['/', '?', '#', '@', ' ']) {
            return Err(ConfigError::InvalidAddress);
        }
        Ok(Self {
            address: format!("https://{host}"),
        })
    }

    /// The path of `url` when it points at this vault, else `None`. Key Vault
    /// writes `:443` into `nextLink` but not into item ids, so both spellings
    /// of the origin are accepted; any other host or port is not.
    fn path_in_vault<'a>(&self, url: &'a str) -> Option<&'a str> {
        let rest = url.strip_prefix(self.address.as_str())?;
        let rest = rest.strip_prefix(":443").unwrap_or(rest);
        rest.starts_with('/').then_some(rest)
    }

    fn get(&self, url: String, token: &Zeroizing<String>) -> HttpRequest {
        HttpRequest {
            url,
            headers: vec![(
                "Authorization",
                Zeroizing::new(format!("Bearer {}", token.as_str())),
            )],
        }
    }

    /// The URL of the current version, or of the version with id `version_id`.
    #[must_use]
    pub fn secret_url(&self, name: &str, version_id: Option<&str>) -> String {
        match version_id {
            Some(v) => format!(
                "{}/secrets/{name}/{v}?api-version={API_VERSION}",
                self.address
            ),
            None => format!("{}/secrets/{name}?api-version={API_VERSION}", self.address),
        }
    }

    /// The URL of the first page of `name`'s versions.
    #[must_use]
    pub fn versions_url(&self, name: &str) -> String {
        format!(
            "{}/secrets/{name}/versions?api-version={API_VERSION}&maxresults=25",
            self.address
        )
    }
}

#[derive(Deserialize)]
struct Attributes {
    #[serde(default = "yes")]
    enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct Bundle<'a> {
    #[serde(borrow)]
    value: Option<&'a RawValue>,
    tags: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct Item {
    id: String,
    attributes: Option<Attributes>,
    tags: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    value: Vec<Item>,
    #[serde(rename = "nextLink")]
    next_link: Option<String>,
}

fn tag_version(tags: Option<&BTreeMap<String, String>>) -> Result<u32, ProviderError> {
    tags.and_then(|t| t.get(VERSION_TAG))
        .and_then(|v| v.parse::<u32>().ok())
        .ok_or(ProviderError::Integrity)
}

fn status_error(status: u16, asked: Option<u32>) -> ProviderError {
    match status {
        404 if asked.is_some() => ProviderError::VersionNotFound,
        404 => ProviderError::NotFound,
        401 | 403 => ProviderError::PermissionDenied,
        _ => ProviderError::Unreachable,
    }
}

/// The Azure Key Vault provider.
pub struct AzureKeyVaultProvider<T: HttpTransport, K: AzureToken> {
    config: AzureVaultConfig,
    transport: T,
    token: K,
}

impl<T: HttpTransport, K: AzureToken> AzureKeyVaultProvider<T, K> {
    /// A provider for `config`, sending through `transport` with `token`.
    #[must_use]
    pub fn new(config: AzureVaultConfig, transport: T, token: K) -> Self {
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

    fn send(&self, url: String, token: &Zeroizing<String>) -> Result<HttpResponse, ProviderError> {
        self.transport
            .get(&self.config.get(url, token))
            .map_err(|TransportError| ProviderError::Unreachable)
    }

    /// The id of the one enabled version tagged `wanted`.
    fn find_version(
        &self,
        name: &str,
        wanted: u32,
        token: &Zeroizing<String>,
    ) -> Result<String, ProviderError> {
        let prefix = format!("/secrets/{name}/");
        let mut url = self.config.versions_url(name);
        let mut found: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let r = self.send(url, token)?;
            if r.status != 200 {
                return Err(status_error(r.status, Some(wanted)));
            }
            let page: Page =
                serde_json::from_slice(&r.body).map_err(|_| ProviderError::Integrity)?;
            for item in page.value {
                if !item.attributes.as_ref().is_none_or(|a| a.enabled) {
                    continue;
                }
                let Some(id) = self
                    .config
                    .path_in_vault(&item.id)
                    .and_then(|p| p.strip_prefix(&prefix))
                else {
                    return Err(ProviderError::Integrity);
                };
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    return Err(ProviderError::Integrity);
                }
                if tag_version(item.tags.as_ref())? == wanted {
                    if found.is_some() {
                        return Err(ProviderError::Integrity);
                    }
                    found = Some(id.to_string());
                }
            }
            match page.next_link {
                // The token goes only to this vault's own listing.
                Some(next)
                    if self
                        .config
                        .path_in_vault(&next)
                        .is_some_and(|p| p.starts_with(&prefix)) =>
                {
                    url = next;
                }
                Some(_) => return Err(ProviderError::Integrity),
                None => return found.ok_or(ProviderError::VersionNotFound),
            }
        }
        Err(ProviderError::Unreachable)
    }
}

impl<T: HttpTransport, K: AzureToken> CredentialProvider for AzureKeyVaultProvider<T, K> {
    fn fetch(
        &self,
        path: &SecretPath,
        version: Option<u32>,
    ) -> Result<CredentialMaterial, ProviderError> {
        let not_found = if version.is_some() {
            ProviderError::VersionNotFound
        } else {
            ProviderError::NotFound
        };
        let name = secret_name(path).ok_or(not_found)?;
        let token = self.token.token()?;
        let id = match version {
            Some(v) => Some(self.find_version(&name, v, &token)?),
            None => None,
        };
        let r = self.send(self.config.secret_url(&name, id.as_deref()), &token)?;
        if r.status != 200 {
            return Err(status_error(r.status, version));
        }
        let bundle: Bundle<'_> =
            serde_json::from_slice(&r.body).map_err(|_| ProviderError::Integrity)?;
        let got = tag_version(bundle.tags.as_ref())?;
        if version.is_some_and(|v| v != got) {
            return Err(ProviderError::Integrity);
        }
        let raw = bundle.value.ok_or(ProviderError::Integrity)?;
        // An unescaped string borrows from the wiped body (one copy, into the
        // wiped owner); an escaped one is decoded into its own buffer and moved in.
        let value: Cow<'_, str> =
            serde_json::from_str(raw.get()).map_err(|_| ProviderError::Integrity)?;
        let secret = match value {
            Cow::Borrowed(s) => Zeroizing::new(s.to_owned()),
            Cow::Owned(s) => Zeroizing::new(s),
        };
        Ok(CredentialMaterial {
            version: got,
            secret: Redacted::new(secret),
        })
    }
}

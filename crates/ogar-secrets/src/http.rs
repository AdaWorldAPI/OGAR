//! The HTTP seam shared by the network-backed providers (Vault, OpenBao,
//! Azure Key Vault). This crate does no I/O: a provider builds an
//! [`HttpRequest`], the service's [`HttpTransport`] sends it, and the provider
//! reads the [`HttpResponse`]. Header values and bodies are wiped on drop.

use std::fmt;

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

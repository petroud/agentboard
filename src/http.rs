//! The HTTP clients of this program are all made here, so that they treat proxies and certificates the same
//! way.

use std::sync::OnceLock;
use std::time::Duration;

use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, parse_pem};

const NAME: &str = concat!("agentboard/", env!("CARGO_PKG_VERSION"));

/// A client for the server at `base`. An answer with an error status is still an answer, not an `Err`.
pub fn client(base: &str, timeout: Duration, user_agent: Option<String>) -> ureq::Agent {
    let mut c = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .user_agent(user_agent.unwrap_or_else(|| NAME.into()));
    if loopback(base) {
        c = c.proxy(None); // a proxy can't reach this machine
    }
    if let Some(roots) = own_roots() {
        c = c.tls_config(TlsConfig::builder().root_certs(roots).build());
    }
    c.build().into()
}

/// Does the board at `base` answer?
pub fn healthy(base: &str, timeout: Duration) -> bool {
    client(base, timeout, None).get(format!("{base}/healthz")).call().is_ok_and(|r| r.status() == 200)
}

/// The certificates in `SSL_CERT_FILE`. Companies with their own authority set it for all their programs.
/// Without it, we use the public authorities that are built in.
fn own_roots() -> Option<RootCerts> {
    static ROOTS: OnceLock<Option<RootCerts>> = OnceLock::new();
    let read = || {
        let pem = std::fs::read(std::env::var_os("SSL_CERT_FILE").filter(|f| !f.is_empty())?).ok()?;
        let certs: Vec<Certificate<'static>> = parse_pem(&pem)
            .filter_map(|item| match item {
                Ok(PemItem::Certificate(c)) => Some(c),
                _ => None,
            })
            .collect();
        (!certs.is_empty()).then(|| certs.into())
    };
    ROOTS.get_or_init(read).clone()
}

/// Whether this is an http address on this machine. For any other hub, the address must start with https.
pub fn loopback(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match host.rsplit_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_machine_may_go_without_https() {
        for yes in ["http://127.0.0.1:2627", "http://localhost", "http://[::1]:80/x"] {
            assert!(loopback(yes), "{yes}");
        }
        for no in
            ["http://localhost.example", "http://127.0.0.1.example:80", "http://localhost@evil.example", "http://hub"]
        {
            assert!(!loopback(no), "{no}");
        }
    }
}

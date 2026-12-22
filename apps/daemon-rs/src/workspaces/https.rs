//! Minimal HTTP(S) GET client for the native workspace handlers (Jenkins CI
//! listing). hyper 1 + rustls; no OpenSSL.

use http_body_util::{BodyExt, Empty};
use hyper::{body::Bytes, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// `fetch` gives up after this many redirects.
const MAX_REDIRECTS: usize = 20;

/// The public roots, those of this machine, and `NODE_EXTRA_CA_CERTS` (a company's own
/// authority), read once.
fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    let load = || {
        let mut files: Vec<PathBuf> = ["SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS"]
            .iter()
            .filter_map(std::env::var_os)
            .filter(|file| !file.is_empty())
            .map(PathBuf::from)
            .collect();
        if cfg!(unix) {
            files.extend(SYSTEM_BUNDLES.map(PathBuf::from));
        }
        client_config(&files)
    };
    CONFIG.get_or_init(load).clone()
}

const SYSTEM_BUNDLES: [&str; 4] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
];

fn client_config(files: &[PathBuf]) -> Arc<rustls::ClientConfig> {
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    let mut roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    for file in files.iter().filter(|file| file.exists()) {
        match CertificateDer::pem_file_iter(file) {
            Ok(certs) => {
                roots.add_parsable_certificates(certs.flatten());
            }
            Err(error) => {
                tracing::warn!(file = %file.display(), %error, "could not read certificates")
            }
        }
    }
    // ring, not aws-lc-rs: no C toolchain beyond what the crate already needs.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("ring has the default versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

/// GET `url` with `headers`, following redirects, failing after `timeout` for all of it
/// (`AbortSignal.timeout`). Errors read like Node's `fetch` failures so they surface the
/// same way.
pub async fn get(
    url: &str,
    headers: &[(&str, String)],
    timeout: Duration,
) -> Result<Response, String> {
    let uri: Uri = url.parse().map_err(|_| format!("Invalid URL: {url}"))?;
    let tls = hyper_rustls::HttpsConnectorBuilder::new()
        .with_tls_config((*tls_config()).clone())
        .https_or_http()
        .enable_http1()
        .build();
    let client: Client<_, Empty<Bytes>> = Client::builder(TokioExecutor::new()).build(tls);
    tokio::time::timeout(timeout, follow(&client, uri, headers))
        .await
        .map_err(|_| "The operation was aborted due to timeout".to_string())?
}

async fn follow<C>(
    client: &Client<C, Empty<Bytes>>,
    mut uri: Uri,
    headers: &[(&str, String)],
) -> Result<Response, String>
where
    C: hyper_util::client::legacy::connect::Connect + Clone + Send + Sync + 'static,
{
    let failed = || "fetch failed".to_string();
    // Once a redirect left the origin, credentials stay out, on the way back too.
    let mut trusted = true;
    for _ in 0..=MAX_REDIRECTS {
        let mut req = hyper::Request::get(uri.clone());
        for (k, v) in headers {
            if trusted || is_public_header(k) {
                req = req.header(*k, v.as_str());
            }
        }
        let req = req.body(Empty::new()).map_err(|e| e.to_string())?;
        let res = client.request(req).await.map_err(|_| failed())?;
        let status = res.status().as_u16();
        let location = res.headers().get(hyper::header::LOCATION);
        if let (301 | 302 | 303 | 307 | 308, Some(location)) = (status, location) {
            let target = location.to_str().ok().and_then(|to| resolve(&uri, to));
            let target = target.ok_or_else(failed)?;
            trusted &= origin(&target) == origin(&uri);
            uri = target;
            continue;
        }
        let body = res.into_body().collect().await.map_err(|_| failed())?;
        let body = body.to_bytes().to_vec();
        return Ok(Response { status, body });
    }
    Err(failed())
}

/// Headers that say nothing about the user.
fn is_public_header(name: &str) -> bool {
    ["accept", "user-agent"]
        .iter()
        .any(|public| name.eq_ignore_ascii_case(public))
}

fn origin(uri: &Uri) -> (String, String, u16) {
    let scheme = uri.scheme_str().unwrap_or_default().to_ascii_lowercase();
    let default = if scheme == "https" { 443 } else { 80 };
    let host = uri.host().unwrap_or_default().to_ascii_lowercase();
    (scheme, host, uri.port_u16().unwrap_or(default))
}

/// Where a `Location` leads from `base`; None unless that is an http(s) address.
fn resolve(base: &Uri, location: &str) -> Option<Uri> {
    let location = location.split('#').next()?.trim();
    let scheme = base.scheme_str()?;
    // A scheme ends at the first colon, which in a path only comes after a slash.
    let absolute = location
        .find([':', '/', '?'])
        .is_some_and(|i| location[i..].starts_with(':'));
    let text = if absolute {
        location.to_string()
    } else if location.starts_with("//") {
        format!("{scheme}:{location}")
    } else {
        let authority = base.authority()?;
        let path = base.path();
        let path = match location {
            to if to.starts_with('/') => to.to_string(),
            to if to.starts_with('?') => format!("{path}{to}"),
            "" => base.path_and_query()?.to_string(),
            to => format!("{}/{to}", path.rsplit_once('/').map_or("", |(dir, _)| dir)),
        };
        format!("{scheme}://{authority}{path}")
    };
    let uri: Uri = text.parse().ok()?;
    let http = matches!(uri.scheme_str(), Some("http" | "https"));
    (http && uri.host().is_some_and(|h| !h.is_empty())).then_some(uri)
}

pub fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A tiny HTTP/1.1 server for tests: answers each request from `route(path)`
/// with `(status, body)` (the body of a 3xx is its `Location`; `{BASE}` in a body becomes the server's own base URL) and records the request lines and headers it saw.
#[cfg(test)]
pub mod mock {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    pub type Seen = Arc<Mutex<Vec<String>>>;

    pub async fn serve(
        route: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> (String, Seen) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Seen = Arc::default();
        let route = Arc::new(route);
        let log = seen.clone();
        let own = base.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let route = route.clone();
                let log = log.clone();
                let own = own.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buf).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    log.lock().unwrap().push(head);
                    let (status, body) = route(&path);
                    let body = body.replace("{BASE}", &own);
                    let location = if (300..400).contains(&status) {
                        format!("location: {body}\r\n")
                    } else {
                        String::new()
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\n{location}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (base, seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_buffer_encoding() {
        assert_eq!(base64(b"u:t"), "dTp0");
        assert_eq!(base64(b"user:tok"), "dXNlcjp0b2s=");
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[tokio::test]
    async fn get_reads_status_body_and_sends_headers() {
        let (base, seen) = mock::serve(|p| {
            if p == "/ok" {
                (200, "{\"a\":1}".into())
            } else {
                (404, "nope".into())
            }
        })
        .await;
        let r = get(
            &format!("{base}/ok"),
            &[("Accept", "application/json".into())],
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert!(r.ok());
        assert_eq!(r.body, b"{\"a\":1}");
        assert!(seen.lock().unwrap()[0]
            .to_ascii_lowercase()
            .contains("accept: application/json"));
        let r = get(&format!("{base}/x"), &[], Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(r.status, 404);
    }

    /// FRG-24: redirects are followed, but credentials never reach another origin, not even
    /// when that one sends the client back.
    #[tokio::test]
    async fn redirects_are_followed_without_credentials_for_others() {
        let (other, seen_other) = mock::serve(|path| match path {
            "/in" => (302, "/end".into()),
            path if path.starts_with("/back?") => (307, path["/back?".len()..].to_string()),
            _ => (200, "other".into()),
        })
        .await;
        let away = other.clone();
        let (base, seen) = mock::serve(move |path| match path {
            "/ci/job" => (301, "next?x=1".into()),
            "/away" => (302, format!("{away}/in")),
            "/round" => (302, format!("{away}/back?{{BASE}}/home")),
            "/loop" => (302, "/loop".into()),
            "/file" => (302, "file:///etc/hosts".into()),
            _ => (200, "own".into()),
        })
        .await;
        let headers = [
            ("Authorization", "Basic c2VjcmV0".to_string()),
            ("X-Token", "secret".to_string()),
            ("Accept", "application/json".to_string()),
        ];
        let get = |path: &str| {
            let (url, headers) = (format!("{base}{path}"), headers.clone());
            async move { get(&url, &headers, Duration::from_secs(10)).await }
        };
        let take = |seen: &mock::Seen| {
            let heads = std::mem::take(&mut *seen.lock().unwrap());
            let heads = heads.iter().map(|head| {
                let secret = head.contains("c2VjcmV0") || head.contains("secret");
                (head.split(' ').nth(1).unwrap().to_string(), secret)
            });
            heads.collect::<Vec<_>>()
        };
        let own = |path: &str| (path.to_string(), true);
        let bare = |path: &str| (path.to_string(), false);

        assert_eq!(get("/ci/job").await.unwrap().body, b"own");
        assert_eq!(take(&seen), [own("/ci/job"), own("/ci/next?x=1")]);

        assert_eq!(get("/away").await.unwrap().body, b"other");
        assert_eq!(take(&seen_other), [bare("/in"), bare("/end")]);
        take(&seen);

        assert_eq!(get("/round").await.unwrap().body, b"own");
        assert_eq!(take(&seen), [own("/round"), bare("/home")]);
        take(&seen_other);

        assert_eq!(get("/loop").await.unwrap_err(), "fetch failed");
        assert_eq!(take(&seen).len(), 1 + MAX_REDIRECTS);
        assert_eq!(get("/file").await.unwrap_err(), "fetch failed");
    }

    #[test]
    fn a_redirect_target_is_read_like_a_browser_does() {
        let base: Uri = "https://ci.test:8443/a/b?c=1".parse().unwrap();
        let to = |location: &str| resolve(&base, location).map(|uri| uri.to_string());
        let is = |location: &str, want: &str| assert_eq!(to(location).as_deref(), Some(want));
        is("/x", "https://ci.test:8443/x");
        is("x?u=http://y", "https://ci.test:8443/a/x?u=http://y");
        is("?d=2#top", "https://ci.test:8443/a/b?d=2");
        is("//other.test/x", "https://other.test/x");
        is("http://ci.test/x", "http://ci.test/x");
        assert_eq!(to("ftp://ci.test/x"), None);
        assert_eq!(to("javascript:alert(1)"), None);
        let origin_of = |uri: &str| origin(&uri.parse().unwrap());
        assert_eq!(
            origin_of("https://CI.test/"),
            origin_of("https://ci.test:443/x")
        );
        assert_ne!(origin_of("http://ci.test/"), origin_of("https://ci.test/"));
        assert_ne!(
            origin_of("https://ci.test/"),
            origin_of("https://ci.test:8443/")
        );
        assert_ne!(
            origin_of("https://ci.test/"),
            origin_of("https://ci.test.evil.test/")
        );
    }

    /// A server whose certificate only a file of the user's vouches for.
    #[tokio::test]
    async fn a_company_authority_from_a_file_is_trusted() {
        let dir = crate::workspaces::testutil::temp_dir();
        let ca = dir.join("ca.pem");
        std::fs::write(&ca, include_str!("../../tests/fixtures/tls/ca.pem")).unwrap();
        use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
        let pem = include_bytes!("../../tests/fixtures/tls/server.pem");
        let certs: Vec<_> = CertificateDer::pem_slice_iter(pem).flatten().collect();
        let key = PrivateKeyDer::from_pem_slice(pem).unwrap();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let server = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        let handshake = |files: Vec<PathBuf>| {
            let acceptor = acceptor.clone();
            async move {
                let (ours, theirs) = tokio::io::duplex(16 << 10);
                tokio::spawn(async move { acceptor.accept(theirs).await.map(drop) });
                tokio_rustls::TlsConnector::from(client_config(&files))
                    .connect("localhost".try_into().unwrap(), ours)
                    .await
                    .is_ok()
            }
        };
        assert!(!handshake(vec![dir.join("missing.pem")]).await);
        assert!(handshake(vec![dir.join("missing.pem"), ca]).await);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn get_times_out_and_reports_unreachable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Accepts but never answers.
        tokio::spawn(async move {
            let _keep = listener.accept().await;
            tokio::time::sleep(Duration::from_secs(10)).await;
        });
        let err = get(&format!("http://{addr}/"), &[], Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(err.contains("timeout"));
        let err = get("http://127.0.0.1:1/", &[], Duration::from_secs(2))
            .await
            .unwrap_err();
        assert_eq!(err, "fetch failed");
    }
}

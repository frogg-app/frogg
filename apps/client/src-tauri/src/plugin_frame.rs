//! The frame a client plugin runs in, on the platforms `frogg_plugin_frame::runs_on` names.
//!
//! The app's own `script-src` stops the frame when it is a `data:` page, and loosening it would
//! loosen it for the app. So the frame's fixed document comes from a scheme of its own, with its
//! own CSP. What keeps a plugin out of the app there:
//!
//! - Its origin is opaque: the iframe's `sandbox` attribute, and the header's `sandbox` as well.
//! - The native bridge and the key its calls need are only in the main frame (`vendor/wry`).
//! - Tauri takes pages of schemes registered through it for the app itself. This one is
//!   registered in wry instead ([`wry::set_frame_protocol`]), so it stays foreign: a call from it
//!   is refused even with the bridge and the key.
//! - The app's page may put nothing in a frame but this document, so a plugin can't move its
//!   frame anywhere else, and the shell opens nothing for a frame that tries (`windows.rs`).
//! - What no policy covers, `<link rel=preconnect>` and the menu on a link, is off in the WebView
//!   itself (`vendor/wry`). Where that can't be done, client plugins don't run.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

use frogg_plugin_frame::{runs_on, shell_origin, Frame, SCHEME};
use tauri::http::{header, HeaderValue, Method, Request, Response, StatusCode};
use tauri::utils::config::{Config, Csp};

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Whether this app serves the frame: once [`install`] has set it up.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

/// Serves the frame, and lets the app's page load it. Before the first window. Not under `tauri
/// dev`, whose page comes from trunk without the CSP below, nor with a WebView that can't keep a
/// frame in.
pub fn install(config: &mut Config) {
    if tauri::is_dev() || !runs_on(std::env::consts::OS) || !wry::set_frame_protocol(SCHEME, serve)
    {
        return;
    }
    ENABLED.store(true, Ordering::SeqCst);
    let security = &mut config.app.security;
    let csp = security.csp.take().map(|c| c.to_string());
    security.csp = Some(Csp::Policy(page_csp(&csp.unwrap_or_default())));
}

/// The app page's CSP with its `frame-src` narrowed to the plugin document; the rest as it was.
fn page_csp(csp: &str) -> String {
    let mut out: Vec<&str> = csp
        .split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty() && !d.starts_with("frame-src"))
        .collect();
    let frames = format!("frame-src {}", shell_origin(cfg!(windows)));
    out.push(&frames);
    out.join("; ")
}

/// `ui/index.html` carries `frame-src 'self' data:` for web servers that send no header. Both
/// policies would count, so it goes when the header (narrower, see [`page_csp`]) is there.
pub fn drop_page_meta(response: &mut Response<Cow<'static, [u8]>>) {
    let ours = format!("frame-src {}", shell_origin(cfg!(windows)));
    let has_header = response
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| h.split(';').any(|d| d.trim() == ours));
    if !has_header {
        return;
    }
    let Ok(html) = std::str::from_utf8(response.body()) else {
        return;
    };
    let Some(end) = html.find("Content-Security-Policy") else {
        return;
    };
    let (Some(from), Some(len)) = (html[..end].rfind("<meta"), html[end..].find('>')) else {
        return;
    };
    let html = format!("{}{}", &html[..from], &html[end + len + 1..]);
    *response.body_mut() = Cow::Owned(html.into_bytes());
}

fn serve(request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let uri = request.uri();
    let frame = Frame::at(uri.path()).filter(|_| {
        request.method() == Method::GET && uri.host() == Some("localhost") && uri.query().is_none()
    });
    let (status, csp, body) = match frame {
        Some(f) => (StatusCode::OK, f.csp_header(), f.document()),
        None => (
            StatusCode::NOT_FOUND,
            "default-src 'none'; sandbox".to_owned(),
            String::new(),
        ),
    };
    let mut r = Response::new(Cow::Owned(body.into_bytes()));
    *r.status_mut() = status;
    let headers = r.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    if let Ok(csp) = HeaderValue::from_str(&csp) {
        headers.insert(header::CONTENT_SECURITY_POLICY, csp);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured() -> String {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        conf["app"]["security"]["csp"].as_str().unwrap().to_owned()
    }
    fn directives(csp: &str) -> Vec<String> {
        let mut d: Vec<String> = csp.split(';').map(|d| d.trim().to_owned()).collect();
        d.sort();
        d
    }
    fn get(url: &str) -> Response<Cow<'static, [u8]>> {
        serve(Request::builder().uri(url).body(Vec::new()).unwrap())
    }
    fn csp_of<'a>(r: &'a Response<Cow<'static, [u8]>>) -> &'a str {
        r.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
    }

    #[test]
    fn the_apps_page_changes_only_in_what_it_frames() {
        let (before, after) = (configured(), page_csp(&configured()));
        let differ = |a: &str, b: &str| -> Vec<String> {
            let b = directives(b);
            directives(a)
                .into_iter()
                .filter(|d| !b.contains(d))
                .collect()
        };
        assert_eq!(differ(&before, &after), ["frame-src 'self' data:"]);
        let frames = format!("frame-src {}", shell_origin(cfg!(windows)));
        assert_eq!(differ(&after, &before), [frames]);
        // And what it was: no inline or blob: scripts.
        assert!(directives(&after).contains(&"script-src 'self' 'wasm-unsafe-eval'".to_owned()));
    }

    #[test]
    fn serves_its_documents_and_nothing_else() {
        for f in Frame::ALL {
            let r = get(&format!("{SCHEME}://localhost{}", f.path()));
            assert_eq!(r.status(), 200);
            assert_eq!(r.body().as_ref(), f.document().as_bytes());
            assert!(csp_of(&r).ends_with("; sandbox allow-scripts"));
            assert_eq!(csp_of(&r).contains("connect-src 'none'"), !f.network);
        }
        for path in ["localhost/", "localhost/index.html", "other/offline/dark"] {
            let r = get(&format!("{SCHEME}://{path}"));
            assert_eq!(r.status(), 404, "{path}");
            assert!(r.body().is_empty());
            assert_eq!(csp_of(&r), "default-src 'none'; sandbox");
        }
        assert_eq!(
            get(&format!("{SCHEME}://localhost/offline/dark?secret")).status(),
            404
        );
    }

    #[test]
    fn the_pages_own_meta_goes_only_when_the_header_replaces_it() {
        let html = include_str!("../../ui/index.html");
        assert!(html.contains("Content-Security-Policy"));
        let page = |csp: Option<String>| {
            let mut r = Response::new(Cow::Borrowed(html.as_bytes()));
            if let Some(csp) = csp {
                let v = HeaderValue::from_str(&csp).unwrap();
                r.headers_mut().insert(header::CONTENT_SECURITY_POLICY, v);
            }
            drop_page_meta(&mut r);
            String::from_utf8(r.body().to_vec()).unwrap()
        };
        assert_eq!(page(None), html);
        assert_eq!(page(Some(configured())), html);
        let out = page(Some(page_csp(&configured())));
        assert!(!out.contains("Content-Security-Policy"));
        assert!(out.contains("<title>Frogg</title>") && out.len() > html.len() - 120);
    }
}

//! The document a client plugin's sandboxed frame loads, and where it comes from.
//!
//! On the web the frame is a `data:` URL. A `data:` frame takes on the CSP of the page that made
//! it, which the web client's page allows for. The desktop app's page has a strict `script-src`,
//! which would have to be loosened for the whole app to let the frame run, so there the shell
//! serves the same document from [`SCHEME`], where it has its own CSP and none of the app's.
//!
//! The document is fixed: which one it is depends only on [`Frame`], and it holds no plugin code.
//! The app sends the code over a `MessagePort` once the frame is up (`ui/src/plugins/sandbox.rs`).

/// The scheme the shell serves the frame from. `http://frogg-plugin.localhost` on Windows, where
/// WebView2 has no schemes of its own.
pub const SCHEME: &str = "frogg-plugin";

/// **The switch**: whether the desktop app runs client plugins on `os` (`std::env::consts::OS`).
/// Off, the app has no such scheme, its page may not load one, and plugins say they don't run here.
///
/// Turn an OS on only after `e2e/plugin-desktop.mts` has passed in the real app there: it checks
/// that a plugin's frame has no native bridge, no key, and no way out. So far that is Linux.
pub fn runs_on(os: &str) -> bool {
    matches!(os, "linux")
}

const BOOTSTRAP: &str = include_str!("../../ui/src/plugins/bootstrap.js");

/// Which document a frame gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// The plugin has the `network` capability.
    pub network: bool,
    pub look: Look,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// The hidden background half.
    Background,
    /// A view, in the app's scheme.
    Light,
    Dark,
}

impl Frame {
    pub const ALL: [Frame; 6] = {
        const fn f(network: bool, look: Look) -> Frame {
            Frame { network, look }
        }
        [
            f(false, Look::Background),
            f(false, Look::Light),
            f(false, Look::Dark),
            f(true, Look::Background),
            f(true, Look::Light),
            f(true, Look::Dark),
        ]
    };

    /// The document's path under [`SCHEME`].
    pub fn path(self) -> &'static str {
        match (self.network, self.look) {
            (false, Look::Background) => "/offline/background",
            (false, Look::Light) => "/offline/light",
            (false, Look::Dark) => "/offline/dark",
            (true, Look::Background) => "/network/background",
            (true, Look::Light) => "/network/light",
            (true, Look::Dark) => "/network/dark",
        }
    }

    /// The document at `path`, exactly.
    pub fn at(path: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.path() == path)
    }

    /// Content-Security-Policy of the document. Network only with the `network` capability.
    pub fn csp(self) -> String {
        let connect = if self.network {
            "http: https: ws: wss:"
        } else {
            "'none'"
        };
        format!(
            "default-src 'none'; script-src 'unsafe-inline' blob:; connect-src {connect}; \
             img-src data: blob:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'"
        )
    }

    /// The CSP header the shell sends with it: [`Frame::csp`], and an opaque origin whoever loads
    /// it.
    pub fn csp_header(self) -> String {
        format!("{}; sandbox allow-scripts", self.csp())
    }

    /// Boots, then waits for the app's port, and takes one from its parent only: a plugin has several
    /// frames, and one without `network` must not send code to one with. A view is a page: it scrolls, starts in the app's text
    /// colour, font and size, and gives the plugin a `#root` to render into. The scheme is in the
    /// markup because a frame whose scheme differs from the app's is painted opaque until it is set.
    pub fn document(self) -> String {
        let csp = self.csp();
        let scheme = match self.look {
            Look::Background => None,
            Look::Light => Some("light"),
            Look::Dark => Some("dark"),
        };
        let (attrs, body) = match scheme {
            Some(scheme) => (
                format!(r#" data-scheme="{scheme}" style="color-scheme:{scheme}""#),
                r#"<style>html{height:100%;overflow:auto}body,#root{margin:0;height:100%}body{color:var(--text);font-family:var(--font-body);font-size:calc(13.5px*var(--text-scale,1));line-height:1.5}</style><div id="root"></div>"#,
            ),
            None => (String::new(), ""),
        };
        format!(
            r#"<!doctype html><html{attrs}><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="{csp}"></head><body>{body}<script>
{BOOTSTRAP}
(function () {{
  function loadModule(code) {{
    var url = URL.createObjectURL(new Blob([code], {{ type: "text/javascript" }}));
    return import(url).finally(function () {{ URL.revokeObjectURL(url); }});
  }}
  var taken = false;
  window.addEventListener("message", function (event) {{
    if (taken || event.source !== window.parent) return;
    var d = event.data;
    if (!d || d.t !== "frogg-plugin-port" || !event.ports || !event.ports[0]) return;
    taken = true;
    __froggBoot(event.ports[0], loadModule, function () {{ return document.getElementById("root") || document.body; }});
  }});
  window.parent.postMessage({{ t: "frogg-plugin-boot" }}, "*");
}})();
</script></body></html>"#
        )
    }

    /// Where the shell serves it, as the page names it.
    pub fn shell_url(self, windows: bool) -> String {
        format!("{}{}", shell_origin(windows), self.path())
    }

    /// The document as a `data:` URL, for the web.
    pub fn data_url(self) -> String {
        data_url(&self.document())
    }
}

/// What the app's page may load in a frame, as a CSP source.
pub fn shell_origin(windows: bool) -> String {
    if windows {
        format!("http://{SCHEME}.localhost")
    } else {
        format!("{SCHEME}://localhost")
    }
}

fn data_url(doc: &str) -> String {
    let mut out = String::from("data:text/html;charset=utf-8,");
    for b in doc.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~ !*'()/:;=,@$".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFLINE: Frame = Frame {
        network: false,
        look: Look::Light,
    };

    #[test]
    fn csp_follows_network_capability() {
        for f in Frame::ALL {
            let csp = f.csp();
            assert!(csp.starts_with("default-src 'none'; "));
            assert_eq!(csp.contains("connect-src 'none'"), !f.network);
            assert_eq!(csp.contains("https:"), f.network);
        }
    }

    #[test]
    fn a_path_names_one_document() {
        for f in Frame::ALL {
            assert_eq!(Frame::at(f.path()), Some(f));
            assert_eq!(f.path().starts_with("/network/"), f.network);
        }
        for p in [
            "",
            "/",
            "/network",
            "/offline/light/",
            "/offline/../network/light",
        ] {
            assert_eq!(Frame::at(p), None, "{p}");
        }
    }

    #[test]
    fn header_adds_an_opaque_origin() {
        let h = OFFLINE.csp_header();
        assert_eq!(h, format!("{}; sandbox allow-scripts", OFFLINE.csp()));
    }

    #[test]
    fn document_and_data_url() {
        let d = OFFLINE.document();
        assert!(d.contains(r#"<html data-scheme="light" style="color-scheme:light">"#));
        assert!(d.contains("__froggBoot(port, loadModule, getRoot)"));
        assert!(d.contains(r#"<div id="root"></div>"#));
        let bg = Frame {
            look: Look::Background,
            ..OFFLINE
        };
        assert!(!bg.document().contains("id=\"root\""));
        let u = data_url("<a href=\"x\">#%&</a>");
        assert!(u.starts_with("data:text/html;charset=utf-8,"));
        assert!(!u.contains('<') && !u.contains('"') && !u.contains('#') && !u.contains('&'));
        assert!(u.contains("%23%25%26"));
    }

    #[test]
    fn only_checked_platforms_run_plugins() {
        assert!(runs_on("linux"));
        for os in ["windows", "macos", "android", "ios"] {
            assert!(!runs_on(os), "{os}");
        }
    }
}

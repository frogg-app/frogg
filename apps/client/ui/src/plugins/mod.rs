//! The client-scope plugin runtime (docs/plans/plugins.md, "Client runtime"; ui-next
//! `apps/ui/src/plugins/client-runtime`): client plugins and the client halves of hybrid plugins,
//! installed per device, verified on device and run in sandboxed iframes.
//!
//! - [`index`], [`tar`], [`verify`]: signed index → version → sha256 → manifest match (pure).
//! - [`bridge`]: the capability gate for every `ctx` call (pure).
//! - [`sandbox`]: the iframe + `MessagePort` channel (`bootstrap.js` is shared with ui-next).
//! - [`dev`]: client halves of plugins the active host links from a folder.
//! - [`runtime`]: installed records, device storage, start/stop, views, invoke routing.

pub mod bridge;
pub mod dev;
pub mod index;
pub mod runtime;
pub mod sandbox;
pub mod tar;
pub mod verify;

/// A runtime failure. `code` uses the plugin RPC contract codes (signature_invalid,
/// hash_mismatch, manifest_mismatch, fetch_failed, incompatible, forbidden, not_found,
/// not_active, timeout, plugin_error, invalid_request, internal).
#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub code: &'static str,
    pub message: String,
}

impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

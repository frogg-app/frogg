//! The real providers, registered when `FROGG_RS_NATIVE_AGENTS` is on. One line
//! each, so provider ports land without touching the manager. The test fakes
//! (`FROGG_RS_FAKE_PROVIDERS`) replace these ids when set.

use std::sync::Arc;

use super::acp;
use super::provider::Provider;

#[allow(clippy::vec_init_then_push)]
pub fn native() -> Vec<Arc<dyn Provider>> {
    #[allow(unused_mut)]
    let mut out: Vec<Arc<dyn Provider>> = Vec::new();
    for cfg in acp::builtin() {
        out.push(Arc::new(acp::AcpProvider::new(cfg)));
    }
    out.push(Arc::new(super::codex::CodexProvider::new(
        super::codex::CodexLaunch::from_env(),
    )));
    for flavor in [super::pi::PiFlavor::pi(), super::pi::PiFlavor::omp()] {
        out.push(Arc::new(super::pi::PiProvider::new(flavor)));
    }
    out.push(Arc::new(super::opencode::OpenCodeProvider::new(
        super::opencode::OpenCodeLaunch::from_env(),
    )));
    if let Some(launch) = super::sidecar::launch() {
        out.push(Arc::new(super::sidecar::SidecarProvider::claude(launch)));
    }
    out
}

//! The real providers, registered when `FROGG_RS_NATIVE_AGENTS` is on. One line
//! each, so provider ports land without touching the manager. The test fakes
//! (`FROGG_RS_FAKE_PROVIDERS`) replace these ids when set.

use std::sync::Arc;

use super::acp;
use super::provider::Provider;

pub fn native() -> Vec<Arc<dyn Provider>> {
    #[allow(unused_mut)]
    let mut out: Vec<Arc<dyn Provider>> = Vec::new();
    for cfg in acp::builtin() {
        out.push(Arc::new(acp::AcpProvider::new(cfg)));
    }
    out
}

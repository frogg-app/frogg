//! Shared parts of Frogg Workers. See docs/plans/frogg-workers.md.
//!
//! Playwright client -> hub (daemon side) -> encrypted link -> worker (host) -> ring files -> guest
//! (inside the sandbox) -> Playwright server. The host only relays bytes; it never runs them.
//!
//! Build jobs take the same way: `frogg-workers-hub run` -> hub -> worker -> guest, as a `session`.
//!
//! CI jobs come from the hub's local API and go the same way. Only they get a network: a proxy in the
//! guest passes connections to the hub (`net`), which makes them.
pub mod builds;
pub mod frame;
pub mod keys;
pub mod link;
pub mod net;
pub mod outbox;
pub mod pack;
pub mod playwright;
pub mod ring;
pub mod runs;
pub mod session;
pub mod usage;
pub mod ws;

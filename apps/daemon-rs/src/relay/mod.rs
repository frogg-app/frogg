#![allow(dead_code)] // API-parity helpers the vectors and later slices use.
//! Relay end-to-end encryption and transport, ported from `packages/relay` and
//! `packages/server/src/server/relay-transport.ts`.
//!
//! `crypto` is byte-compatible with tweetnacl's `box` (checked against shared vectors in
//! `tests/fixtures/relay/e2ee-vectors.json`, which the TS side checks too). `channel` is the
//! daemon (responder) side of the `e2ee_hello`/`e2ee_ready` handshake as a sans-IO state machine.

pub mod channel;
pub mod config;
pub mod crypto;
pub mod transport;

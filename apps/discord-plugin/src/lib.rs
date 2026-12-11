//! frogg-discord plugin: a Frogg client that routes #frogg-app posts to triage agents (the
//! dispatch pass), serves the triage CLI agents call through `scripts/discord/triage`, and runs as
//! a long-lived service with a local web UI. A port of `scripts/discord/discord.mjs`; it keeps
//! that script's `state.json` format so it can take over a state dir in place.

pub mod agents;
pub mod args;
pub mod card_reply;
pub mod cards;
pub mod checkback;
pub mod cli;
pub mod click;
pub mod config;
pub mod ctx;
pub mod daemon;
pub mod discord;
pub mod dispatch;
pub mod events;
pub mod gateway;
pub mod ledger;
pub mod live;
pub mod prompt;
pub mod read;
pub mod relay;
pub mod reply;
pub mod route;
pub mod scope;
pub mod serve;
pub mod state;
pub mod status;
pub mod triage;
pub mod watchdog;

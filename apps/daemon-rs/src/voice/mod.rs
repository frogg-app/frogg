//! Voice: speech config, dictation streams, voice mode, spoken alerts, OpenAI STT/TTS
//! over HTTP, the local speech sidecar and PCM16 resampling.
//! Port of packages/server/src/server/{dictation,speech,session/voice,notifications}.
#![allow(dead_code)]

pub mod alerts;
pub mod config;
pub mod conn;
pub mod dictation;
pub mod mode;
pub mod openai;
pub mod resample;
pub mod service;
pub mod sidecar;

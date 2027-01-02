//! Voice: speech config, dictation streams, voice mode, spoken alerts, OpenAI STT/TTS
//! over HTTP, the local speech sidecar and PCM16 resampling.
//! Port of packages/server/src/server/{dictation,speech,session/voice,notifications}.
#![allow(dead_code)]

pub mod alerts;
pub mod callers;
pub mod config;
pub mod conn;
pub mod dictation;
pub mod mode;
pub mod model_check;
pub mod models;
pub mod native_speech;
pub mod openai;
pub mod resample;
pub mod service;
pub mod sherpa_sys;
pub mod sidecar;

//! Voice: dictation stream state machine, OpenAI STT/TTS over HTTP and PCM16 resampling.
//! Port of packages/server/src/server/dictation and speech/providers/openai.
#![allow(dead_code)]

pub mod conn;
pub mod dictation;
pub mod openai;
pub mod resample;

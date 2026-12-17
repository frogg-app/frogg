//! Microphone capture for dictation: `getUserMedia` into a Web Audio `ScriptProcessorNode`, which
//! hands mono float blocks at the device rate to a callback (classic
//! `use-dictation-audio-source.web.ts`, PCM mode). On Android the WebView asks for
//! `RECORD_AUDIO` when `getUserMedia` runs.

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AudioContext, AudioProcessingEvent, MediaStream, MediaStreamAudioSourceNode,
    MediaStreamConstraints, MediaStreamTrack, ScriptProcessorNode,
};

/// A running capture; [`Mic::stop`] (or drop) releases the microphone.
pub struct Mic {
    stream: MediaStream,
    ctx: AudioContext,
    source: MediaStreamAudioSourceNode,
    proc: ScriptProcessorNode,
    _on_audio: Closure<dyn FnMut(AudioProcessingEvent)>,
    /// The device sample rate the blocks come at.
    pub rate: f64,
}

/// The error text for a refused microphone; [`open_settings`] is its fix.
pub const DENIED: &str = "Microphone access was denied";

/// Opens the system page that grants the app the microphone: the app's settings on Android,
/// the privacy page on Windows and macOS. False where there is no such page (Linux, web).
pub async fn open_settings() -> bool {
    use super::{invoke, platform, Platform};
    match platform() {
        Platform::Android | Platform::Ios => {
            super::scan::open_app_settings().await;
            true
        }
        Platform::Windows | Platform::Mac => invoke::<bool>("open_mic_settings", ())
            .await
            .unwrap_or(false),
        _ => false,
    }
}

/// Whether [`open_settings`] has a page to open here.
pub fn can_open_settings() -> bool {
    use super::{platform, Platform};
    matches!(
        platform(),
        Platform::Android | Platform::Ios | Platform::Windows | Platform::Mac
    )
}

fn js_err(e: JsValue) -> String {
    let name = js_sys::Reflect::get(&e, &"name".into())
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    match name.as_str() {
        "NotAllowedError" | "SecurityError" => DENIED.to_owned(),
        "NotFoundError" | "OverconstrainedError" => "No microphone found".to_owned(),
        "NotReadableError" => "The microphone is in use by another app".to_owned(),
        _ => js_sys::Reflect::get(&e, &"message".into())
            .ok()
            .and_then(|v| v.as_string())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "Could not start the microphone".to_owned()),
    }
}

impl Mic {
    /// Asks for the microphone and starts delivering blocks to `on_block`.
    pub async fn start(mut on_block: impl FnMut(&[f32]) + 'static) -> Result<Mic, String> {
        let window = web_sys::window().ok_or("No window")?;
        let devices = window
            .navigator()
            .media_devices()
            .ok()
            // WKWebView leaves `mediaDevices` undefined when the app lacks microphone access.
            .filter(|d| !JsValue::from(d.clone()).is_undefined())
            .ok_or_else(|| "This device cannot record audio here".to_owned())?;
        let constraints = MediaStreamConstraints::new();
        constraints.set_audio(&JsValue::TRUE);
        let promise = devices
            .get_user_media_with_constraints(&constraints)
            .map_err(js_err)?;
        let stream: MediaStream = JsFuture::from(promise)
            .await
            .map_err(js_err)?
            .unchecked_into();
        let ctx = AudioContext::new().map_err(js_err)?;
        let _ = ctx.resume().map(JsFuture::from);
        let source = ctx.create_media_stream_source(&stream).map_err(js_err)?;
        let proc = ctx
            .create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(4096, 1, 1)
            .map_err(js_err)?;
        let on_audio =
            Closure::<dyn FnMut(AudioProcessingEvent)>::new(move |ev: AudioProcessingEvent| {
                if let Ok(buf) = ev.input_buffer() {
                    if let Ok(data) = buf.get_channel_data(0) {
                        on_block(&data);
                    }
                }
            });
        proc.set_onaudioprocess(Some(on_audio.as_ref().unchecked_ref()));
        source.connect_with_audio_node(&proc).map_err(js_err)?;
        // A processor only runs while connected to the output; it writes silence there.
        proc.connect_with_audio_node(&ctx.destination())
            .map_err(js_err)?;
        let rate = ctx.sample_rate() as f64;
        Ok(Mic {
            stream,
            ctx,
            source,
            proc,
            _on_audio: on_audio,
            rate,
        })
    }

    pub fn stop(&self) {
        self.proc.set_onaudioprocess(None);
        let _ = self.source.disconnect();
        let _ = self.proc.disconnect();
        for t in self.stream.get_tracks().iter() {
            if let Ok(t) = t.dyn_into::<MediaStreamTrack>() {
                t.stop();
            }
        }
        let _ = self.ctx.close();
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.stop();
    }
}

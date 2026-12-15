//! Layout breakpoints (ui-next `theme/layout.ts`, `tokens.ts` `bp`): phone < 700 ≤ tablet < 1100 ≤
//! desktop by default; the active layout (`theme::layouts`) may move them.

use leptos::prelude::*;

use super::layouts::Breakpoints;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFactor {
    Phone,
    Tablet,
    Desktop,
}

impl FormFactor {
    pub fn of(width: f64, bp: Breakpoints) -> Self {
        if width < bp.tablet {
            Self::Phone
        } else if width < bp.desktop {
            Self::Tablet
        } else {
            Self::Desktop
        }
    }
}

/// Window size, kept current by one resize listener.
#[derive(Clone, Copy)]
pub struct Viewport {
    pub width: RwSignal<f64>,
    pub height: RwSignal<f64>,
    /// From the active layout (`state::look` keeps it current).
    pub bp: RwSignal<Breakpoints>,
    pub form_factor: Memo<FormFactor>,
    pub docked: Memo<bool>,
}

fn size() -> (f64, f64) {
    let w = window();
    let w0 = w.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    let h0 = w
        .inner_height()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    (w0, h0)
}

impl Viewport {
    pub fn init() -> Self {
        let (w, h) = size();
        let width = RwSignal::new(w);
        let height = RwSignal::new(h);
        let handle = window_event_listener(leptos::ev::resize, move |_| {
            let (w, h) = size();
            width.set(w);
            height.set(h);
        });
        // Lives as long as the app.
        std::mem::forget(handle);
        let bp = RwSignal::new(Breakpoints::DEFAULT);
        Self {
            width,
            height,
            bp,
            form_factor: Memo::new(move |_| FormFactor::of(width.get(), bp.get())),
            docked: Memo::new(move |_| width.get() >= bp.get().docked),
        }
    }

    pub fn phone(&self) -> bool {
        self.form_factor.get() == FormFactor::Phone
    }
}

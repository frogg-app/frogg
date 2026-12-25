//! One client plugin sandbox (ui-next `iframe-sandbox.ts` + `channel.ts`): a
//! `sandbox="allow-scripts"` iframe loaded from a `data:` URL, so it has an opaque origin (no
//! access to the app's DOM, storage or cookies) and its own CSP instead of the app's. It gets one
//! private `MessagePort`; every ctx call arrives on it and goes through [`super::bridge`].
//!
//! Wire: see `bootstrap.js` (shared with ui-next).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use futures::channel::oneshot;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use super::Error;

pub const BOOT_TIMEOUT_MS: i32 = 10_000;
pub const ACTIVATE_TIMEOUT_MS: i32 = 10_000;
pub const INVOKE_TIMEOUT_MS: i32 = 15_000;

const BOOTSTRAP: &str = include_str!("bootstrap.js");

/// Content-Security-Policy for the sandbox document. Network only with the `network` capability.
pub fn csp(capabilities: &[String]) -> String {
    let connect = if capabilities.iter().any(|c| c == "network") {
        "http: https: ws: wss:"
    } else {
        "'none'"
    };
    [
        "default-src 'none'".to_owned(),
        "script-src 'unsafe-inline' blob:".to_owned(),
        format!("connect-src {connect}"),
        "img-src data: blob:".to_owned(),
        "style-src 'unsafe-inline'".to_owned(),
        "form-action 'none'".to_owned(),
        "base-uri 'none'".to_owned(),
    ]
    .join("; ")
}

/// The sandbox document: boots, then waits for the app's port. With `view` (the app's scheme) it
/// is a page: it scrolls, starts in the app's text colour, font and size, and gives the plugin a `#root`
/// to render into. The scheme is in the markup because a frame whose scheme differs from the
/// app's is painted opaque until it is set.
pub fn document(capabilities: &[String], view: Option<&str>) -> String {
    let csp = csp(capabilities).replace('"', "&quot;");
    let (attrs, body) = match view {
        Some(scheme) => (
            format!(r#" data-scheme="{scheme}" style="color-scheme:{scheme}""#),
            r#"<style>html{height:100%;overflow:auto}body,#root{margin:0;height:100%}body{color:var(--text);font-family:var(--font-body);font-size:calc(13.5px*var(--text-scale,1));line-height:1.5}</style><div id="root"></div>"#,
        ),
        None => (String::new(), ""),
    };
    format!(
        r#"<!doctype html><html{attrs}><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="{csp}"></head><body>{body}<script>
{BOOTSTRAP}
(function () {{
  function loadModule(code) {{
    var url = URL.createObjectURL(new Blob([code], {{ type: "text/javascript" }}));
    return import(url).finally(function () {{ URL.revokeObjectURL(url); }});
  }}
  var taken = false;
  window.addEventListener("message", function (event) {{
    if (taken || event.source !== window.parent) return;
    var d = event.data;
    if (!d || d.t !== "frogg-plugin-port" || !event.ports || !event.ports[0]) return;
    taken = true;
    __froggBoot(event.ports[0], loadModule, function () {{ return document.getElementById("root") || document.body; }});
  }});
  window.parent.postMessage({{ t: "frogg-plugin-boot" }}, "*");
}})();
</script></body></html>"#
    )
}

/// `data:` URL for [`document`], percent-encoded.
pub fn data_url(doc: &str) -> String {
    let mut out = String::from("data:text/html;charset=utf-8,");
    for b in doc.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~ !*'()/:;=,@$".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// What a sandbox sends the app: a ctx call to answer.
pub type CallHandler = Rc<
    dyn Fn(
        Rc<Sandbox>,
        Value,
        Value,
    ) -> futures::future::LocalBoxFuture<'static, Result<Value, Error>>,
>;

type Pending = oneshot::Sender<Result<Value, Error>>;
/// Told the methods the plugin registered with `ctx.rpc.handle` whenever they change.
pub type OnHandled = Rc<dyn Fn(Vec<String>)>;
type Listener = Closure<dyn FnMut(web_sys::MessageEvent)>;

/// What to start in a sandbox.
pub struct Spec<'a> {
    pub plugin_id: &'a str,
    pub version: &'a str,
    pub capabilities: &'a [String],
    pub code: &'a str,
    /// The host that sent the code, for a half linked there from a folder ([`super::dev`]).
    pub dev: Option<&'a super::dev::HostKey>,
    /// `None` for the hidden background half.
    pub view: Option<ViewSpec<'a>>,
}

pub struct ViewSpec<'a> {
    pub id: &'a str,
    pub title: &'a str,
    /// The element its frame goes into.
    pub container: web_sys::Element,
    /// The app calls this view may use beyond its capabilities ([`super::bridge`] op names).
    pub supports: &'a [&'a str],
    /// [`crate::theme::tokens::snapshot`].
    pub theme: Value,
}

/// The app end of one sandbox.
pub struct Sandbox {
    pub plugin_id: String,
    pub dev: Option<super::dev::HostKey>,
    pub view: Option<String>,
    iframe: web_sys::HtmlIFrameElement,
    port: RefCell<Option<web_sys::MessagePort>>,
    next_id: Cell<u64>,
    pending: RefCell<HashMap<u64, Pending>>,
    handled: RefCell<Vec<String>>,
    activation: RefCell<Option<oneshot::Sender<Result<(), Error>>>>,
    closed: Cell<bool>,
    on_handled: RefCell<Option<OnHandled>>,
    listeners: RefCell<Vec<Listener>>,
    /// The look a view was last told.
    theme: RefCell<Value>,
}

fn js_err(e: JsValue) -> Error {
    Error::new(
        "internal",
        e.as_string()
            .or_else(|| js_sys::Error::from(e).message().as_string())
            .unwrap_or_else(|| "sandbox error".into()),
    )
}

/// Resolves after `ms`.
pub async fn sleep(ms: i32) {
    let p = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(p).await;
}

/// `fut`, or `Err(timeout)` after `ms`.
async fn with_timeout<T>(
    fut: impl std::future::Future<Output = Result<T, Error>>,
    ms: i32,
    what: String,
) -> Result<T, Error> {
    use futures::future::{select, Either};
    let fut = std::pin::pin!(fut);
    let timer = std::pin::pin!(sleep(ms));
    match select(fut, timer).await {
        Either::Left((r, _)) => r,
        Either::Right(_) => Err(Error::new("timeout", what)),
    }
}

impl Sandbox {
    /// Starts a sandbox and activates the plugin (or renders `view` into `container`).
    pub async fn start(
        spec: Spec<'_>,
        on_call: CallHandler,
        on_handled: Option<OnHandled>,
    ) -> Result<Rc<Self>, Error> {
        let Spec {
            plugin_id,
            version,
            capabilities,
            code,
            dev,
            view,
        } = spec;
        let window = web_sys::window().ok_or_else(|| Error::new("incompatible", "no window"))?;
        let doc = window
            .document()
            .ok_or_else(|| Error::new("incompatible", "no document"))?;
        let iframe: web_sys::HtmlIFrameElement = doc
            .create_element("iframe")
            .map_err(js_err)?
            .unchecked_into();
        iframe
            .set_attribute("sandbox", "allow-scripts")
            .map_err(js_err)?;
        iframe
            .set_attribute("data-frogg-plugin", plugin_id)
            .map_err(js_err)?;
        let style = if view.is_some() {
            "width:100%;height:100%;border:0;display:block;background:transparent"
        } else {
            let _ = iframe.set_attribute("aria-hidden", "true");
            let _ = iframe.set_attribute("tabindex", "-1");
            "position:absolute;width:0;height:0;border:0;visibility:hidden"
        };
        iframe.set_attribute("style", style).map_err(js_err)?;
        if let Some(v) = &view {
            let _ = iframe.set_attribute("data-frogg-plugin-view", v.id);
            iframe.set_title(v.title);
        }
        let scheme = view.as_ref().map(|v| {
            if v.theme["scheme"] == "light" {
                "light"
            } else {
                "dark"
            }
        });
        iframe.set_src(&data_url(&document(capabilities, scheme)));

        let sb = Rc::new(Sandbox {
            plugin_id: plugin_id.to_owned(),
            dev: dev.cloned(),
            view: view.as_ref().map(|v| v.id.to_owned()),
            iframe: iframe.clone(),
            port: RefCell::new(None),
            next_id: Cell::new(1),
            pending: RefCell::new(HashMap::new()),
            handled: RefCell::new(Vec::new()),
            activation: RefCell::new(None),
            closed: Cell::new(false),
            on_handled: RefCell::new(on_handled),
            listeners: RefCell::new(Vec::new()),
            theme: RefCell::new(view.as_ref().map_or(Value::Null, |v| v.theme.clone())),
        });

        // Boot: wait for the frame's hello, then hand it the private port.
        let (boot_tx, boot_rx) = oneshot::channel::<web_sys::MessagePort>();
        let boot_tx = RefCell::new(Some(boot_tx));
        let frame = iframe.clone();
        let on_boot =
            Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
                let Some(win) = frame.content_window() else {
                    return;
                };
                let from_frame = e
                    .source()
                    .is_some_and(|s| JsValue::from(s) == JsValue::from(win.clone()));
                if !from_frame {
                    return;
                }
                let t = js_sys::Reflect::get(&e.data(), &"t".into())
                    .ok()
                    .and_then(|t| t.as_string());
                if t.as_deref() != Some("frogg-plugin-boot") {
                    return;
                }
                let Some(tx) = boot_tx.borrow_mut().take() else {
                    return;
                };
                let Ok(ch) = web_sys::MessageChannel::new() else {
                    return;
                };
                let msg = js_sys::Object::new();
                let _ = js_sys::Reflect::set(&msg, &"t".into(), &"frogg-plugin-port".into());
                let transfer = js_sys::Array::of1(&ch.port2());
                if win.post_message_with_transfer(&msg, "*", &transfer).is_ok() {
                    let _ = tx.send(ch.port1());
                }
            });
        window
            .add_event_listener_with_callback("message", on_boot.as_ref().unchecked_ref())
            .map_err(js_err)?;
        let parent: web_sys::Element = match &view {
            Some(v) => v.container.clone(),
            None => doc
                .body()
                .ok_or_else(|| Error::new("incompatible", "no body"))?
                .into(),
        };
        parent.append_child(&iframe).map_err(js_err)?;
        let port = with_timeout(
            async {
                boot_rx
                    .await
                    .map_err(|_| Error::new("not_active", "Plugin stopped"))
            },
            BOOT_TIMEOUT_MS,
            format!("{plugin_id}: sandbox did not start"),
        )
        .await;
        let _ =
            window.remove_event_listener_with_callback("message", on_boot.as_ref().unchecked_ref());
        drop(on_boot);
        let port = match port {
            Ok(p) => p,
            Err(e) => {
                sb.close();
                return Err(e);
            }
        };

        let weak = Rc::downgrade(&sb);
        let on_msg =
            Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
                if let Some(sb) = weak.upgrade() {
                    let data: Value = serde_wasm_value(&e.data());
                    Sandbox::receive(&sb, data, on_call.clone());
                }
            });
        port.set_onmessage(Some(on_msg.as_ref().unchecked_ref()));
        port.start();
        sb.listeners.borrow_mut().push(on_msg);
        *sb.port.borrow_mut() = Some(port);

        let (act_tx, act_rx) = oneshot::channel();
        *sb.activation.borrow_mut() = Some(act_tx);
        let mut info = json!({"id": plugin_id, "version": version, "dev": dev.is_some(), "capabilities": capabilities});
        if let Some(v) = &view {
            info["view"] = json!(v.id);
            info["supports"] = json!(v.supports);
            info["theme"] = v.theme.clone();
        }
        sb.send(&json!({"t": "init", "code": code, "info": info}));
        let r = with_timeout(
            async {
                act_rx
                    .await
                    .unwrap_or_else(|_| Err(Error::new("not_active", "Plugin stopped")))
            },
            ACTIVATE_TIMEOUT_MS,
            format!("{plugin_id} did not finish activating"),
        )
        .await;
        if let Err(e) = r {
            sb.close();
            return Err(e);
        }
        Ok(sb)
    }

    fn send(&self, msg: &Value) {
        if self.closed.get() {
            return;
        }
        if let Some(port) = self.port.borrow().as_ref() {
            if let Ok(v) = js_sys::JSON::parse(&msg.to_string()) {
                let _ = port.post_message(&v);
            }
        }
    }

    fn receive(sb: &Rc<Self>, m: Value, on_call: CallHandler) {
        if sb.closed.get() {
            return;
        }
        match m["t"].as_str() {
            Some("call") => {
                let id = m["id"].clone();
                let fut = on_call(sb.clone(), m["op"].clone(), m["args"].clone());
                let sb = sb.clone();
                leptos::task::spawn_local(async move {
                    let reply = match fut.await {
                        Ok(v) => json!({"t": "result", "id": id, "ok": true, "value": v}),
                        Err(e) => json!({"t": "result", "id": id, "ok": false, "error": e.message}),
                    };
                    sb.send(&reply);
                });
            }
            Some("result") => {
                let Some(p) = m["id"]
                    .as_u64()
                    .and_then(|id| sb.pending.borrow_mut().remove(&id))
                else {
                    return;
                };
                let r = if m["ok"] == true {
                    Ok(m["value"].clone())
                } else {
                    Err(Error::new(
                        "plugin_error",
                        m["error"].as_str().unwrap_or("failed"),
                    ))
                };
                let _ = p.send(r);
            }
            Some("handled") => {
                let list: Vec<String> = m["methods"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect();
                *sb.handled.borrow_mut() = list.clone();
                let cb = sb.on_handled.borrow().clone();
                if let Some(cb) = cb {
                    cb(list);
                }
            }
            Some("activated") => {
                if let Some(tx) = sb.activation.borrow_mut().take() {
                    let _ = tx.send(Ok(()));
                }
            }
            Some("failed") => {
                if let Some(tx) = sb.activation.borrow_mut().take() {
                    let msg = m["error"].as_str().unwrap_or("failed");
                    let _ = tx.send(Err(Error::new("plugin_error", msg)));
                }
            }
            _ => {}
        }
    }

    pub fn handles(&self, method: &str) -> bool {
        self.handled.borrow().iter().any(|m| m == method)
    }

    pub fn handled(&self) -> Vec<String> {
        self.handled.borrow().clone()
    }

    /// Invokes a method the plugin registered with `ctx.rpc.handle`.
    pub async fn invoke(&self, method: &str, params: Value) -> Result<Value, Error> {
        if self.closed.get() {
            return Err(Error::new("not_active", "Plugin stopped"));
        }
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let (tx, rx) = oneshot::channel();
        self.pending.borrow_mut().insert(id, tx);
        self.send(&json!({"t": "invoke", "id": id, "method": method, "params": params}));
        let r = with_timeout(
            async {
                rx.await
                    .unwrap_or_else(|_| Err(Error::new("not_active", "Plugin stopped")))
            },
            INVOKE_TIMEOUT_MS,
            format!("{method} did not answer in time"),
        )
        .await;
        self.pending.borrow_mut().remove(&id);
        r
    }

    pub fn deliver_event(&self, event: &str, data: &Value) {
        self.send(&json!({"t": "event", "event": event, "data": data}));
    }

    /// Tells a view the app's look, when it differs from what it was last told.
    pub fn set_theme(&self, theme: &Value) {
        if self.view.is_none() || *self.theme.borrow() == *theme {
            return;
        }
        *self.theme.borrow_mut() = theme.clone();
        self.send(&json!({"t": "theme", "theme": theme}));
    }

    /// Whether the user has just clicked or pressed a key in this frame. The app can't see input
    /// inside it, but input there focuses the frame and marks the whole page active for a few
    /// seconds. A click in the app itself does the second, and a frame may take focus on its own,
    /// so this can be fooled: whoever relies on it also tells the user.
    pub fn just_used(&self) -> bool {
        let Some(w) = web_sys::window() else {
            return false;
        };
        let focused = w
            .document()
            .and_then(|d| d.active_element())
            .is_some_and(|e| e == *self.iframe.unchecked_ref::<web_sys::Element>());
        let get = |v: &JsValue, k: &str| js_sys::Reflect::get(v, &k.into()).ok();
        let activation = get(&w.navigator(), "userActivation").filter(JsValue::is_object);
        // Older WebKit has no `userActivation`; focus is all there is to go by.
        let active = activation.is_none_or(|a| get(&a, "isActive") == Some(JsValue::TRUE));
        focused && active
    }

    /// Stops the sandbox: rejects anything pending and removes the frame.
    pub fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        for (_, p) in self.pending.borrow_mut().drain() {
            let _ = p.send(Err(Error::new("not_active", "Plugin stopped")));
        }
        if let Some(tx) = self.activation.borrow_mut().take() {
            let _ = tx.send(Err(Error::new("not_active", "Plugin stopped")));
        }
        if let Some(port) = self.port.borrow_mut().take() {
            port.set_onmessage(None);
            port.close();
        }
        self.on_handled.borrow_mut().take();
        self.iframe.remove();
    }
}

/// A structured-clone value from the port as JSON (non-JSON parts become null).
fn serde_wasm_value(v: &JsValue) -> Value {
    js_sys::JSON::stringify(v)
        .ok()
        .and_then(|s| s.as_string())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csp_follows_network_capability() {
        assert!(csp(&[]).contains("connect-src 'none'"));
        assert!(csp(&["network".into()]).contains("connect-src http: https: ws: wss:"));
        assert!(csp(&[]).starts_with("default-src 'none'"));
    }

    #[test]
    fn document_and_data_url() {
        let d = document(&[], Some("light"));
        assert!(d.contains(r#"<html data-scheme="light" style="color-scheme:light">"#));
        assert!(d.contains("__froggBoot(port, loadModule, getRoot)"));
        assert!(d.contains(r#"<div id="root"></div>"#));
        assert!(!document(&[], None).contains("id=\"root\""));
        let u = data_url("<a href=\"x\">#%&</a>");
        assert!(u.starts_with("data:text/html;charset=utf-8,"));
        assert!(!u.contains('<') && !u.contains('"') && !u.contains('#') && !u.contains('&'));
        assert!(u.contains("%23%25%26"));
    }
}

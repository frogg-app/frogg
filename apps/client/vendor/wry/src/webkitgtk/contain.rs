// Frogg patch (see FROGG.md): what WebKitGTK lets a frame do past its Content-Security-Policy.

use std::ffi::{CStr, c_char, c_int, c_void};

use gtk::glib::translate::ToGlibPtr;
use webkit2gtk::{
  ContextMenuAction, ContextMenuExt, ContextMenuItemExt, Settings, WebView, WebViewExt,
};

unsafe extern "C" {
  fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// WebKitGTK's calls to switch a feature, which the bindings don't have. Looked up when running, as
/// they came with 2.42 and the app must still start on an older one.
struct Features {
  all: unsafe extern "C" fn() -> *mut c_void,
  unref: unsafe extern "C" fn(*mut c_void),
  len: unsafe extern "C" fn(*mut c_void) -> usize,
  get: unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void,
  identifier: unsafe extern "C" fn(*mut c_void) -> *const c_char,
  set: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int),
}

impl Features {
  fn load() -> Option<Self> {
    let find = |name: &CStr| {
      // A null handle is RTLD_DEFAULT: the libraries the app is linked with.
      let f = unsafe { dlsym(std::ptr::null_mut(), name.as_ptr()) };
      (!f.is_null()).then_some(f)
    };
    // The types are those of WebKitSettings.h and WebKitFeature.h.
    unsafe {
      Some(Self {
        all: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_void>(find(
          c"webkit_settings_get_all_features",
        )?),
        unref: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(find(
          c"webkit_feature_list_unref",
        )?),
        len: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> usize>(find(
          c"webkit_feature_list_get_length",
        )?),
        get: std::mem::transmute::<
          *mut c_void,
          unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void,
        >(find(c"webkit_feature_list_get")?),
        identifier: std::mem::transmute::<
          *mut c_void,
          unsafe extern "C" fn(*mut c_void) -> *const c_char,
        >(find(c"webkit_feature_get_identifier")?),
        set: std::mem::transmute::<
          *mut c_void,
          unsafe extern "C" fn(*mut c_void, *mut c_void, c_int),
        >(find(c"webkit_settings_set_feature_enabled")?),
      })
    }
  }

  /// Finds `<link rel=preconnect>` among the features, and turns it off in `settings` if given.
  fn preconnect(&self, settings: Option<&Settings>) -> bool {
    unsafe {
      let list = (self.all)();
      if list.is_null() {
        return false;
      }
      let mut found = false;
      for i in 0..(self.len)(list) {
        let feature = (self.get)(list, i);
        let id = (self.identifier)(feature);
        if id.is_null() || CStr::from_ptr(id) != c"LinkPreconnect" {
          continue;
        }
        found = true;
        if let Some(settings) = settings {
          let settings: *mut webkit2gtk_sys::WebKitSettings = settings.to_glib_none().0;
          (self.set)(settings.cast(), feature, 0);
        }
      }
      (self.unref)(list);
      found
    }
  }
}

/// Whether [`contain`] can do all it has to with this WebKitGTK.
pub(crate) fn can_contain() -> bool {
  Features::load().is_some_and(|f| f.preconnect(None))
}

/// Closes the ways out that no policy covers. Before the WebView loads anything.
///
/// - `<link rel=preconnect>` looks up and connects to any host a frame names, whatever its
///   `connect-src`.
/// - The menu on a link or picture opens or fetches its address, also from a sandboxed frame. The
///   menu doesn't say which frame it is for, so those items go everywhere; copying stays.
pub(crate) fn contain(webview: &WebView) {
  if let (Some(features), Some(settings)) = (Features::load(), WebViewExt::settings(webview)) {
    features.preconnect(Some(&settings));
  }
  webview.connect_context_menu(|_, menu, _, _| {
    for item in menu.items() {
      if leaves(item.stock_action()) {
        menu.remove(&item);
      }
    }
    // Handled, so not shown, when nothing is left.
    menu.n_items() == 0
  });
}

fn leaves(action: ContextMenuAction) -> bool {
  use ContextMenuAction::*;
  matches!(
    action,
    OpenLink
      | OpenLinkInNewWindow
      | DownloadLinkToDisk
      | OpenImageInNewWindow
      | DownloadImageToDisk
      | OpenFrameInNewWindow
      | OpenVideoInNewWindow
      | OpenAudioInNewWindow
      | DownloadVideoToDisk
      | DownloadAudioToDisk
  )
}

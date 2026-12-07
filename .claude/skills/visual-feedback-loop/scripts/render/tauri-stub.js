(() => {
  let id = 1;
  const R = {
    desktop_settings: {
      launchAtLogin: true,
      startHidden: false,
      showTray: true,
      closeToTray: true,
      zoom: 1.0,
    },
    desktop_info: {
      version: "1.6.14-next.40",
      os: "linux",
      osVersion: "Ubuntu 24.04",
      arch: "x86_64",
      locale: "en-AU",
      webview: "WebKitGTK 2.46",
      logDir: "~/.local/share/app.frogg.next/logs",
      dataDir: "~/.local/share/app.frogg.next",
      configDir: "~/.config/app.frogg.next",
      downloadsDir: "~/Downloads",
      logFile: "~/.local/share/app.frogg.next/logs/frogg.log",
    },
    native_info: {},
    notify_permission: "granted",
    update_state: null,
    update_check: null,
    "plugin:event|listen": 1,
    "plugin:event|unlisten": null,
    ...window.__STUB_EXTRA,
  };
  window.__STUB_CALLS = [];
  window.__TAURI_INTERNALS__ = {
    invoke: (cmd, args) => {
      window.__STUB_CALLS.push(cmd);
      const f = (window.__STUB_FN || {})[cmd];
      if (f) return Promise.resolve(f(args));
      return cmd in R ? Promise.resolve(R[cmd]) : Promise.reject("stub: " + cmd);
    },
    transformCallback: (cb) => {
      const n = id++;
      window["_" + n] = cb;
      return n;
    },
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
  };
})();

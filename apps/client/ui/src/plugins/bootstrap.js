// Runs inside a client plugin's sandboxed iframe. See sandbox.rs. The same code, laid out by the
// formatter, is the string in apps/ui `client-runtime/sandbox-bootstrap.ts`; a test there
// compares the two, so change both.
function __froggBoot(port, loadModule, getRoot) {
  var nextId = 1;
  var pending = new Map();
  var handlers = new Map();
  var eventListeners = new Map();
  var audioListeners = new Set();
  var themeListeners = new Set();
  var theme = null;
  var started = false;
  function errorText(e) {
    return e && e.message ? String(e.message) : String(e);
  }
  function call(op, args) {
    var id = nextId++;
    return new Promise(function (resolve, reject) {
      pending.set(id, { resolve: resolve, reject: reject });
      port.postMessage({ t: "call", id: id, op: op, args: args });
    });
  }
  // The app's look, for a view: tokens become CSS variables on :root, so var(--panel) works.
  function applyTheme(next) {
    var old = theme ? theme.tokens : {};
    theme = Object.freeze({
      scheme: next.scheme === "light" ? "light" : "dark",
      tokens: Object.freeze(Object.assign({}, next.tokens)),
    });
    var el = typeof document === "undefined" ? null : document.documentElement;
    if (!el) return;
    el.setAttribute("data-scheme", theme.scheme);
    el.style.colorScheme = theme.scheme;
    Object.keys(old).forEach(function (k) {
      if (!(k in theme.tokens)) el.style.removeProperty("--" + k);
    });
    Object.keys(theme.tokens).forEach(function (k) {
      el.style.setProperty("--" + k, theme.tokens[k]);
    });
  }
  function announce() {
    port.postMessage({ t: "handled", methods: Array.from(handlers.keys()) });
  }
  function makeLog(level) {
    return function (message, data) {
      void call("log", { level: level, message: String(message), data: data });
    };
  }
  function buildCtx(info) {
    var caps = new Set(info.capabilities || []);
    // What this app can do beyond the capabilities; members it lacks are left off ctx.
    var supports = new Set(info.supports || []);
    var ctx = {
      apiVersion: 1,
      log: {
        debug: makeLog("debug"),
        info: makeLog("info"),
        warn: makeLog("warn"),
        error: makeLog("error"),
      },
      plugin: Object.freeze({
        id: info.id,
        version: info.version,
        dev: !!info.dev,
        capabilities: Object.freeze((info.capabilities || []).slice()),
      }),
    };
    if (caps.has("settings.store")) {
      ctx.settings = {
        get: function (key) {
          return call("settings.get", { key: key }).then(function (v) {
            return v === null ? undefined : v;
          });
        },
        set: function (key, value) {
          return call("settings.set", { key: key, value: value }).then(function () {
            return undefined;
          });
        },
        delete: function (key) {
          return call("settings.delete", { key: key }).then(function () {
            return undefined;
          });
        },
        all: function () {
          return call("settings.all", {});
        },
      };
    }
    if (caps.has("rpc")) {
      ctx.rpc = {
        handle: function (method, fn) {
          if (typeof method !== "string" || typeof fn !== "function")
            throw new Error("rpc.handle(method, fn)");
          handlers.set(method, fn);
          announce();
          return {
            dispose: function () {
              if (handlers.get(method) === fn) {
                handlers.delete(method);
                announce();
              }
            },
          };
        },
        call: function (method, params) {
          return call("rpc.call", { method: method, params: params });
        },
      };
    }
    if (caps.has("ui.contribute") || caps.has("ui.external")) {
      ctx.ui = {};
      if (caps.has("ui.contribute"))
        ctx.ui.notify = function (message, level) {
          void call("ui.notify", { message: String(message), level: level });
        };
      if (caps.has("ui.contribute") && info.view && supports.has("ui.copy_text"))
        ctx.ui.copyText = function (text) {
          return call("ui.copy_text", { text: String(text) }).then(function (v) {
            return v === true;
          });
        };
      if (caps.has("ui.external"))
        ctx.ui.openExternal = function (url) {
          return call("ui.open_external", { url: String(url) }).then(function (v) {
            return v === true;
          });
        };
    }
    if (caps.has("rpc")) {
      ctx.events = {
        on: function (event, fn) {
          if (typeof event !== "string" || typeof fn !== "function")
            throw new Error("events.on(event, fn)");
          var set = eventListeners.get(event);
          if (!set) {
            set = new Set();
            eventListeners.set(event, set);
          }
          set.add(fn);
          return {
            dispose: function () {
              set.delete(fn);
            },
          };
        },
        emit: function (event, data) {
          void call("events.emit", {
            event: String(event),
            data: data === undefined ? null : data,
          });
        },
      };
    }
    if (caps.has("media.microphone") || caps.has("media.audio")) {
      ctx.media = {
        startCapture: function () {
          return call("media.capture.start", {}).then(function () {
            return undefined;
          });
        },
        stopCapture: function () {
          void call("media.capture.stop", {});
        },
        onAudio: function (fn) {
          if (typeof fn !== "function") throw new Error("media.onAudio(fn)");
          audioListeners.add(fn);
          return {
            dispose: function () {
              audioListeners.delete(fn);
            },
          };
        },
        play: function (audio) {
          return call("media.play", {
            data: audio && audio.data,
            format: audio && audio.format,
          }).then(function () {
            return undefined;
          });
        },
        stopPlayback: function () {
          void call("media.stop", {});
        },
      };
    }
    if (caps.has("composer")) {
      ctx.composer = {
        insertText: function (text) {
          return call("composer.insert", { text: String(text) }).then(function (v) {
            return v === true;
          });
        },
      };
    }
    if (info.view) {
      var view = {
        id: String(info.view),
        close: function () {
          void call("view.close", {});
        },
      };
      if (supports.has("view.open_settings"))
        view.openSettings = function () {
          void call("view.open_settings", {});
        };
      ctx.view = Object.freeze(view);
    }
    if (theme) {
      ctx.theme = Object.freeze({
        get scheme() {
          return theme.scheme;
        },
        get tokens() {
          return theme.tokens;
        },
        onChange: function (fn) {
          if (typeof fn !== "function") throw new Error("theme.onChange(fn)");
          themeListeners.add(fn);
          return {
            dispose: function () {
              themeListeners.delete(fn);
            },
          };
        },
      });
    }
    return Object.freeze(ctx);
  }
  function reply(id, promise) {
    Promise.resolve()
      .then(function () {
        return promise();
      })
      .then(
        function (value) {
          var safe;
          try {
            safe = value === undefined ? null : JSON.parse(JSON.stringify(value));
          } catch {
            port.postMessage({ t: "result", id: id, ok: false, error: "result is not JSON" });
            return undefined;
          }
          port.postMessage({ t: "result", id: id, ok: true, value: safe });
          return undefined;
        },
        function (e) {
          port.postMessage({ t: "result", id: id, ok: false, error: errorText(e) });
        },
      );
  }
  // MessagePort.onmessage starts the port implicitly; addEventListener would not.
  // oxlint-disable-next-line unicorn/prefer-add-event-listener
  port.onmessage = function (event) {
    var m = event.data;
    if (!m || typeof m !== "object") return;
    if (m.t === "result") {
      var p = pending.get(m.id);
      if (!p) return;
      pending.delete(m.id);
      if (m.ok) p.resolve(m.value);
      else p.reject(new Error(m.error));
      return;
    }
    if (m.t === "event") {
      var listeners = eventListeners.get(m.event);
      if (listeners)
        listeners.forEach(function (fn) {
          try {
            fn(m.data);
          } catch (e) {
            void call("log", { level: "error", message: errorText(e) });
          }
        });
      return;
    }
    if (m.t === "theme" && theme && m.theme) {
      applyTheme(m.theme);
      themeListeners.forEach(function (fn) {
        try {
          fn(theme);
        } catch (e) {
          void call("log", { level: "error", message: errorText(e) });
        }
      });
      return;
    }
    if (m.t === "audio") {
      audioListeners.forEach(function (fn) {
        try {
          fn(m.chunk);
        } catch (e) {
          void call("log", { level: "error", message: errorText(e) });
        }
      });
      return;
    }
    if (m.t === "invoke") {
      reply(m.id, function () {
        var fn = handlers.get(m.method);
        if (!fn) throw new Error("No client handler for " + m.method);
        return fn(m.params);
      });
      return;
    }
    if (m.t === "init" && !started) {
      started = true;
      if (m.info && m.info.theme) applyTheme(m.info.theme);
      var ctx = buildCtx(m.info || {});
      Promise.resolve()
        .then(function () {
          return loadModule(String(m.code));
        })
        .then(function (mod) {
          if (ctx.view) {
            var render = mod && mod.views && mod.views[ctx.view.id];
            if (typeof render !== "function")
              throw new Error(
                "The client entry does not export views[" + JSON.stringify(ctx.view.id) + "]",
              );
            return render(getRoot(), ctx);
          }
          var activate = mod && (typeof mod.default === "function" ? mod.default : mod.activate);
          if (typeof activate !== "function")
            throw new Error("The client entry does not export activate()");
          return activate(ctx);
        })
        .then(
          function () {
            announce();
            port.postMessage({ t: "activated" });
            return undefined;
          },
          function (e) {
            port.postMessage({ t: "failed", error: errorText(e) });
          },
        );
    }
  };
  if (typeof port.start === "function") port.start();
}

# Frogg Next RS (apps/client)

The Rust Frogg client: a port of `apps/ui-next` to a Leptos UI compiled to WebAssembly, a Rust
client core, and a Tauri v2 shell for desktop and Android. Architecture: `docs/plans/rust-client.md`;
workstreams and contracts: `docs/plans/rust-client-work.md`.

## Layout

| Path                          | Crate                | What                                                                                      |
| ----------------------------- | -------------------- | ----------------------------------------------------------------------------------------- |
| `core/`                       | `frogg-client-core`  | `DaemonClient`: WebSocket and relay (E2EE) transports, RPCs, binary frames, reconnect     |
| `render/`                     | `frogg-render`       | Markdown, syntax highlight, diff and terminal components; `styles/render.css`             |
| `plugin-frame/`               | `frogg-plugin-frame` | The document a client plugin's frame loads, and which desktop apps run one                |
| `ui/`                         | `frogg-ui`           | Leptos CSR app (Trunk). `src/shell` app chrome, `src/views` screens, `src/state` stores   |
| `ui/styles/`                  |                      | Plain CSS on the theme's custom properties (`theme.css` mirrors `ui-next/src/theme`)      |
| `src-tauri/`                  | `frogg-app`          | Tauri v2 shell, native bridge (`ui/src/native` is the UI side), Android project in `gen/` |
| `scripts/shot.mjs`            |                      | Headless Chromium screenshot helper (dev only)                                            |
| `../../crates/frogg-protocol` | `frogg-protocol`     | Generated wire types                                                                      |

Overlays: every modal `Sheet` portals itself to `<body>`; `Floating` popovers stay anchored in
their parent. One stacking scale lives at the top of `ui/styles/components.css`.

## Prerequisites

- Rust stable with `wasm32-unknown-unknown` (`rustup target add wasm32-unknown-unknown`)
- `trunk` (`cargo install trunk`), `tauri-cli` v2 (`cargo install tauri-cli`) for the shell
- Android: SDK (platform 36, build-tools 35), NDK 27, JDK 17, and the Android Rust targets
  (`rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android`)

## Build and run

From `apps/client`:

```sh
# Browser: serves on http://localhost:1420 with rebuild on save
cd ui && trunk serve

# Release web bundle into ui/dist
cd ui && trunk build --release

# Desktop shell (runs trunk serve for you)
cargo tauri dev
cargo tauri build            # bundles for the current OS

# Android
cargo tauri android dev      # device or emulator
cargo tauri android build --apk
```

In the browser the app first tries the page's own origin as a host (`/ws`), which is right when a
daemon serves the bundle. Under `trunk serve` add your daemon from the Hosts sheet
(address `127.0.0.1:6767`, plus its password if it has one).

## Checks

```sh
cargo fmt --check
cargo clippy --workspace -- -D warnings
cargo clippy -p frogg-ui -p frogg-render -p frogg-client-core --target wasm32-unknown-unknown -- -D warnings
cargo test --workspace
cargo check -p frogg-ui --target wasm32-unknown-unknown
```

CI (`.github/workflows/rust-client.yml`) runs the wasm check and the core/render tests, builds the
desktop bundles and the Android APK, and attaches them to `-next.N` releases.

`apps/client/e2e/smoke.mts` walks every screen against a throwaway mock daemon (see its header);
`SMOKE_WARN=1` on a debug build also prints reactive-graph warnings.

`vendor/wry` is wry with two changes, which keep the native bridge out of plugin frames and serve
those frames on the desktop; its `FROGG.md` says why and how to update it.
`apps/client/e2e/android-frames.mjs` checks the first on an Android emulator,
`apps/client/e2e/plugin-dev-client.mts` walks linked plugins in a browser, and
`apps/client/e2e/plugin-desktop.sh` runs hostile plugins in the real Linux app, in a container.
`apps/client/e2e/plugin-sessions.mts` walks the sessions plugins start: hidden, found and counted.
`apps/client/e2e/plugin-alerts.mts` checks that their OS notifications can be switched off.
`apps/client/e2e/side-chats.mts` walks side chats, with the mock provider or a real Claude.
`apps/client/e2e/file-viewers.mts` opens a folder of media, PDFs and fonts in the Files viewer.

The UI runs no animations on a page driven by a script (`navigator.webdriver`): on a machine
without a GPU they cost a large part of a core for as long as the browser is open. To capture
motion, open it with `?motion=on`, store `frogg.motion` = `on` in `localStorage`, or pass
`--motion` to `scripts/shot.mjs`.

Release wasm size at the time of writing: about 5.5 MB raw, 2.1 MB gzip.

## Status

Web and desktop are feature-complete against ui-next (phases 0–6 of the plan) and verified live
against a real Claude provider:

- Daemon restart mid-turn: the client reconnects about 0.8 s after the daemon is healthy, the
  interrupted turn resumes to completion and a message sent during the resume is answered.
- Streaming holds 60 fps on a 1,200-word reply (p99 frame 16.8 ms, desktop, release build).
- Fork keeps provider, model and thinking level; pair by code prefills the address from
  `?daemon=`; the file editor's Revert appears only with an edit and restores the file; subagent
  rows show their real step count.
- A debug-build walk (smoke plus a live session) logs no untracked-read or disposed-signal
  warnings and no panics.

## Known gaps

- Android: the APK builds in CI but has not been run on a real device.
- Client plugins run on the web and in the Linux app. They are off in the Windows and macOS apps
  until `e2e/plugin-desktop.mts` has been run there; it drives WebKitWebDriver, so it needs a way to
  drive those apps first. The switch is `runs_on` in `plugin-frame/src/lib.rs`. Off on Android too.
- `cargo tauri dev` runs no client plugins: its page comes from trunk, without the app's CSP.
- Desktop updater: no signing key yet, so updates are not verified.
- iOS: not started.
- WASM size sits just above the 2 MB gzip gate; slimming the protocol decode is the next lever.
- CI panel: re-run and cancel need a daemon RPC that does not exist yet.
- Lab fixtures and screenshot parity (plan phase 7) are not ported.

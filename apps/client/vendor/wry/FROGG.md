# Frogg's copy of wry

wry 0.57.1 from crates.io, without its examples and repository files. `apps/client/Cargo.toml` puts
it in place of the published crate for every target.

One change, in `with_initialization_script_for_main_only` (`src/lib.rs`): a script meant for the
main frame only is wrapped in `if (window === window.top) { … }`.

Why: on Android and Windows wry adds every initialization script to every frame, whatever the
caller asked for. Tauri's scripts hold the native bridge and the key its calls need, so a plugin's
sandboxed frame got both, and on Android its calls passed for the app's own. macOS and Linux
already keep these scripts out of subframes; there the check changes nothing.

`src-tauri/src/lib.rs` doesn't build when the published crate is used instead. To move to another
wry: copy that version here, make the change again, and run `apps/client/e2e/android-frames.mjs`
on an emulator. Drop this copy once wry honours `for_main_frame_only` on
both platforms.

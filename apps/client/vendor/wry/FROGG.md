# Frogg's copy of wry

wry 0.57.1 from crates.io, without its examples and repository files. `apps/client/Cargo.toml` puts
it in place of the published crate for every target.

Two changes.

1. In `with_initialization_script_for_main_only` (`src/lib.rs`): a script meant for the
main frame only is wrapped in `if (window === window.top) { … }`.

Why: on Android and Windows wry adds every initialization script to every frame, whatever the
caller asked for. Tauri's scripts hold the native bridge and the key its calls need, so a plugin's
sandboxed frame got both, and on Android its calls passed for the app's own. macOS and Linux
already keep these scripts out of subframes; there the check changes nothing.

2. `set_frame_protocol` (`src/lib.rs`, and `with_frame_protocol`, which both constructors call): a
custom protocol for every WebView that Tauri doesn't know about.

Why: the desktop app serves a plugin's frame from a scheme of its own. `is_local_url` in Tauri takes
any page of a scheme registered through Tauri for the app itself, which may call every command. The
app's `e2e/plugin-desktop.mts` fails when the scheme is registered that way.

`src-tauri/src/lib.rs` doesn't build when the published crate is used instead. To move to another
wry: copy that version here, make both changes again, and run `apps/client/e2e/android-frames.mjs`
on an emulator and `apps/client/e2e/plugin-desktop.sh`. The first change can go once wry honours
`for_main_frame_only` on both platforms, the second once Tauri can register a scheme that isn't local.

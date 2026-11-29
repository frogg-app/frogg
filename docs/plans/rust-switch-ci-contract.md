# Rust switch: what CI must build

Contract between the code on `frogg-next` and `.github/workflows/**`. Each section is owned by
the agent that wrote it; append, don't overwrite.

## Daemon

The Frogg Next (`-next.N`) daemon bundle on every platform is the Rust binary plus the bundled
Node runtime and built worker. `daemon start` (and so every service file and the Windows Run
key launcher) runs `bin/frogg-daemond --supervise` by default on this line; nothing needs a
system Node.

Per bundle target (`release.yml`, daemon bundle matrix, `line == 'next'` only):

| Bundle target          | Rust triple                 | Build                                                                                                     | Bundle path             |
| ---------------------- | --------------------------- | --------------------------------------------------------------------------------------------------------- | ----------------------- |
| `linux-x64`            | `x86_64-unknown-linux-gnu`  | `cargo zigbuild --release --locked --target <triple>.2.28`                                                | `bin/frogg-daemond`     |
| `linux-arm64`          | `aarch64-unknown-linux-gnu` | same                                                                                                      | `bin/frogg-daemond`     |
| `darwin-x64`           | `x86_64-apple-darwin`       | `cargo build --release --locked --target <triple>`                                                        | `bin/frogg-daemond`     |
| `darwin-arm64`         | `aarch64-apple-darwin`      | same                                                                                                      | `bin/frogg-daemond`     |
| `win-x64`              | `x86_64-pc-windows-msvc`    | `cargo build --release --locked --target <triple>` on a Windows runner (or `cargo xwin build` from Linux) | `bin/frogg-daemond.exe` |
| `win-arm64` (if built) | `aarch64-pc-windows-msvc`   | same                                                                                                      | `bin/frogg-daemond.exe` |

Required workflow changes:

- **Drop the `!startsWith(matrix.target, 'win-')` guard** on "Resolve the Rust front target" and
  add the `win-*` triples. The Windows supervisor now speaks to the worker over a named pipe
  (`FROGG_SUPERVISOR_CHANNEL`), so the Windows bundle must carry the binary.
- Output path: `apps/daemon-rs/target/<triple>/release/frogg-daemond.exe` on Windows. Pass it
  as `--rust-front`; `build-daemon-bundle.mjs` stages it as `bin/frogg-daemond.exe` and records
  `manifest.json.rustFront.binary`.
- The build script needs the repo's `node_modules` (the branding `build.rs` runs `tsc`); keep
  `npm ci` before `cargo build`.
- macOS: sign and notarise `bin/frogg-daemond` with the rest of the bundle (it is now the
  process that holds the listener; an unsigned binary trips Gatekeeper on first launch).
  Windows: sign `frogg-daemond.exe` with the same certificate as the CLI launcher if the bundle
  is signed.
- `rust-daemon.yml`: add a `windows-latest` job running `cargo test` (the Windows channel,
  pid probe and signal code paths compile only there) and a `cargo check --target
x86_64-pc-windows-msvc` on Linux PRs is not enough on its own.
- Smoke (recommended, per OS): unpack the bundle into a temp dir, run
  `bin/frogg-daemond --supervise` with a throwaway `FROGG_NEXT_HOME` and a free
  `FROGG_NEXT_LISTEN`, wait for `/api/health`, then stop it. A bare `--supervise` resolves
  `node/bin/node` (`node/node.exe`) and `daemon/packages/server/dist/server/server/daemon-worker.js`
  relative to the binary.
- Stable and beta bundles still must not carry the binary.

# Rust client switch: what CI must build and attach

Phase 8 of [rust-client.md](rust-client.md). From the switch on, every `vX.Y.Z-next.N` release
ships Frogg Next as the Rust client (`apps/client`, Tauri v2). There is no Electron or Expo build
of Frogg Next any more: `apps/ui-next` is deleted, and so are `ui-next-desktop.yml` and
`ui-next-android.yml`.

The branch `rs/switch` already makes the minimal workflow edits below (commit
`ci: ship Frogg Next from the Rust client only`). The workflow owner should review them and keep
them, or carry the same behaviour into their own version of the files.

## Identity

| Thing                | Value                                                        |
| -------------------- | ------------------------------------------------------------ |
| Product name         | `Frogg Next`                                                 |
| App id / bundle id   | `app.frogg.next` (as the Electron and Expo builds)           |
| Android package      | `app.frogg.next`, signed with the `FROGG_NEXT_ANDROID_*` key |
| Desktop binary / deb | `frogg-next`                                                 |
| Deep-link scheme     | `frogg-next` (it still pairs from `frogg-next-rs://` links)  |
| Tauri updater feed   | `frogg-next-latest.json`                                     |
| Release asset prefix | `Frogg-Next-<version>-`                                      |

## Secrets

| Secret                                                                                     | Used for                                                          |
| ------------------------------------------------------------------------------------------ | ----------------------------------------------------------------- |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`                          | Tauri updater signatures. The public key is in `tauri.conf.json`. |
| `FROGG_NEXT_ANDROID_KEYSTORE_BASE64`, `_PASSWORD`, `_KEY_ALIAS` (`_KEY_PASSWORD` optional) | The APK. It must be this key: the Expo Frogg Next APKs carry it.  |
| Windows Trusted Signing (`AZURE_*`, `TRUSTED_SIGNING_*`)                                   | See "Windows signing" below.                                      |

`FROGG_NEXT_RS_UPDATER_KEY*` are no longer read. The private updater key is kept offline under
`~/.frogg-secrets/tauri-updater/` on the build host.

## Jobs (release.yml)

- `next-rs` calls `rust-client.yml` with `release-tag` on every `-next.N`, including an
  `only: android` run. It replaces `next-desktop` and `next-android`.
- `updater-manifest` and `publish` gate a `-next.N` on `next-rs` succeeding.
- `daemon-build`, on a `-next.N`, installs Rust (wasm32 target) and Trunk and runs
  `npm run build:server && npm run build:daemon-web-ui -- --app client`, so the daemon's web UI is
  the Rust client. Classic and beta releases keep `--skip-export` with the `ui-dist` artifact.
  The `ui` job still runs (unused on a `-next.N`); dropping it there is an optional saving.

## What `rust-client.yml` must produce

Bundles (the `desktop` and `android` jobs):

| Runner      | Bundles                                                           |
| ----------- | ----------------------------------------------------------------- |
| linux-x64   | `deb`, `appimage` (+ `.AppImage.sig` when signed)                 |
| windows-x64 | `nsis` (+ `.exe.sig`); never MSI (prerelease versions break it)   |
| macos-arm64 | `app`, `dmg` (+ `.app.tar.gz` and `.sig`)                         |
| android     | universal release APK, `versionCode` from the existing stamp step |

With the updater key set, pass `{"bundle":{"createUpdaterArtifacts":true}}` (already done).

The `release` job runs `scripts/release/rust-client-assets.mjs`, which writes, and must upload in
this order (payloads before feeds):

1. `Frogg-Next-<v>-linux-x64.AppImage`, `-linux-x86_64.deb`, `-windows-x64.exe`,
   `-mac-arm64.dmg`, `-macos-arm64.app.tar.gz`, `-android-universal.apk`, every `.sig`.
2. `Frogg-Next-<v>-SHA256SUMS`.
3. `frogg-next-latest.yml`, `frogg-next-latest-linux.yml`, `frogg-next-latest-mac.yml`:
   electron-updater feeds that move the Electron installs (see below).
4. `frogg-next-latest.json` (only when signed).

`release.json` keeps its shape: `froggNext` names the three `.yml` feeds and the checksum list,
`froggNextRs` names the checksum list and, when signed, the `.json` feed.
`verify-release-assets.mjs` checks both unchanged.

## Upgrade paths this relies on

| Install                            | How it reaches the Rust build                                                                                                                                                                                                                                                         |
| ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Electron, Windows (NSIS)           | Its updater reads `frogg-next-latest.yml`, downloads the Tauri NSIS installer, checks its sha512 and runs it on restart. The installer's pre-install hook (`src-tauri/windows/hooks.nsh`) silently uninstalls the per-user Electron app (electron-builder GUID for `app.frogg.next`). |
| Electron, Linux AppImage           | Its updater reads `frogg-next-latest-linux.yml` and swaps the AppImage file for the Tauri AppImage.                                                                                                                                                                                   |
| Electron, Linux deb                | It offers `Frogg-Next-<v>-linux-x86_64.deb` for download; same package name `frogg-next`, so `apt`/`dpkg` upgrades it.                                                                                                                                                                |
| Electron, macOS                    | It offers `Frogg-Next-<v>-mac-<arch>.dmg`; the user drags `Frogg Next.app` over the old one (same name and bundle id). Only `arm64` is built; an Intel Mac falls back to the release page.                                                                                            |
| Expo, Android                      | Its APK updater takes `Frogg-Next-<v>-android-universal.apk` (same package and key, higher `versionCode`).                                                                                                                                                                            |
| Rust preview (`app.frogg.next.rs`) | Not migrated: it polled `frogg-next-rs-latest.json`, which is no longer published. Uninstall it and install Frogg Next.                                                                                                                                                               |

## Windows signing

electron-updater verifies a Windows update's Authenticode publisher when the Electron build had
a `publisherName` (set only when Trusted Signing was configured for that build). If the shipped
Electron Frogg Next was signed, the Tauri NSIS installer must be signed with the same
certificate or the Electron updater rejects it. Then add a Trusted Signing step to the
`windows-x64` desktop job (Tauri's `bundle.windows.signCommand`, or signing the `.exe` before the
updater signature is made; the `.sig` must be computed over the final signed file). If the
Electron build was unsigned, nothing is needed.

## Not CI's job any more

- `ui-next-desktop.yml`, `ui-next-android.yml`, `apps/ui-next/scripts/*`, and the
  `frogg-next-desktop-*`/`Frogg-Next-*-win-x64.zip`/`-mac-*.zip` assets.
- The Electron classic app (`apps/desktop`, `electron-desktop.yml`) still lives on `frogg-next`
  for the shared workflows (`branding.yml`, `build-selected.yml`, `cache-warm.yml`) and is never
  shipped from a `-next.N`. Removing it, with `apps/ui`, is a separate change that touches those
  workflows.

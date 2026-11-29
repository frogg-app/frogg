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

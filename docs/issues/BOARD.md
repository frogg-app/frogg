# Rust client issue board

| ID     | Title                                           | Status           | Commits                     | Verification                                                                                                                                                                                |
| ------ | ----------------------------------------------- | ---------------- | --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| FX-001 | Thread scroll lock when scrolled off the bottom | fixed-unverified | see `git log --grep FX-001` | `cargo test -p frogg-ui` (anchor drift unit test), wasm `cargo check`, `trunk build`. Live browser probe blocked: no reachable daemon (6791 down, 9969 rejects the unpaired page with 403). |

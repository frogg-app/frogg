//! Hands the UI the brand settings it needs itself: whether plugins may be linked from a folder
//! (`plugins.developerMode` in the brand's `brand.json`) and whether the build has guest access
//! (`guestAccess.enabled`). The brand is `FROGG_BRAND_DIR`, relative to the repository, as for the
//! daemon; without it, `brands/frogg`.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=FROGG_BRAND_DIR");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let dir = std::env::var("FROGG_BRAND_DIR").unwrap_or_else(|_| "brands/frogg".into());
    let file = root.join(dir).join("brand.json");
    println!("cargo:rerun-if-changed={}", file.display());
    let text = std::fs::read_to_string(&file)
        .unwrap_or_else(|e| panic!("brand manifest {}: {e}", file.display()));
    let brand: serde_json::Value = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("brand manifest {}: {e}", file.display()));
    let plugins = &brand["plugins"];
    let allowed = plugins["enabled"] != false && plugins["developerMode"] != "forbidden";
    println!(
        "cargo:rustc-env=FROGG_UI_PLUGIN_DEVELOPER_MODE={}",
        if allowed { "allowed" } else { "forbidden" }
    );
    // Read as `env!("FROGG_UI_GUEST_ACCESS") == "enabled"`. Off unless the brand says exactly `true`.
    let guests = brand["guestAccess"]["enabled"] == true;
    println!(
        "cargo:rustc-env=FROGG_UI_GUEST_ACCESS={}",
        if guests { "enabled" } else { "disabled" }
    );
}

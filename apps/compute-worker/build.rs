//! Gives the Windows worker Frogg's icon in Explorer and Task Manager.
fn main() {
    println!("cargo:rerun-if-changed=assets");
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        embed_resource::compile_for("assets/worker.rc", ["frogg-worker"], embed_resource::NONE)
            .manifest_optional()
            .expect("icon resource");
    }
}

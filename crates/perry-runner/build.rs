//! Make the build id (`PERRY_BUILD_ID`). See `build/build_id.rs`.

include!("../../build/build_id.rs");

fn main() {
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.join("../..");
    emit_build_id(&root, &std::env::var("CARGO_PKG_VERSION").unwrap());
}

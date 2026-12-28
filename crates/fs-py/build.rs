// macOS: an extension module leaves the Python symbols undefined (`-undefined dynamic_lookup`)
// so the cdylib links without libpython also outside maturin (`cargo build --workspace`).
fn main() {
    pyo3_build_config::add_extension_module_link_args();
    // A release library leaves out local and debug symbols at the link. Cargo's own strip
    // (`strip = true`, rust-objcopy on Apple targets) packs the string table right behind the
    // 4-byte entries of the indirect symbol table; with an odd number of them it is not 8-byte
    // aligned, and macOS 27 refuses to load the library ("mis-aligned LINKEDIT string pool").
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    if env("CARGO_CFG_TARGET_VENDOR") == "apple" && env("PROFILE") == "release" {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-x");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-S");
    }
}

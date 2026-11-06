// macOS: an extension module leaves the Python symbols undefined (`-undefined dynamic_lookup`)
// so the cdylib links without libpython also outside maturin (`cargo build --workspace`).
fn main() {
    pyo3_build_config::add_extension_module_link_args();
}

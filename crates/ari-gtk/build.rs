fn main() {
    glib_build_tools::compile_resources(
        &["data"],
        "data/resources.gresource.xml",
        "ari-gtk.gresource",
    );
    engine_rev();
}

/// The engine revision `Cargo.toml` pins, short, for the Debug page.
fn engine_rev() {
    println!("cargo:rerun-if-changed=Cargo.toml");
    let manifest = std::fs::read_to_string("Cargo.toml").unwrap_or_default();
    let rev = manifest
        .lines()
        .find(|line| line.starts_with("ari-engine "))
        .and_then(|line| line.split("rev = \"").nth(1))
        .and_then(|rest| rest.get(..7))
        .unwrap_or("unknown");
    println!("cargo:rustc-env=ARI_ENGINE_REV={rev}");
}

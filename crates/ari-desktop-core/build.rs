/// The engine revision the workspace pins, short, for the Debug page and bug
/// reports.
fn main() {
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml");
    println!("cargo:rerun-if-changed={manifest}");
    let text = std::fs::read_to_string(manifest).unwrap_or_default();
    let rev = text
        .lines()
        .find(|line| line.starts_with("ari-engine "))
        .and_then(|line| line.split("rev = \"").nth(1))
        .and_then(|rest| rest.get(..7))
        .unwrap_or("unknown");
    println!("cargo:rustc-env=ARI_ENGINE_REV={rev}");
}

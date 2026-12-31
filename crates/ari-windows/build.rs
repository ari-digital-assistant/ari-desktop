//! Puts Ari's icon, name and manifest in the program, where Windows reads
//! them.

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    const ICON: &str = "../../packaging/windows/ari.ico";
    const MANIFEST: &str = "../../packaging/windows/ari.manifest";
    println!("cargo::rerun-if-changed={ICON}");
    println!("cargo::rerun-if-changed={MANIFEST}");
    winresource::WindowsResource::new()
        .set_icon(ICON)
        .set_manifest_file(MANIFEST)
        // Task Manager and the Start menu name a program by these.
        .set("FileDescription", "Ari")
        .set("ProductName", "Ari")
        .compile()
}

#[cfg(not(windows))]
fn main() {}

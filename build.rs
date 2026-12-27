//! Gives vantixdesk.exe its icon and version.
fn main() {
    println!("cargo:rerun-if-env-changed=VANTIXDESK_REPO");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("assets/icon.ico").set("ProductName", "VantixDesk").set("FileDescription", "VantixDesk remote desktop").set("LegalCopyright", "MIT licence");
    if let Err(e) = r.compile() {
        println!("cargo:warning=no icon: {e}");
    }
}

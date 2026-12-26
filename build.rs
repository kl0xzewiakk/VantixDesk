//! Gives peerdesk.exe its icon and version.
fn main() {
    println!("cargo:rerun-if-env-changed=PEERDESK_REPO");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("assets/icon.ico").set("ProductName", "PeerDesk").set("FileDescription", "PeerDesk remote desktop").set("LegalCopyright", "MIT licence");
    if let Err(e) = r.compile() {
        println!("cargo:warning=no icon: {e}");
    }
}

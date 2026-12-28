fn main() {
    println!("cargo:rerun-if-changed=assets/megariver.ico");
    println!("cargo:rerun-if-changed=assets/megariver.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("assets/megariver.ico")
        .set_manifest_file("assets/megariver.manifest")
        .set("ProductName", "MegaRiver")
        .set("FileDescription", "MegaRiver")
        .set("OriginalFilename", "megariver.exe")
        .set("LegalCopyright", "GPL-3.0-or-later");
    resource
        .compile()
        .expect("Could not add the icon and version");
}

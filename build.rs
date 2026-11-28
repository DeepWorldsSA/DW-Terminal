// Embeds the app icon in the exe: Explorer, shortcuts and the taskbar pin use it.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // The chime is not in the repository: a local assets/done.wav is embedded when present.
    println!("cargo:rerun-if-changed=assets/done.wav");
    println!("cargo::rustc-check-cfg=cfg(done_sound)");
    if std::path::Path::new("assets/done.wav").exists() {
        println!("cargo:rustc-cfg=done_sound");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "DW Terminal");
        res.set("FileDescription", "DW Terminal");
        res.compile().expect("compile Windows resources");
    }
}

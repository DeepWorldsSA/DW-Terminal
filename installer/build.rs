// Embeds the DW Terminal exe, the icon and an "asInvoker" manifest in the setup exe.
use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("..");
    // DW_TERMINAL_EXE selects another build, such as the public one.
    println!("cargo:rerun-if-env-changed=DW_TERMINAL_EXE");
    let exe = std::env::var_os("DW_TERMINAL_EXE")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/release/dw-terminal.exe"));
    let exe = exe.canonicalize().unwrap_or_else(|_| panic!("{} not found: build DW Terminal first", exe.display()));
    println!("cargo:rerun-if-changed={}", exe.display());
    println!("cargo:rustc-env=DW_TERMINAL_EXE={}", exe.display());

    // The app version comes from the main Cargo.toml.
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    println!("cargo:rerun-if-changed=../Cargo.toml");
    let version = manifest
        .lines()
        .find_map(|l| l.strip_prefix("version = \""))
        .and_then(|v| v.strip_suffix('"'))
        .expect("version in Cargo.toml");
    println!("cargo:rustc-env=DW_TERMINAL_VERSION={version}");

    println!("cargo:rerun-if-changed=../assets/icon.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../assets/icon.ico");
    res.set("ProductName", "DW Terminal Setup");
    res.set("FileDescription", "DW Terminal Setup");
    res.set("ProductVersion", version);
    // Without "asInvoker", Windows asks for admin rights for any exe named "setup".
    res.set_manifest(
        r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings><dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware></windowsSettings>
  </application>
  <dependency><dependentAssembly>
    <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
  </dependentAssembly></dependency>
</assembly>"#,
    );
    res.compile().expect("compile Windows resources");
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .set("ProductName", "Rust Proxy")
            .set("FileDescription", "Rust Proxy")
            .set("OriginalFilename", "rust-proxy.exe")
            .set("InternalName", "rust-proxy")
            .compile()
            .expect("无法编译 Windows 资源");
    }
}

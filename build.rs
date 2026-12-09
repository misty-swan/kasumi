fn main() {
    println!("cargo:rerun-if-changed=packaging/windows/kasumi.ico");

    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
            && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("packaging/windows/kasumi.ico");
            res.compile().expect("failed to compile Windows icon resource");
        }
    }
}

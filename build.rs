//! Puts the application icon into the Windows executable.

fn main() {
    println!("cargo:rerun-if-changed=assets/filer.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/filer.ico");
        if let Err(e) = res.compile() {
            // Without the Windows SDK's resource compiler the exe just has no icon.
            println!("cargo:warning=no icon in the executable: {e}");
        }
    }
}

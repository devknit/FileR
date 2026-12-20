//! Puts the application icon into the Windows executable, and has Media
//! Foundation loaded as it is used.

fn main() {
    println!("cargo:rerun-if-changed=assets/filer.ico");
    // Media Foundation (a video's frame drawn, see `video`) is loaded only
    // when a video is drawn, from System32: FileR starts where Windows has
    // none (its N editions without the Media Feature Pack, a Windows Server
    // without the feature), not drawing videos there.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for dll in ["mfplat.dll", "mfreadwrite.dll"] {
            println!("cargo:rustc-link-arg=/DELAYLOAD:{dll}");
        }
        println!("cargo:rustc-link-lib=delayimp");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/filer.ico");
        if let Err(e) = res.compile() {
            // Without the Windows SDK's resource compiler the exe just has no icon.
            println!("cargo:warning=no icon in the executable: {e}");
        }
    }
}

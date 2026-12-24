//! Gives the Windows executable its icon.
fn main() {
    println!("cargo:rerun-if-changed=assets/rhentai.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/rhentai.ico")
        .compile()
        .expect("the Windows icon could not be embedded");
}

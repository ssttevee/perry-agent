//! On Windows, put the icon and the version information into `perry-desktop.exe`.
//! Other targets need nothing here.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/icon/perry.ico");
    windows_resources();
}

#[cfg(windows)]
fn windows_resources() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../../assets/icon/perry.ico");
    // The file version comes from CARGO_PKG_VERSION. These texts show in the file properties.
    res.set("ProductName", "Perry");
    res.set("FileDescription", "Perry desktop app");
    res.set("CompanyName", "Perry");
    res.set("OriginalFilename", "perry-desktop.exe");
    res.set("LegalCopyright", "MIT OR Apache-2.0");
    res.compile().expect("cannot compile the Windows resources");
}

#[cfg(not(windows))]
fn windows_resources() {}

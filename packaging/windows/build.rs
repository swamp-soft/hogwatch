//! Shared by the desktop and console packages. All generated files stay in OUT_DIR.
use std::{env, fs, path::PathBuf};

fn main() {
    let target = env::var("TARGET").unwrap();
    if target != "x86_64-pc-windows-msvc" {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let name = env!("CARGO_PKG_NAME");
    let version = env!("CARGO_PKG_VERSION");
    let numeric = version.replace('.', ",");
    let description = env!("CARGO_PKG_DESCRIPTION");
    let rc = format!(
        r#"
1 24 "hogwatch.manifest"
1 ICON "hogwatch.ico"
1 VERSIONINFO
FILEVERSION {numeric},0
PRODUCTVERSION {numeric},0
FILEOS 0x40004
FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "hogwatch contributors\0"
            VALUE "FileDescription", "{description}\0"
            VALUE "FileVersion", "{version}\0"
            VALUE "InternalName", "{name}\0"
            VALUE "OriginalFilename", "{name}.exe\0"
            VALUE "ProductName", "hogwatch\0"
            VALUE "ProductVersion", "{version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );
    fs::write(out.join("hogwatch.rc"), rc).unwrap();
    fs::write(
        out.join("hogwatch.manifest"),
        include_bytes!("hogwatch.manifest"),
    )
    .unwrap();
    fs::write(
        out.join("hogwatch.ico"),
        include_bytes!("../../assets/hogwatch.ico"),
    )
    .unwrap();
    println!("cargo:rerun-if-changed=../assets/hogwatch.ico");
    let status = find_msvc_tools::find(&target, "rc.exe")
        .expect("Install the Windows SDK resource compiler (rc.exe)")
        .current_dir(&out)
        .args(["/nologo", "hogwatch.rc"])
        .status()
        .expect("Could not run rc.exe");
    assert!(status.success(), "Windows resource compilation failed");
    println!(
        "cargo:rustc-link-arg-bins={}",
        out.join("hogwatch.res").display()
    );
    println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
    println!("cargo:rerun-if-changed=../packaging/windows");
    println!("cargo:rerun-if-changed=Cargo.toml");
}

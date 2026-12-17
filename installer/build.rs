use std::{
    env, fs,
    path::{Path, PathBuf},
};

const ICON: &str = "../src-tauri/icons/icon.ico";

fn digest(file: &Path) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "{:x}",
        Sha256::digest(fs::read(file).expect("read embedded setup"))
    )
}

fn main() {
    println!("cargo:rerun-if-env-changed=TOKEN_USAGE_NSIS_PAYLOAD");
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed=setup.manifest");
    println!("cargo:rerun-if-changed=src/wizard.html");
    println!("cargo:rerun-if-changed=src/wizard.css");
    println!("cargo:rerun-if-changed=src/wizard.js");

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    use base64::Engine;
    let mark = "../src-tauri/icons/128x128.png";
    println!("cargo:rerun-if-changed={mark}");
    fs::write(
        out.join("mark.txt"),
        base64::engine::general_purpose::STANDARD.encode(fs::read(mark).unwrap()),
    )
    .unwrap();
    let dest = out.join("payload.bin");
    let (hash, bytes) = if let Some(path) = env::var_os("TOKEN_USAGE_NSIS_PAYLOAD") {
        let source = PathBuf::from(path)
            .canonicalize()
            .expect("missing TOKEN_USAGE_NSIS_PAYLOAD");
        println!("cargo:rerun-if-changed={}", source.display());
        let copied = fs::copy(&source, &dest).expect("copy NSIS payload");
        assert!(copied > 0, "empty NSIS payload");
        (digest(&dest), copied)
    } else {
        fs::write(&dest, []).unwrap();
        (String::new(), 0)
    };

    fs::write(
        out.join("payload.rs"),
        format!(
            "pub const HAS_PAYLOAD: bool = {};\npub const PAYLOAD_SHA256: &str = {hash:?};\npub const PAYLOAD_BYTES: u64 = {bytes};\n",
            !hash.is_empty()
        ),
    )
    .unwrap();

    let mut resource = tauri_winres::WindowsResource::new();
    resource
        .set_icon(ICON)
        .set("ProductName", "Token Usage")
        .set("FileDescription", "Token Usage Setup")
        .set("CompanyName", "shrimpdev")
        .set("LegalCopyright", "Copyright © 2026 shrimpdev")
        .set("OriginalFilename", "token-usage-setup.exe")
        .set("ProductVersion", env!("CARGO_PKG_VERSION"))
        .set("FileVersion", env!("CARGO_PKG_VERSION"));
    resource
        .set_manifest_file("setup.manifest")
        .compile()
        .expect("embed Token Usage icon, version info and asInvoker manifest");
}

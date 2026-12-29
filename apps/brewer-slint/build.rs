fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/brewer.rc");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_icon();
    }
    let config = slint_build::CompilerConfiguration::new().with_bundled_translations("lang");
    slint_build::compile_with_config("ui/app.slint", config).expect("Failed to compile Slint UI");
}

fn embed_icon() {
    use std::{path::PathBuf, process::Command};
    let kit = PathBuf::from(std::env::var_os("ProgramFiles(x86)").expect("Windows SDK"))
        .join("Windows Kits/10/bin");
    let rc = std::env::var_os("RC").map(PathBuf::from).or_else(|| {
        std::fs::read_dir(kit).ok()?.flatten().map(|e| e.path().join("x64/rc.exe"))
            .filter(|p| p.is_file()).max()
    }).unwrap_or_else(|| "rc.exe".into());
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("brewer.res");
    let status = Command::new(rc).args(["/nologo", "/fo"]).arg(&out)
        .arg("assets/brewer.rc").status().expect("Windows SDK resource compiler");
    assert!(status.success(), "Failed to embed BREWER-E icon");
    println!("cargo:rustc-link-arg-bin=BREWER-E={}", out.display());
}

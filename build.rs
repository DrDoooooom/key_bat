use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/key_bat.ico");
    println!("cargo:rerun-if-changed=resources.rc");

    let ico = Path::new("assets/key_bat.ico");
    let rc = Path::new("resources.rc");
    if !ico.exists() || !rc.exists() {
        return;
    }

    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    let res_path = Path::new(&out_dir).join("key_bat.res");

    // Try finding rc.exe from Windows Kits (standard with VS 2022 Build Tools).
    let mut rc_exe = None;
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(kits_bin) {
        let mut versions: Vec<_> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.exists())
            .collect();
        versions.sort();
        rc_exe = versions.pop();
    }

    let tool = rc_exe
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "rc.exe".to_string());

    let status = Command::new(tool)
        .args([
            "/nologo",
            "/fo",
            &res_path.to_string_lossy(),
            &rc.to_string_lossy(),
        ])
        .status();

    if let Ok(s) = status {
        if s.success() && res_path.exists() {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        } else {
            println!("cargo:warning=rc.exe failed; building without embedded icon resource");
        }
    }
}

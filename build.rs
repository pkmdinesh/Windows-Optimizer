use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_windows_kit_rc() -> Option<PathBuf> {
    if let Ok(path) = env::var("RC_EXE") {
        let p = PathBuf::from(path);
        if p.exists() {
            return Some(p);
        }
    }

    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if !kits_bin.exists() {
        return None;
    }

    let mut versions: Vec<PathBuf> = std::fs::read_dir(kits_bin)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    versions.reverse();

    let arch = if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86") {
        "x86"
    } else {
        "x64"
    };

    for ver in versions {
        let candidate = ver.join(arch).join("rc.exe");
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=src/assets/winopt.rc");
    println!("cargo:rerun-if-changed=src/assets/winopt.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let res_path = out_dir.join("winopt.res");

    if let Some(rc_exe) = find_windows_kit_rc() {
        let status = Command::new(&rc_exe)
            .args([
                "/nologo",
                "/fo",
                res_path.to_str().unwrap(),
                "src/assets/winopt.rc",
            ])
            .status();

        if let Ok(s) = status {
            if s.success() && res_path.exists() {
                println!("cargo:rustc-link-arg={}", res_path.display());
            } else {
                println!("cargo:warning=rc.exe failed to compile winopt.rc");
            }
        }
    } else {
        println!("cargo:warning=Windows SDK rc.exe not found; skipping icon embedding");
    }
}

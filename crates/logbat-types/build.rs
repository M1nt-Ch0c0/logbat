use std::env;
use std::process::Command;

fn main() {
    let target = env::var("TARGET").unwrap_or_default();
    let opt = env::var("OPT_LEVEL").unwrap_or_default();
    let rustflags = env::var("RUSTFLAGS").unwrap_or_default();
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let version = Command::new(&rustc)
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=LOGBAT_TARGET={target}");
    println!("cargo:rustc-env=LOGBAT_OPT_LEVEL={opt}");
    println!("cargo:rustc-env=LOGBAT_RUSTC={version}");
    println!("cargo:rustc-env=LOGBAT_RUSTFLAGS={rustflags}");
    println!("cargo:rerun-if-env-changed=RUSTFLAGS");
    println!("cargo:rerun-if-changed=build.rs");
}

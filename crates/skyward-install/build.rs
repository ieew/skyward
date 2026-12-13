use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/cow_wait.c");
    if env::var("TARGET").unwrap() != "aarch64-linux-android" {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("libcow_wait.so");
    let cc = env::var_os("CARGO_NDK_SYSROOT_PATH")
        .map(|path| PathBuf::from(path).join("../bin/aarch64-linux-android30-clang"))
        .unwrap_or_else(|| "aarch64-linux-android30-clang".into());
    let status = Command::new(cc)
        .args(["-shared", "-fPIC", "-O2", "-Wall", "-Werror", "-Wl,-z,defs,-z,max-page-size=16384", "src/cow_wait.c", "-o"])
        .arg(out).status().expect("compile the Android COW node waiter");
    assert!(status.success());
}

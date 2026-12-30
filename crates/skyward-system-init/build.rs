use std::env;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // rustc passes both -static and -no-pie. NDK Clang ignores -no-pie
    // for static executables, so limit this exception to this link step.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android")
        && env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default().split(',').any(|feature| feature == "crt-static")
    {
        println!("cargo::rustc-link-arg-bin=system-init=-Wno-unused-command-line-argument");
    }
}

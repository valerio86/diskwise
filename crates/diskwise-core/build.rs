//! Builds the helper that talks to Apple's on-device model
//! (`apple/explain.swift`) so it can be embedded in diskwise.
//!
//! Only on Apple silicon Macs, and only if `swiftc` and an SDK with
//! FoundationModels (macOS 26) are present. Otherwise an empty file is
//! embedded and diskwise reports the back end as unavailable; the build
//! never fails because of it.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=apple/explain.swift");
    println!("cargo:rerun-if-env-changed=DISKWISE_NO_APPLE_HELPER");
    println!("cargo:rerun-if-env-changed=DISKWISE_REQUIRE_APPLE_HELPER");
    // A different toolchain or SDK may now be able to build it.
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=SDKROOT");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("diskwise-explain-apple");
    let _ = std::fs::remove_file(&out);

    let target = std::env::var("TARGET").unwrap_or_default();
    let wanted =
        target == "aarch64-apple-darwin" && std::env::var_os("DISKWISE_NO_APPLE_HELPER").is_none();
    let built = wanted
        && Command::new("xcrun")
            .args([
                "swiftc",
                "-O",
                "-target",
                "arm64-apple-macos26",
                "apple/explain.swift",
                "-o",
            ])
            .arg(&out)
            .status()
            .is_ok_and(|s| s.success());
    if wanted && !built && std::env::var_os("DISKWISE_REQUIRE_APPLE_HELPER").is_some() {
        // Release builds: never ship an Apple silicon binary without it.
        panic!(
            "DISKWISE_REQUIRE_APPLE_HELPER is set, but the Apple on-device model helper didn't build"
        );
    }
    if wanted && !built {
        println!(
            "cargo:warning=couldn't build the Apple on-device model helper (needs swiftc and the macOS 26 SDK); explanations with Apple's model will be unavailable. After installing them, run `cargo clean -p diskwise-core` and build again"
        );
    }
    if !built {
        std::fs::write(&out, b"").unwrap();
    }
}

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=native/hyperdive_macos_driver.m");
    println!("cargo:rerun-if-changed=native/hyperdive_metal.m");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let obj_driver = out_dir.join("hyperdive_macos_driver.o");
    let obj_metal = out_dir.join("hyperdive_metal.o");
    let lib_path = out_dir.join("libhyperdive_macos_driver.a");

    for (src, obj) in [
        ("native/hyperdive_macos_driver.m", &obj_driver),
        ("native/hyperdive_metal.m", &obj_metal),
    ] {
        let clang_status = Command::new("clang")
            .args([
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror=implicit-function-declaration",
                "-Werror=unguarded-availability-new",
                "-fobjc-arc",
                "-fmodules",
                "-mmacosx-version-min=13.0",
                "-c",
                src,
                "-o",
            ])
            .arg(obj)
            .status()
            .expect("failed to execute clang");
        assert!(clang_status.success(), "clang failed to compile {src}");
    }

    let ar_status = Command::new("ar")
        .args(["rcs"])
        .arg(&lib_path)
        .arg(&obj_driver)
        .arg(&obj_metal)
        .status()
        .expect("failed to execute ar");
    assert!(
        ar_status.success(),
        "ar failed to archive libhyperdive_macos_driver.a"
    );

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=hyperdive_macos_driver");

    // OS-INVARIANT: link strictly public desktop visual/Metal/AX/HID frameworks; zero audio or private APIs.
    for framework in [
        "ScreenCaptureKit",
        "Metal",
        "CoreVideo",
        "CoreImage",
        "IOSurface",
        "Vision",
        "CoreGraphics",
        "ApplicationServices",
        "AppKit",
        "Carbon",
        "CoreMedia",
        "ImageIO",
        "Foundation",
        "UniformTypeIdentifiers",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}

use std::{env, path::PathBuf};

fn main() {
    let build_date = env::var("WALLVISION_BUILD_DATE").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=WALLVISION_BUILD_DATE={build_date}");
    println!("cargo:rerun-if-env-changed=WALLVISION_BUILD_DATE");

    // The native renderer uses FFmpeg's public C ABI. Generate bindings for
    // the actual target headers so AVFrame/AVDRMFrameDescriptor layouts match
    // armhf, arm64 and the native test host.
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_NATIVE_PIPELINE");
    println!("cargo:rerun-if-env-changed=TARGET");
    println!("cargo:rerun-if-env-changed=BINDGEN_EXTRA_CLANG_ARGS");
    println!("cargo:rerun-if-changed=src/native/wrapper.h");

    if env::var_os("CARGO_FEATURE_NATIVE_PIPELINE").is_none() {
        return;
    }

    let target = env::var("TARGET").unwrap_or_default();
    let mut builder = bindgen::Builder::default()
        .header("src/native/wrapper.h")
        .allowlist_type("AV.*")
        .allowlist_type("cec_.*")
        .allowlist_function("av.*")
        .allowlist_var("AV.*")
        .allowlist_var("CEC_.*")
        .layout_tests(false)
        .generate_comments(false)
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()));

    match target.as_str() {
        "armv7-unknown-linux-gnueabihf" => {
            builder = builder.clang_arg("--target=arm-linux-gnueabihf");
        }
        "aarch64-unknown-linux-gnu" => {
            builder = builder.clang_arg("--target=aarch64-linux-gnu");
        }
        _ => {}
    }

    if let Ok(extra) = env::var("BINDGEN_EXTRA_CLANG_ARGS") {
        builder = builder.clang_args(extra.split_whitespace());
    }

    let bindings = builder
        .generate()
        .expect("failed to generate bindings from the target FFmpeg headers");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    bindings
        .write_to_file(out.join("bindings.rs"))
        .expect("failed to write generated FFmpeg bindings");

    println!("cargo:rustc-link-lib=avcodec");
    println!("cargo:rustc-link-lib=avformat");
    println!("cargo:rustc-link-lib=avutil");
}

//! Builds the portable LHDC V5 decoder (Apache-2.0,
//! https://github.com/WillyBilly06/LHDC-V5-Decoder) from the git submodule
//! extern/lhdcv5-dec: its decoder/ sources with LHDC_HOST_BUILD and a small
//! shim that owns the decoder handle and workspace. Its ESP-IDF A2DP
//! integration and test programs are not built.

use std::env;
use std::path::{Path, PathBuf};

const SOURCES: &[&str] = &[
    "lhdc_bit_reader.c",
    "lhdc_dec.c",
    "lhdc_diag_config.c",
    "lhdc_entropy_dec.c",
    "lhdc_imdct.c",
    "lhdc_sns_synth.c",
    "lhdc_tables.c",
];

fn main() {
    // Type checks for another system: no C (extern-version)
    if extern_version::check_only() {
        return;
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let dir = dir_from_env("LHDCV5_DEC_DIR", &manifest, "../../../extern/lhdcv5-dec");
    assert!(
        dir.join("decoder/lhdc_dec.c").exists(),
        "LHDC V5 decoder not found at {} (git submodule update --init extern/lhdcv5-dec)",
        dir.display()
    );
    extern_version::check(&manifest, "lhdcv5-dec", &dir);

    let decoder = dir.join("decoder");
    let shim = manifest.join("csrc");
    let mut build = cc::Build::new();
    build.files(SOURCES.iter().map(|f| decoder.join(f)));
    build.file(shim.join("shim.c"));
    build.include(&decoder).include(&shim);
    build.define("LHDC_HOST_BUILD", None);
    build.warnings(false).cargo_warnings(false).opt_level(2);
    // The host build's diagnostics printf to stdout, which the sink child's
    // IPC pipe owns: every printf in the decoder goes to a silent stub.
    let silence = shim.join("silence.h");
    if build.get_compiler().is_like_msvc() {
        let compat = shim.join("msvc_compat.h");
        build
            .flag("/W1")
            .flag("/std:c11")
            .flag("/utf-8")
            .flag(format!("/FI{}", compat.display()))
            .flag(format!("/FI{}", silence.display()))
            .define("_CRT_SECURE_NO_WARNINGS", None)
            .define("_USE_MATH_DEFINES", None);
    } else {
        build.flag("-w").flag("-std=c11").flag("-include").flag(silence).define("_USE_MATH_DEFINES", None);
    }
    build.compile("lhdcv5_dec");

    println!("cargo:rerun-if-env-changed=LHDCV5_DEC_DIR");
    rerun(&decoder);
    rerun(&shim);
    println!("cargo:include={}", decoder.display());
}

/// The directory in `var`, or `default` relative to the manifest
fn dir_from_env(var: &str, manifest: &Path, default: &str) -> PathBuf {
    let dir = env::var_os(var).map(PathBuf::from).unwrap_or_else(|| manifest.join(default));
    // std::path::absolute, not canonicalize: MSVC does not take \\?\ paths
    std::path::absolute(&dir).unwrap()
}

fn rerun(dir: &Path) {
    println!("cargo:rerun-if-changed={}", dir.display());
}

//! Builds the vendored upstream firmware for the host as a shared library.
//!
//! `src/main.cpp` is patched in `OUT_DIR` (the vendored copy is never edited): `main()` becomes
//! `oracle_main()`, which runs the boot code on its first call and one iteration of the control
//! loop on every later call. Its locals become `static` so they survive between calls. Every
//! `Oracle` loads its own copy of the library, so each has fresh firmware globals.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let fw = manifest.join("../../third_party/pikocore-fw");
    let shim = manifest.join("shim");
    let defines_file = manifest.join("firmware_defines.txt");
    println!("cargo::rustc-check-cfg=cfg(oracle)");
    println!("cargo::rerun-if-changed={}", fw.display());
    println!("cargo::rerun-if-changed={}", shim.display());
    println!("cargo::rerun-if-changed={}", defines_file.display());

    if env::var("CARGO_CFG_TARGET_FAMILY").as_deref() != Ok("unix") {
        // The oracle is a Linux/macOS test tool; elsewhere the crate is empty.
        return;
    }
    println!("cargo::rustc-cfg=oracle");

    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let defines = read_defines(&defines_file, &fw.join("target_compile_definitions.cmake"));

    let main_cpp = fs::read_to_string(fw.join("src/main.cpp")).expect("read main.cpp");
    let patched_main = out.join("main_oracle.cpp");
    fs::write(&patched_main, patch_main(&main_cpp)).expect("write patched main.cpp");

    let bank_cpp = fs::read_to_string(fw.join("src/PikoAudioBank.cpp")).expect("read bank");
    let dmb = "__asm volatile(\"dmb\" ::: \"memory\");";
    assert!(
        bank_cpp.contains(dmb),
        "PikoAudioBank.cpp: memory barrier not found"
    );
    let patched_bank = out.join("PikoAudioBank_oracle.cpp");
    fs::write(
        &patched_bank,
        bank_cpp.replace(dmb, "__atomic_thread_fence(__ATOMIC_SEQ_CST);"),
    )
    .expect("write patched PikoAudioBank.cpp");

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .opt_level(2)
        .warnings(false)
        .extra_warnings(false)
        .cargo_metadata(false)
        .pic(true)
        .flag("-fvisibility=hidden")
        .flag("-fwrapv")
        .flag("-include")
        .flag(shim.join("oracle_prelude.h").to_str().expect("utf-8 path"))
        .include(shim.join("include"))
        .include(&shim)
        .include(fw.join("src"))
        .include(&fw);
    for (k, v) in &defines {
        build.define(k, v.as_str());
    }
    build
        .file(&patched_main)
        .file(&patched_bank)
        .file(fw.join("src/ClockSync.cpp"))
        .file(fw.join("src/PikoRuntime.cpp"))
        .file(shim.join("oracle_shim.cpp"));
    let objects = build.compile_intermediates();

    let lib = out.join(if target_is_macos() {
        "liboracle_fw.dylib"
    } else {
        "liboracle_fw.so"
    });
    let mut link = build.get_compiler().to_command();
    if target_is_macos() {
        link.arg("-dynamiclib");
    } else {
        link.arg("-shared").arg("-Wl,-Bsymbolic");
    }
    link.args(&objects).arg("-o").arg(&lib);
    let status = link.status().expect("run the C++ linker");
    assert!(status.success(), "linking the oracle library failed");
    println!("cargo::rustc-env=DIGICORE_ORACLE_LIB={}", lib.display());
}

fn target_is_macos() -> bool {
    env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
}

/// `NAME=value` lines, checked against the upstream build definitions.
fn read_defines(path: &Path, cmake: &Path) -> Vec<(String, String)> {
    let text = fs::read_to_string(path).expect("read firmware_defines.txt");
    let defines: Vec<(String, String)> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (k, v) = l.split_once('=').expect("NAME=value");
            (k.to_string(), v.to_string())
        })
        .collect();
    let cmake_text = fs::read_to_string(cmake).expect("read target_compile_definitions.cmake");
    let upstream: Vec<&str> = cmake_text
        .lines()
        .map(str::trim)
        .filter(|l| l.contains('=') && !l.starts_with('#'))
        .collect();
    assert!(
        !upstream.is_empty(),
        "no definitions in {}",
        cmake.display()
    );
    for line in upstream {
        let (k, v) = line.split_once('=').expect("NAME=value");
        assert!(
            defines.iter().any(|(dk, dv)| dk == k && dv == v),
            "firmware_defines.txt is out of step with upstream: {line}"
        );
    }
    defines
}

/// Splits `main()` into boot and loop iterations (see the module docs).
fn patch_main(src: &str) -> String {
    const MAIN: &str = "int main(void) {\n";
    const LOOP: &str = "  // control loop\n  while (1) {\n";
    const LOOP_END: &str = "    sleep_us(MAIN_LOOP_DELAY);\n  }\n}\n";
    let main_at = src.find(MAIN).expect("main() not found");
    let loop_at = src.find(LOOP).expect("control loop not found");
    let end_at = src.rfind(LOOP_END).expect("end of control loop not found");
    assert!(main_at < loop_at && loop_at < end_at);

    let mut out = String::with_capacity(src.len() + 4096);
    out.push_str(&src[..main_at]);
    out.push_str(
        "static int oracle_main(void) {\n  static bool oracle_booted = false;\n  \
         if (oracle_booted) goto oracle_loop;\n",
    );
    // Locals declared at function scope become static.
    let mut made_static = 0;
    for line in src[main_at + MAIN.len()..loop_at].split_inclusive('\n') {
        let decl = [
            "int ",
            "pwm_config ",
            "uint8_t ",
            "uint16_t ",
            "uint32_t ",
            "bool ",
            "auto ",
            "WS2812 ",
        ]
        .iter()
        .any(|t| {
            line.strip_prefix("  ")
                .is_some_and(|rest| rest.starts_with(t))
        });
        if decl {
            out.push_str("  static ");
            out.push_str(&line[2..]);
            made_static += 1;
        } else {
            out.push_str(line);
        }
    }
    assert!(
        made_static >= 25,
        "expected main()'s locals, found {made_static}"
    );
    out.push_str("  oracle_booted = true;\n  return 0;\noracle_loop:\n");
    out.push_str(&src[loop_at..end_at]);
    out.push_str("    sleep_us(MAIN_LOOP_DELAY);\n    return 0;\n  }\n}\n");
    out.push_str(&src[end_at + LOOP_END.len()..]);
    out.push_str("\n#include \"oracle_api.inc\"\n");
    out
}

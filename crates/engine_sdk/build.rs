use std::env;
use std::fs;
use std::process::Command;

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn main() {
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=src/lib.rs");
    println!("cargo:rerun-if-changed=src/full_swap.rs");
    println!("cargo:rerun-if-env-changed=ENGINE_SDK_ID_OVERRIDE");

    if let Ok(override_id) = env::var("ENGINE_SDK_ID_OVERRIDE")
        && !override_id.trim().is_empty()
    {
        println!("cargo:rustc-env=ENGINE_SDK_ID={}", override_id.trim());
        return;
    }

    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let rustc_vv = Command::new(rustc)
        .arg("-Vv")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_else(|_| "unknown-rustc".to_string());

    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let target = env::var("TARGET").unwrap_or_else(|_| "unknown-target".to_string());
    let lib_src = fs::read_to_string("src/lib.rs").unwrap_or_default();
    let swap_src = fs::read_to_string("src/full_swap.rs").unwrap_or_default();

    let mut material = String::new();
    material.push_str(&pkg_version);
    material.push('|');
    material.push_str(&target);
    material.push('|');
    material.push_str(&rustc_vv);
    material.push('|');
    material.push_str(&lib_src);
    material.push('|');
    material.push_str(&swap_src);

    let digest = fnv1a_64(material.as_bytes());
    let sdk_id = format!("engine_sdk_v{pkg_version}_{digest:016x}");
    println!("cargo:rustc-env=ENGINE_SDK_ID={sdk_id}");
}

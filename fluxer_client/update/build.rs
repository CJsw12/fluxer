//! Reads the app crate version so the updater compares against the version the release
//! scripts bump in `fluxer_client/app/Cargo.toml` (single source of truth).
use std::fs;

fn main() {
    let manifest = "../app/Cargo.toml";
    println!("cargo:rerun-if-changed={manifest}");
    let text = fs::read_to_string(manifest).expect("read ../app/Cargo.toml");
    let version = text
        .lines()
        .map(str::trim)
        .find_map(|line| line.strip_prefix("version = \""))
        .and_then(|rest| rest.split('"').next())
        .expect("version in ../app/Cargo.toml");
    println!("cargo:rustc-env=FLUXER_APP_VERSION={version}");
}

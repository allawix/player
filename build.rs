//! Windows: puts the player's manifest in the program, with the Microsoft linker's own flags.

fn main() {
    println!("cargo:rerun-if-changed=resources/player.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/player.manifest");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
    }
}

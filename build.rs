//! Windows: links the player with the Microsoft linker's own flags.

fn main() {
    println!("cargo:rerun-if-changed=resources/player.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        // The player's manifest.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/player.manifest");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
        // libmpv loads on first use rather than at start, so the player can unpack it first.
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:libmpv-2.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}

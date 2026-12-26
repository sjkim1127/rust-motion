fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // `clap`'s derived `Commands::augment_subcommands` uses ~800 KB of stack in
    // debug builds on ARM64 and exceeds Windows' 1 MB default main-thread stack
    // on x86_64 MSVC. Match the 8 MB default stack on Linux and macOS.
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_env == "msvc" {
            println!("cargo:rustc-link-arg-bin=rust-motion=/STACK:8388608");
        } else if target_env == "gnu" {
            println!("cargo:rustc-link-arg-bin=rust-motion=-Wl,--stack,8388608");
        }
    }
}

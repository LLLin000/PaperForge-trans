fn main() {
    // Rune's frame build is deep in debug; Windows gives the main thread 1 MiB by default.
    #[cfg(target_os = "windows")]
    println!("cargo:rustc-link-arg=/STACK:8388608");
}

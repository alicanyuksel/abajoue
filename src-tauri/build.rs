fn main() {
    // The Secure Enclave bridge: a Swift package, built here and linked as a
    // static library. A build script runs on the host, so the target is read
    // from the environment, not from `cfg`.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        swift_rs::SwiftLinker::new("13.0")
            .with_package("AbajoueEnclave", "swift")
            .link();
        // The bridge needs the Swift runtime and CryptoKit, which ship with
        // macOS: the app, and the test binaries, look for them there.
        println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    }
    tauri_build::build()
}

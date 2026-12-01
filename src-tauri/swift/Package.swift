// swift-tools-version:5.9
//
// The bridge to the Secure Enclave, built by `build.rs` (through swift-rs) and
// linked into the app as a static library. Two C functions, see
// Sources/AbajoueEnclave/Enclave.swift; the Rust side is `src/enclave.rs`.

import PackageDescription

let package = Package(
    name: "AbajoueEnclave",
    platforms: [.macOS(.v13)],
    products: [
        .library(name: "AbajoueEnclave", type: .static, targets: ["AbajoueEnclave"]),
    ],
    targets: [
        .target(name: "AbajoueEnclave"),
    ]
)

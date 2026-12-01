// swift-tools-version: 6.2
// The app's on-device dictation: NVIDIA's Parakeet TDT 0.6B v3 as Core ML,
// run by FluidAudio (Apache-2.0). A local package so FluidAudio comes in
// with no traits: speech to text only, without its TTS, diarizer and the
// prebuilt NeMo text-normalization library (a second Rust runtime beside
// the engine's). The model is the app's own bundled copy (`cargo xtask app
// model`); nothing here downloads one.

import PackageDescription

let package = Package(
    name: "RlordDictation",
    platforms: [.iOS("26.0")],
    products: [
        .library(name: "RlordDictation", targets: ["RlordDictation"])
    ],
    dependencies: [
        .package(url: "https://github.com/FluidInference/FluidAudio.git", exact: "0.18.4", traits: [])
    ],
    targets: [
        .target(
            name: "RlordDictation",
            dependencies: [.product(name: "FluidAudio", package: "FluidAudio")]
        )
    ]
)

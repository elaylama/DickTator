// swift-tools-version: 5.10

import Foundation
import PackageDescription

let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let package = Package(
  name: "DickTator",
  platforms: [.macOS(.v14)],
  targets: [
    .systemLibrary(name: "CTinyASR"),
    .target(name: "AudioFIFO"),
    .target(
      name: "Core", dependencies: ["CTinyASR"],
      linkerSettings: [
        .unsafeFlags(["-L", root.appendingPathComponent("Vendor/lib").path]),
        .linkedLibrary("dicktator_core"),
      ]),
    .executableTarget(name: "DickTator", dependencies: ["Core", "AudioFIFO", "CTinyASR"]),
    .executableTarget(name: "Measure", dependencies: ["Core"]),
    .testTarget(name: "CoreTests", dependencies: ["Core", "AudioFIFO"]),
    .testTarget(name: "DickTatorTests", dependencies: ["DickTator", "Core"]),
  ]
)

import CryptoKit
import XCTest

@testable import DickTator

final class UpdateTests: XCTestCase {
  private let bytes = Data("Synthetic installer".utf8)
  private var digest: String {
    "sha256:" + SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
  }

  private func release(
    _ tag: String = "v0.3", current: String = "0.2", draft: Bool = false,
    prerelease: Bool = false, change: (inout [String: Any]) -> Void = { _ in },
    count: Int = 1
  ) throws -> GitHubUpdate? {
    var asset: [String: Any] = [
      "name": "DickTator.dmg", "size": bytes.count, "state": "uploaded", "digest": digest,
      "browser_download_url":
        "https://github.com/elaylama/DickTator/releases/download/\(tag)/DickTator.dmg",
    ]
    change(&asset)
    let json: [String: Any] = [
      "tag_name": tag, "draft": draft, "prerelease": prerelease,
      "assets": Array(repeating: asset, count: count),
    ]
    return try GitHubUpdate.available(
      in: JSONSerialization.data(withJSONObject: json), current: current)
  }

  func testStableReleaseAndVersionOrder() throws {
    XCTAssertEqual(try release()?.version, "0.3")
    XCTAssertEqual(try release("v0.10", current: "0.9")?.version, "0.10")
    XCTAssertNotNil(try release("v0.3.1", current: "0.3"))
    XCTAssertNil(try release("v0.3", current: "0.3.0"))
    XCTAssertNil(try release("v0.3.0", current: "0.3"))
    XCTAssertNil(try release("v0.9", current: "0.10"))
    XCTAssertNil(try release("v0.9.9", current: "1.0"))
  }

  func testPreviewCanMoveToStableWithoutAcceptingRemotePreviewTags() throws {
    let version = "0.4.0-preview.1"
    XCTAssertNotNil(try release("v0.4", current: version))
    XCTAssertNotNil(try release("v0.4.0", current: version))
    XCTAssertNotNil(try release("v0.4.1", current: version))
    XCTAssertNil(try release("v0.3.9", current: version))
    XCTAssertThrowsError(try release("v0.4.0-preview.2", current: version))
    XCTAssertThrowsError(try release("v0.4.0", current: "0.4.0-preview.0"))
    XCTAssertThrowsError(try release("v0.4.0", current: version + "-preview.3"))
  }

  func testStudioDoesNotOfferDictationOnlyReleases() throws {
    XCTAssertNotNil(try release("v0.4", current: "0.3"))
    for studio in ["0.5.0-preview.1", "0.5.0-preview.2"] {
      for tag in ["v0.4", "v0.4.0", "v0.4.99"] {
        XCTAssertNil(try release(tag, current: studio))
      }
      XCTAssertNotNil(try release("v0.5", current: studio))
      XCTAssertNotNil(try release("v0.5.1", current: studio))
      XCTAssertThrowsError(try release("v0.5.0-preview.2", current: studio, prerelease: true))
    }
  }

  func testRejectsUnstableAndInvalidReleases() {
    XCTAssertThrowsError(try release(draft: true))
    XCTAssertThrowsError(try release(prerelease: true))
    XCTAssertThrowsError(try release(current: ""))
    XCTAssertThrowsError(try GitHubUpdate.available(in: Data(), current: "0.3"))
    for tag in [
      "v2", "0.4", "v.3", "v0..4", "v0.4-beta", "v0.4/extra", "v0.04", "v0.-1", "v0.4.0.1",
    ] {
      XCTAssertThrowsError(try release(tag), tag)
    }
  }

  func testRejectsMissingAmbiguousOrUnverifiedImages() {
    XCTAssertThrowsError(try release(count: 0))
    XCTAssertThrowsError(try release(count: 2))
    XCTAssertThrowsError(try release(change: { $0["state"] = "starter" }))
    XCTAssertThrowsError(try release(change: { $0["name"] = "Other.dmg" }))
    XCTAssertThrowsError(try release(change: { $0["digest"] = nil }))
    XCTAssertThrowsError(
      try release(change: { $0["digest"] = "sha256:" + String(repeating: "z", count: 64) }))
    XCTAssertThrowsError(try release(change: { $0["size"] = 0 }))
    XCTAssertThrowsError(try release(change: { $0["size"] = 134_217_729 }))
    XCTAssertThrowsError(
      try release(change: { $0["browser_download_url"] = "https://example.org/DickTator.dmg" }))
  }

  func testRedirectPolicy() throws {
    let check = GitHubTransfer.Request.check(current: "0.2")
    let asset = GitHubTransfer.Request.download(
      try XCTUnwrap(release()), folder: .temporaryDirectory)
    XCTAssertTrue(check.allows(GitHubUpdate.latest))
    XCTAssertTrue(asset.allows(asset.url))
    let cdn = try XCTUnwrap(URL(string: "https://release-assets.githubusercontent.com/download"))
    XCTAssertTrue(asset.allows(cdn))
    XCTAssertFalse(check.allows(cdn))
    for url in [
      "http://release-assets.githubusercontent.com/download",
      "https://objects.githubusercontent.com.example.org/download",
      "https://objects.githubusercontent.com:8443/download", "https://github.com/other/download",
      "file:///example.dmg",
    ] {
      XCTAssertFalse(asset.allows(try XCTUnwrap(URL(string: url))))
    }
  }

  func testSaveNeverOverwritesAndDetectsSubstitution() throws {
    let update = try XCTUnwrap(release())
    let folder = URL.temporaryDirectory.appending(path: UUID().uuidString)
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: folder) }
    let file = folder.appending(path: "download")
    try bytes.write(to: file)
    let first = try update.save(file, to: folder)
    try update.verify(first)
    try bytes.write(to: file)
    let second = try update.save(file, to: folder)
    XCTAssertNotEqual(first, second)
    try Data(repeating: 0, count: bytes.count).write(to: second)
    XCTAssertThrowsError(try update.verify(second))
    XCTAssertThrowsError(try update.save(second, to: folder))
    try Data().write(to: second)
    XCTAssertThrowsError(try update.verify(second))
    try FileManager.default.createSymbolicLink(at: file, withDestinationURL: first)
    XCTAssertThrowsError(try update.verify(file))
    XCTAssertEqual(try Data(contentsOf: first), bytes)
  }

  func testProtectsPendingDictation() {
    for phase in [PulseStatus.listening, .processing, .manual, .verify] {
      XCTAssertTrue(phase.holdsDictation)
    }
    XCTAssertFalse(PulseStatus.ready.holdsDictation)
  }
}

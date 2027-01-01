import XCTest

@testable import Core

final class RecognitionTests: XCTestCase {
  // Event formatting and boundary cases are tested in Shared/src/lib.rs.
  func testSessionRetainsModelAndHandlesEmptyInput() throws {
    let path = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
      .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent(".build/Models")
    for language in Language.allCases {
      let session = try TinyASREngine(directory: path).makeSession(language: language, prime: false)
      XCTAssertNil(try session.push([]))
      XCTAssertEqual(try session.finish(), "")
      XCTAssertThrowsError(try session.push([]))
      XCTAssertThrowsError(try session.finish())
    }
  }

  func testAutomaticDetectionIsLazyAndSilentWithoutSpeech() throws {
    let source = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
      .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent(".build/Models")
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: directory) }
    for name in ["en-ru-uk.tzf", "silero_vad.onnx"] {
      try FileManager.default.createSymbolicLink(
        at: directory.appendingPathComponent(name), withDestinationURL: source.appendingPathComponent(name))
    }
    let engine = try TinyASREngine(directory: directory)
    XCTAssertThrowsError(try engine.makeSession(language: .automatic))
    for language in Language.explicit {
      XCTAssertEqual(try engine.makeSession(language: language).finish(), "")
    }
    let lid = directory.appendingPathComponent("tinylid.bin")
    try Data([0, 1, 2]).write(to: lid)
    XCTAssertThrowsError(try engine.makeSession(language: .automatic))
    try FileManager.default.removeItem(at: lid)
    try FileManager.default.copyItem(at: source.appendingPathComponent("tinylid.bin"), to: lid)
    let session = try engine.makeSession(language: .automatic)
    XCTAssertNil(session.detectedLanguage)
    _ = try session.push(Array(repeating: 0, count: 32_000))
    XCTAssertEqual(try session.finish(), "")
    XCTAssertNil(session.detectedLanguage)
  }

  func testDisabledOrDamagedModel() throws {
    let path = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: path, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: path) }
    XCTAssertThrowsError(try TinyASREngine(directory: path))
    try Data([0, 1, 2]).write(to: path.appendingPathComponent("en-ru-uk.tzf"))
    XCTAssertThrowsError(try TinyASREngine(directory: path))
  }
  func testRealEngineSilence() throws {
    let path = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
      .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent(
        ".build/Models")
    let model = try TinyASREngine(directory: path)
    try model.warmUp()
    for _ in 0..<10 {
      let session = try model.makeSession()
      _ = try session.push(Array(repeating: 0, count: 32000))
      XCTAssertEqual(try session.finish(), "")
      XCTAssertThrowsError(try session.finish())
      XCTAssertThrowsError(try session.push([0]))
    }
  }
}

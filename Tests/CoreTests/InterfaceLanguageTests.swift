import XCTest
@testable import Core

final class InterfaceLanguageTests: XCTestCase {
  func testFirstSupportedLanguageWinsIndependentlyOfRegion() {
    XCTAssertEqual(InterfaceLanguage.preferred(in: ["ru-GB", "en-US"]), .russian)
    XCTAssertEqual(InterfaceLanguage.preferred(in: ["en_RU", "ru"]), .english)
    XCTAssertEqual(InterfaceLanguage.preferred(in: ["de-DE", "RU", "en"]), .russian)
    XCTAssertEqual(InterfaceLanguage.preferred(in: ["rus", "fr"]), .english)
    XCTAssertEqual(InterfaceLanguage.preferred(in: []), .english)
  }

  func testOnlyTheSelectedMessageIsEvaluated() {
    var calls = [String]()
    func record(_ value: String) -> String { calls.append(value); return value }
    let result = tr(record("Русский"), record("English"))
    XCTAssertEqual(calls, [result])
    XCTAssertEqual(result, InterfaceLanguage.current == .russian ? "Русский" : "English")
  }
}

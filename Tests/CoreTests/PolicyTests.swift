import XCTest

@testable import Core

final class PolicyTests: XCTestCase {
  func testQuickTapAndLateEvents() throws {
    var state = DictationState()
    XCTAssertNil(state.begin(at: 0))
    state.ready()
    let old = try XCTUnwrap(state.begin(at: 0))
    state.release(at: 0.05)
    XCTAssertEqual(state.phase, .cancelled)
    state.ready()
    let current = try XCTUnwrap(state.begin(at: 1))
    state.started(old)
    XCTAssertEqual(state.phase, .starting)
    XCTAssertFalse(state.claim(old, hasText: true))
    state.started(current)
    XCTAssertEqual(state.phase, .listening)
    state.release(at: 800)
    XCTAssertNil(state.begin(at: 801))
    XCTAssertTrue(state.claim(current, hasText: true))
    XCTAssertFalse(state.claim(current, hasText: true))
    state.complete(current, manual: true)
    XCTAssertEqual(state.phase, .manual)
    XCTAssertNotNil(state.begin(at: 802))
  }
  func testCancelAndFailure() throws {
    var s = DictationState()
    for i in 0..<500 {
      s.ready()
      let id = try XCTUnwrap(s.begin(at: 0))
      s.started(id)
      s.release(at: 2)
      if i % 3 == 0 {
        s.cancel()
      } else if i % 3 == 1 {
        s.fail()
      } else {
        XCTAssertFalse(s.claim(id, hasText: false))
      }
      XCTAssertFalse(s.claim(id, hasText: true))
    }
  }
  func testOption() {
    var g = KeyGesture()
    XCTAssertEqual(g.change([58], shortcut: .rightOption), .none)
    XCTAssertEqual(g.change([], shortcut: .rightOption), .none)
    XCTAssertEqual(g.change([61], shortcut: .rightOption), .start)
    XCTAssertEqual(g.change([61], shortcut: .rightOption), .none)
    XCTAssertEqual(g.interrupt(), .cancel)
    XCTAssertEqual(g.change([61], shortcut: .rightOption), .none)
    XCTAssertEqual(g.change([], shortcut: .rightOption), .none)
    XCTAssertEqual(g.change([61], shortcut: .rightOption), .start)
    XCTAssertEqual(g.change([61, 55], shortcut: .rightOption), .cancel)
    XCTAssertEqual(g.change([61], shortcut: .rightOption), .none)
    XCTAssertEqual(g.change([], shortcut: .rightOption), .none)
    XCTAssertEqual(g.change([59], shortcut: .controlOption), .none)
    XCTAssertEqual(g.change([59, 61], shortcut: .controlOption), .start)
    XCTAssertEqual(g.change([59], shortcut: .controlOption), .finish)
  }
  func testSafeDestination() {
    for i in 0...6 {
      XCTAssertEqual(
        InsertionPolicy.allowed(
          sameProcess: i != 0, sameWindow: i != 1,
          sameField: i != 2, sameSelection: i != 3, secure: i == 4, changed: i == 5), i == 6)
    }
    XCTAssertFalse(InsertionPolicy.restore(owned: 8, current: 9))
    XCTAssertTrue(InsertionPolicy.restore(owned: 9, current: 9))
    XCTAssertEqual(InsertionPolicy.safeText("a\r\nb\tc\u{1b}d\u{2028}e\u{0}"), "a b c d e")
  }
  func testLanguages() {
    XCTAssertEqual(Language.explicit.map(\.rawValue), ["ru", "en"])
    XCTAssertEqual(Language.allCases.map(\.rawValue), ["auto", "ru", "en"])
    XCTAssertEqual(Language.automatic.shortName, tr("Авто", "Auto"))
    XCTAssertNil(Language(rawValue: "de"))
  }

  func testConfirmationAfterFocusNotificationRequiresBothSignals() {
    let replaced = NSRange(location: 5, length: 4)
    let after = NSRange(location: 8, length: 0)
    func confirms(_ caret: NSRange?, _ length: Int?, changed: Bool = true) -> Bool {
      InsertionPolicy.confirms(
        selection: replaced, originalLength: 10, insertedLength: "А🌍".utf16.count, caret: caret,
        currentLength: length, focusNotification: changed)
    }
    XCTAssertTrue(confirms(after, 9))
    XCTAssertFalse(confirms(nil, 9))
    XCTAssertFalse(confirms(after, nil))
    XCTAssertFalse(confirms(after, 10))
    XCTAssertFalse(confirms(replaced, 9))
    XCTAssertFalse(confirms(NSRange(location: 8, length: 1), 9))
    XCTAssertTrue(confirms(nil, 9, changed: false))
    XCTAssertTrue(confirms(after, nil, changed: false))
    XCTAssertFalse(confirms(replaced, 9, changed: false))
    XCTAssertFalse(confirms(after, 11, changed: false))
    XCTAssertFalse(
      InsertionPolicy.allowed(
        sameProcess: true, sameWindow: true, sameField: true, sameSelection: true,
        secure: false, changed: true))
  }

  func testAmbiguousOrInvalidMetadataCannotConfirmPaste() {
    let equalReplacement = NSRange(location: 2, length: 3)
    for changed in [false, true] {
      XCTAssertEqual(
        InsertionPolicy.confirms(
          selection: equalReplacement, originalLength: 7, insertedLength: 3,
          caret: NSRange(location: 5, length: 0), currentLength: 7, focusNotification: changed),
        !changed)
      XCTAssertFalse(
        InsertionPolicy.confirms(
          selection: equalReplacement, originalLength: 7, insertedLength: 3, caret: nil,
          currentLength: 7, focusNotification: changed))
      for invalid in [
        NSRange(location: Int.max - 1, length: 0), NSRange(location: 4, length: 6),
        NSRange(location: NSNotFound, length: 0), NSRange(location: 0, length: -1),
      ] {
        XCTAssertFalse(
          InsertionPolicy.confirms(
            selection: invalid, originalLength: 7, insertedLength: 3, caret: nil,
            currentLength: 10, focusNotification: changed))
      }
    }
  }
}

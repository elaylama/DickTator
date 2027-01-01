import AppKit
import Core
import XCTest

@testable import DickTator

final class GestureTests: XCTestCase {
  func testHeldModifiersBlockClipboardFallback() {
    XCTAssertTrue(TextInsertionService.allowsPaste([]))
    XCTAssertTrue(TextInsertionService.allowsPaste(.maskAlphaShift))
    for flag in [CGEventFlags.maskAlternate, .maskControl, .maskShift, .maskCommand] {
      XCTAssertFalse(TextInsertionService.allowsPaste(flag))
    }
  }

  func testModifierSides() {
    for (flag, bits, key) in [
      (NSEvent.ModifierFlags.option, UInt(0x20), UInt16(58)), (.option, 0x40, 61),
      (.control, 1, 59), (.control, 0x2000, 62),
      (.command, 8, 55), (.command, 16, 54),
      (.shift, 2, 56), (.shift, 4, 60),
    ] {
      let flags = flag.union(NSEvent.ModifierFlags(rawValue: bits))
      XCTAssertEqual(HotkeyManager.pressed(flags), [key])
    }
  }
}

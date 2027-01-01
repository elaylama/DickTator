import AppKit
import Core

final class TextInsertionService {
  enum Result { case inserted, manual, verify }
  private var transaction: PasteTransaction?

  static func allowsPaste(_ flags: CGEventFlags) -> Bool {
    flags.intersection([.maskAlternate, .maskControl, .maskShift, .maskCommand]).isEmpty
  }

  func insert(_ text: String, target: FocusedTarget?, completion: @escaping (Result) -> Void) {
    guard let target, target.valid(), !text.isEmpty, transaction == nil else {
      completion(.manual)
      return
    }
    switch target.insert(text) {
    case .success:
      if target.confirms(text) {
        completion(.inserted)
      } else {
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) {
          completion(target.confirms(text) ? .inserted : .verify)
        }
      }
      return
    case .uncertain:
      completion(.verify)
      return
    case .unavailable: break
    }
    // A second held shortcut can overlap the first result. Avoid even a
    // temporary clipboard write if Cmd+V cannot be sent safely.
    guard Self.allowsPaste(CGEventSource.flagsState(.combinedSessionState)), target.valid(),
      let source = CGEventSource(stateID: .privateState),
      let down = CGEvent(keyboardEventSource: source, virtualKey: 9, keyDown: true),
      let up = CGEvent(keyboardEventSource: source, virtualKey: 9, keyDown: false),
      let temporary = PasteTransaction(text)
    else {
      completion(.manual)
      return
    }
    guard target.valid(), temporary.active,
      Self.allowsPaste(CGEventSource.flagsState(.combinedSessionState))
    else {
      temporary.restore()
      completion(.manual)
      return
    }
    down.flags = .maskCommand
    up.flags = .maskCommand
    down.postToPid(target.pid)
    up.postToPid(target.pid)
    confirmPaste(temporary, check: { target.confirms(text) }, completion: completion)
  }

  /// Poll for evidence only. A second keyboard event is never sent.
  func confirmPaste(
    _ temporary: PasteTransaction, check: @escaping () -> Bool,
    completion: @escaping (Result) -> Void
  ) {
    transaction = temporary
    // Fast editors usually report the change within 25 ms. Preserve the 150 and 500 ms checks.
    scheduleCheck(temporary, delays: [0.04, 0.11, 0.35], check: check, completion: completion)
  }

  private func scheduleCheck(
    _ temporary: PasteTransaction, delays: ArraySlice<TimeInterval>, check: @escaping () -> Bool,
    completion: @escaping (Result) -> Void
  ) {
    guard let delay = delays.first else { return }
    DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self, weak temporary] in
      guard let self, let temporary, self.transaction === temporary else { return }
      let confirmed = temporary.active && check()
      guard self.transaction === temporary else { return }
      if !confirmed && temporary.active && delays.count > 1 {
        self.scheduleCheck(
          temporary, delays: delays.dropFirst(), check: check, completion: completion)
      } else {
        self.restore()
        completion(confirmed ? .inserted : .verify)
      }
    }
  }
  func restore() {
    transaction?.restore()
    transaction = nil
  }
  static func copy(_ text: String) -> Bool {
    let board = NSPasteboard.general
    board.prepareForNewContents(with: .currentHostOnly)
    return board.setString(text, forType: .string)
  }
}

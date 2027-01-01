import Foundation

public struct DictationState {
  public enum Phase: Equatable {
    case loading, ready, starting, listening, processing, inserting, manual, cancelled, failed
  }
  public private(set) var phase: Phase = .loading
  public private(set) var id = UUID()
  private var start: TimeInterval = 0

  public init() {}
  public var recording: Bool { phase == .starting || phase == .listening }
  public var busy: Bool { recording || phase == .processing || phase == .inserting }
  public mutating func ready() {
    guard !busy else { return }
    id = UUID()
    phase = .ready
  }
  public mutating func begin(at time: TimeInterval) -> UUID? {
    // The error banner can remain visible until a retry. Model readiness is checked by the caller.
    guard phase == .ready || phase == .manual || phase == .failed else { return nil }
    start = time
    id = UUID()
    phase = .starting
    return id
  }
  public mutating func started(_ token: UUID) {
    if token == id && phase == .starting { phase = .listening }
  }
  public mutating func release(at time: TimeInterval) {
    guard recording else { return }
    if time - start < 0.18 { cancel() } else { phase = .processing }
  }
  public mutating func claim(_ token: UUID, hasText: Bool) -> Bool {
    guard token == id, phase == .processing else { return false }
    phase = hasText ? .inserting : .ready
    return hasText
  }
  public mutating func complete(_ token: UUID, manual: Bool) {
    guard token == id && phase == .inserting else { return }
    phase = manual ? .manual : .ready
  }
  public mutating func cancel() {
    id = UUID()
    phase = .cancelled
  }
  public mutating func fail() {
    id = UUID()
    phase = .failed
  }
}

public enum Shortcut: String, CaseIterable {
  case rightOption, leftOption, rightControl, rightCommand, controlOption, commandShift
  public var title: String {
    switch self {
    case .rightOption: return tr("Правый ⌥", "Right ⌥")
    case .leftOption: return tr("Левый ⌥", "Left ⌥")
    case .rightControl: return tr("Правый ⌃", "Right ⌃")
    case .rightCommand: return tr("Правый ⌘", "Right ⌘")
    case .controlOption: return "⌃ + ⌥"
    case .commandShift: return "⌘ + ⇧"
    }
  }
  public var keys: Set<UInt16> {
    switch self {
    case .rightOption: return [61]
    case .leftOption: return [58]
    case .rightControl: return [62]
    case .rightCommand: return [54]
    case .controlOption: return [59, 58]
    case .commandShift: return [55, 56]
    }
  }
  public func matches(_ pressed: Set<UInt16>) -> Bool {
    switch self {
    case .controlOption:
      return pressed.count == 2 && !pressed.isDisjoint(with: [59, 62])
        && !pressed.isDisjoint(with: [58, 61])
    case .commandShift:
      return pressed.count == 2 && !pressed.isDisjoint(with: [54, 55])
        && !pressed.isDisjoint(with: [56, 60])
    default: return pressed == keys
    }
  }
}

public struct KeyGesture {
  public enum Action: Equatable { case start, finish, cancel, none }
  public private(set) var held = false
  private var blocked = false
  private var active = Set<UInt16>()
  public init() {}
  public mutating func change(_ down: Set<UInt16>, shortcut: Shortcut) -> Action {
    if held {
      if down == active { return .none }
      held = false
      blocked = !down.isEmpty
      return down.isSubset(of: active) ? .finish : .cancel
    }
    if down.isEmpty { blocked = false }
    if !blocked && shortcut.matches(down) {
      active = down
      held = true
      return .start
    }
    if !down.isEmpty && (down.count >= shortcut.keys.count) { blocked = true }
    return .none
  }
  public mutating func interrupt() -> Action {
    guard held else { return .none }
    held = false
    blocked = true
    return .cancel
  }
}

public enum InsertionPolicy {
  public static func safeText(_ source: String) -> String {
    let remove = CharacterSet.controlCharacters.union(.newlines)
    return source.components(separatedBy: remove).joined(separator: " ")
      .split(whereSeparator: \.isWhitespace).joined(separator: " ")
  }
  public static func allowed(
    sameProcess: Bool, sameWindow: Bool, sameField: Bool,
    sameSelection: Bool, secure: Bool, changed: Bool
  ) -> Bool {
    sameProcess && sameWindow && sameField && sameSelection && !secure && !changed
  }

  /// Metadata about a completed attempt can confirm success, never authorize another write.
  public static func confirms(
    selection: NSRange, originalLength: Int?, insertedLength: Int,
    caret: NSRange?, currentLength: Int?, focusNotification: Bool
  ) -> Bool {
    guard selection.location >= 0, selection.location != NSNotFound, selection.length >= 0,
      insertedLength > 0
    else { return false }
    let end = selection.location.addingReportingOverflow(insertedLength)
    guard !end.overflow, end.partialValue != NSNotFound else { return false }
    let caretMatches = caret == NSRange(location: end.partialValue, length: 0)
    if let originalLength {
      guard originalLength >= selection.location,
        originalLength - selection.location >= selection.length
      else { return false }
      if let currentLength {
        guard currentLength >= insertedLength,
          currentLength - insertedLength == originalLength - selection.length
        else { return false }
        let lengthChanged = currentLength != originalLength
        // Browsers can signal focus while applying Cmd+V to the very same textarea.
        // Require independent evidence in that case, even after rechecking field identity.
        if focusNotification { return caretMatches && lengthChanged }
        if caret == nil { return lengthChanged }
      }
    }
    return caretMatches && !focusNotification
  }

  public static func restore(owned: Int, current: Int) -> Bool { owned == current }
}

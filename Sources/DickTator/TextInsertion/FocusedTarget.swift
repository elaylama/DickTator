import AppKit
import ApplicationServices
import Carbon.HIToolbox
import Core

private func attribute(_ node: AXUIElement, _ key: String) -> CFTypeRef? {
  var value: CFTypeRef?
  guard AXUIElementCopyAttributeValue(node, key as CFString, &value) == .success else { return nil }
  return value
}
private func element(_ node: AXUIElement, _ key: String) -> AXUIElement? {
  guard let value = attribute(node, key), CFGetTypeID(value) == AXUIElementGetTypeID() else {
    return nil
  }
  return (value as! AXUIElement)
}
private func focusedField(_ app: AXUIElement, pid: pid_t) -> AXUIElement? {
  let node =
    element(app, kAXFocusedUIElementAttribute)
    ?? element(AXUIElementCreateSystemWide(), kAXFocusedUIElementAttribute)
  var owner: pid_t = -1
  guard let node, AXUIElementGetPid(node, &owner) == .success, owner == pid else { return nil }
  return node
}
private func range(_ node: AXUIElement) -> NSRange? {
  guard let value = attribute(node, kAXSelectedTextRangeAttribute),
    CFGetTypeID(value) == AXValueGetTypeID()
  else { return nil }
  var selected = CFRange()
  guard AXValueGetValue(value as! AXValue, .cfRange, &selected),
    selected.location >= 0, selected.length >= 0
  else { return nil }
  return NSRange(location: selected.location, length: selected.length)
}

/// A second press may wait for the first insertion, but never follows focus
/// to another destination. AX and AppKit both report offsets in UTF-16.
protocol DictationTarget: AnyObject {
  func invalidate()
  func next(after inserted: String?) -> DictationTarget?
  func insert(
    _ text: String, using service: TextInsertionService,
    completion: @escaping (TextInsertionService.Result) -> Void)
}

func matchesDictationSelection(_ before: NSRange?, _ current: NSRange?, after text: String?) -> Bool {
  guard let before, let current, before.location >= 0, before.location != NSNotFound,
    before.length >= 0 else { return false }
  guard let text else { return before == current }
  let end = before.location.addingReportingOverflow(text.utf16.count)
  return !end.overflow && end.partialValue != NSNotFound
    && current == NSRange(location: end.partialValue, length: 0)
}

/// An NSTextField can reuse a window's field editor for another control.
private final class LocalTarget: DictationTarget {
  private weak var editor: NSTextView?
  private weak var window: NSWindow?
  private let delegate: ObjectIdentifier?
  private let selection: NSRange
  private var observers = [NSObjectProtocol]()

  init(_ editor: NSTextView) {
    self.editor = editor
    window = editor.window
    delegate = editor.delegate.map { ObjectIdentifier($0) }
    selection = editor.selectedRange()
    guard let window else { return }
    let events: [(Notification.Name, AnyObject)] = [
      (NSWindow.didResignKeyNotification, window), (NSText.didEndEditingNotification, editor),
    ]
    for (event, sender) in events {
      observers.append(NotificationCenter.default.addObserver(
        forName: event, object: sender, queue: nil
      ) { [weak self] _ in self?.invalidate() })
    }
  }

  deinit { observers.forEach(NotificationCenter.default.removeObserver) }
  func invalidate() { editor = nil }

  private func current(after inserted: String? = nil) -> NSTextView? {
    guard let editor, let window, NSApp.isActive, NSApp.keyWindow === window,
      window.firstResponder === editor, editor.isEditable, !(editor.delegate is NSSecureTextField),
      delegate == editor.delegate.map({ ObjectIdentifier($0) }),
      matchesDictationSelection(selection, editor.selectedRange(), after: inserted)
    else { return nil }
    return editor
  }

  func next(after inserted: String?) -> DictationTarget? {
    current(after: inserted).map(LocalTarget.init)
  }

  func insert(
    _ text: String, using service: TextInsertionService,
    completion: @escaping (TextInsertionService.Result) -> Void
  ) {
    guard let editor = current() else { return completion(.manual) }
    editor.insertText(text, replacementRange: selection)
    completion(current(after: text) == nil ? .verify : .inserted)
  }
}

final class FocusedTarget: DictationTarget {
  let pid: pid_t
  private let app, window, field: AXUIElement
  let selection: NSRange?
  private let originalLength: Int?
  private var observer: AXObserver?
  private(set) var changed = false

  static func dictationTarget() -> DictationTarget? {
    if NSApp?.isActive == true, let editor = NSApp.keyWindow?.firstResponder as? NSTextView {
      guard editor.isEditable, !(editor.delegate is NSSecureTextField) else { return nil }
      return LocalTarget(editor)
    }
    return capture()
  }

  func next(after inserted: String?) -> DictationTarget? {
    guard !changed, let current = Self.capture(), !changed, current.pid == pid,
      CFEqual(current.window, window), CFEqual(current.field, field),
      matchesDictationSelection(selection, current.selection, after: inserted)
    else { return nil }
    return current
  }

  func insert(
    _ text: String, using service: TextInsertionService,
    completion: @escaping (TextInsertionService.Result) -> Void
  ) {
    service.insert(text, target: self, completion: completion)
  }

  static func capture() -> FocusedTarget? {
    guard PermissionManager.accessibility, !IsSecureEventInputEnabled(),
      let process = NSWorkspace.shared.frontmostApplication
    else { return nil }
    let pid = process.processIdentifier
    let app = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(app, 0.12)
    guard let window = element(app, kAXFocusedWindowAttribute),
      let field = focusedField(app, pid: pid)
    else { return nil }
    AXUIElementSetMessagingTimeout(field, 0.12)
    let target = FocusedTarget(pid, app, window, field)
    guard target.acceptable else { return nil }
    return target
  }

  private init(_ pid: pid_t, _ app: AXUIElement, _ window: AXUIElement, _ field: AXUIElement) {
    self.pid = pid
    self.app = app
    self.window = window
    self.field = field
    selection = range(field)
    originalLength = attribute(field, kAXNumberOfCharactersAttribute) as? Int
    var ref: AXObserver?
    let callback: AXObserverCallback = { _, _, _, context in
      if let context {
        Unmanaged<FocusedTarget>.fromOpaque(context).takeUnretainedValue().invalidate()
      }
    }
    if AXObserverCreate(pid, callback, &ref) == .success, let ref {
      observer = ref
      for key in [kAXFocusedUIElementChangedNotification, kAXFocusedWindowChangedNotification] {
        AXObserverAddNotification(
          ref, app, key as CFString, Unmanaged.passUnretained(self).toOpaque())
      }
      CFRunLoopAddSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(ref), .commonModes)
    }
  }
  deinit {
    if let observer {
      CFRunLoopRemoveSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(observer), .commonModes)
    }
  }
  func invalidate() { changed = true }

  private var acceptable: Bool {
    guard !IsSecureEventInputEnabled(), let role = attribute(field, kAXRoleAttribute) as? String,
      ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"].contains(role),
      attribute(field, kAXSubroleAttribute) as? String != "AXSecureTextField",
      attribute(field, "AXProtectedContent") as? Bool != true,
      attribute(field, kAXEnabledAttribute) as? Bool != false,
      attribute(field, "AXEditable") as? Bool != false
    else { return false }
    return true
  }

  func valid() -> Bool { matchesTarget(forConfirmation: false) }

  private func matchesTarget(forConfirmation: Bool) -> Bool {
    guard PermissionManager.accessibility, forConfirmation || !changed,
      NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
      let focused = focusedField(app, pid: pid),
      let active = element(app, kAXFocusedWindowAttribute)
    else { return false }
    return InsertionPolicy.allowed(
      sameProcess: true, sameWindow: CFEqual(active, window),
      sameField: CFEqual(focused, field),
      sameSelection: forConfirmation || range(field) == selection,
      secure: !acceptable, changed: !forConfirmation && changed)
  }

  enum Direct { case success, unavailable, uncertain }
  func insert(_ text: String) -> Direct {
    // Safari and Chrome may accept AXSelectedText without updating a web textarea.
    if let appID = NSRunningApplication(processIdentifier: pid)?.bundleIdentifier,
      ["com.apple.Safari", "com.google.Chrome"].contains(appID),
      attribute(field, kAXRoleAttribute) as? String == "AXTextArea"
    {
      return .unavailable
    }
    var writable = DarwinBoolean(false)
    guard
      AXUIElementIsAttributeSettable(field, kAXSelectedTextAttribute as CFString, &writable)
        == .success,
      writable.boolValue
    else { return .unavailable }
    guard valid() else { return .uncertain }
    let result = AXUIElementSetAttributeValue(
      field, kAXSelectedTextAttribute as CFString, text as CFString)
    switch result {
    case .success: return .success
    case .attributeUnsupported, .notImplemented: return .unavailable
    default: return .uncertain
    }
  }
  func confirms(_ text: String) -> Bool {
    guard let selection, matchesTarget(forConfirmation: true) else { return false }
    return InsertionPolicy.confirms(
      selection: selection, originalLength: originalLength, insertedLength: text.utf16.count,
      caret: range(field), currentLength: attribute(field, kAXNumberOfCharactersAttribute) as? Int,
      focusNotification: changed)
  }
}

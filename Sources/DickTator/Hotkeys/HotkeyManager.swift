import AppKit
import Core

final class HotkeyManager {
  private var gesture = KeyGesture()
  private var modifiers: [Any] = []
  private var cancelKeys: [Any] = []
  private var watchdog: Timer?
  private var settings: SettingsStore
  var onAction: (KeyGesture.Action) -> Bool = { _ in false }

  init(_ settings: SettingsStore) { self.settings = settings }
  private var currentFlags: NSEvent.ModifierFlags {
    NSEvent.ModifierFlags(rawValue: UInt(CGEventSource.flagsState(.combinedSessionState).rawValue))
  }
  // Do not rely on the last flagsChanged event when a release can be queued
  // behind a model load or an Accessibility call.
  var shortcutHeld: Bool {
    gesture.held && settings.shortcut.matches(Self.pressed(currentFlags))
  }
  func install() {
    uninstall()
    modifiers = monitors(.flagsChanged) { [weak self] event in
      self?.flags(event.modifierFlags)
    }
  }

  private func monitors(_ mask: NSEvent.EventTypeMask, _ handle: @escaping (NSEvent) -> Void)
    -> [Any]
  {
    let local = NSEvent.addLocalMonitorForEvents(matching: mask) { event in
      handle(event)
      return event
    }
    let global = NSEvent.addGlobalMonitorForEvents(matching: mask, handler: handle)
    return [local, global].compactMap { $0 }
  }

  private func flags(_ flags: NSEvent.ModifierFlags) {
    let down = Self.pressed(flags)
    let action = gesture.change(down, shortcut: settings.shortcut)
    if action == .start {
      guard onAction(.start) else {
        _ = gesture.interrupt()
        return
      }
      // Observe ordinary key-down only during the gesture. Ignore key identity and text.
      cancelKeys = monitors(.keyDown) { [weak self] _ in self?.interrupt() }
      let timer = Timer(timeInterval: 0.18, repeats: true) { [weak self] _ in
        guard let self else { return }
        if !PermissionManager.ready {
          self.interrupt()
          return
        }
        let current = self.currentFlags
        if !self.settings.shortcut.matches(Self.pressed(current)) {
          // A release may be lost at a Space transition or when a keyboard disconnects.
          self.flags(current)
        }
      }
      RunLoop.main.add(timer, forMode: .common)
      watchdog = timer
    } else if action != .none {
      disarm()
      _ = onAction(action)
    }
  }

  // Device-specific bits of NX_DEVICE*KEYMASK in IOLLEvent.h.
  static func pressed(_ flags: NSEvent.ModifierFlags) -> Set<UInt16> {
    var down = Set<UInt16>()
    func pair(_ flag: NSEvent.ModifierFlags, _ left: UInt, _ right: UInt, _ l: UInt16, _ r: UInt16)
    {
      guard flags.contains(flag) else { return }
      if flags.rawValue & left != 0 { down.insert(l) }
      if flags.rawValue & right != 0 { down.insert(r) }
      if flags.rawValue & (left | right) == 0 {
        if CGEventSource.keyState(.combinedSessionState, key: r) {
          down.insert(r)
        } else {
          down.insert(l)
        }
      }
    }
    pair(.option, 0x20, 0x40, 58, 61)
    pair(.command, 8, 16, 55, 54)
    pair(.control, 1, 0x2000, 59, 62)
    pair(.shift, 2, 4, 56, 60)
    if flags.contains(.function) { down.insert(63) }
    return down
  }
  private func disarm() {
    cancelKeys.forEach(NSEvent.removeMonitor)
    cancelKeys = []
    watchdog?.invalidate()
    watchdog = nil
  }
  func interrupt() {
    let action = gesture.interrupt()
    disarm()
    if action != .none { _ = onAction(action) }
  }
  func uninstall() {
    interrupt()
    modifiers.forEach(NSEvent.removeMonitor)
    modifiers = []
    gesture = KeyGesture()
  }
}

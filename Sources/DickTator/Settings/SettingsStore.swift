import Combine
import Core
import Foundation

/// The menu and the setup window edit the same live preferences.
final class SettingsStore: ObservableObject {
  private let prefs: UserDefaults
  var shortcutChanged: () -> Void = {}
  // Even changing a setting back must not re-arm a deferred press.
  private(set) var dictationRevision: UInt = 0

  @Published var shortcut: Shortcut {
    didSet {
      guard shortcut != oldValue else { return }
      dictationRevision &+= 1
      prefs.set(shortcut.rawValue, forKey: "shortcut")
      shortcutChanged()
    }
  }
  @Published var language: Language {
    didSet {
      if language != oldValue { dictationRevision &+= 1 }
      prefs.set(language.rawValue, forKey: "language")
    }
  }
  @Published var device: String {
    didSet {
      if device != oldValue { dictationRevision &+= 1 }
      prefs.set(device, forKey: "device")
    }
  }
  @Published var automaticInsertion: Bool {
    didSet {
      if automaticInsertion != oldValue { dictationRevision &+= 1 }
      prefs.set(!automaticInsertion, forKey: "manualCopy")
    }
  }
  var configured: Bool {
    get { prefs.bool(forKey: "configured") }
    set { prefs.set(newValue, forKey: "configured") }
  }

  init(_ prefs: UserDefaults = .standard) {
    self.prefs = prefs
    shortcut = Shortcut(rawValue: prefs.string(forKey: "shortcut") ?? "") ?? .rightOption
    language = Language(rawValue: prefs.string(forKey: "language") ?? "") ?? .automatic
    device = prefs.string(forKey: "device") ?? ""
    automaticInsertion = !prefs.bool(forKey: "manualCopy")
  }
}

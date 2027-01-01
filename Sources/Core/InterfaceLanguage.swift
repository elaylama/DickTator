import Foundation

/// Application chrome only. It is independent of the language of every audio source.
public enum InterfaceLanguage: String, Sendable {
  case russian = "ru"
  case english = "en"

  public static let current = preferred(in: Locale.preferredLanguages)

  public static func preferred(in preferences: [String]) -> Self {
    for tag in preferences {
      let base = tag.prefix { $0 != "-" && $0 != "_" }
      if let supported = Self(rawValue: base.lowercased()) { return supported }
    }
    return .english
  }
}

/// Build only the visible string, including when the message contains formatted values.
@inline(__always)
public func tr(_ russian: @autoclosure () -> String, _ english: @autoclosure () -> String) -> String {
  InterfaceLanguage.current == .russian ? russian() : english()
}

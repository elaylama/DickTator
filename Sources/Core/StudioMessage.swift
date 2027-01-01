import CTinyASR

/// For diagnostics received from the Rust bridge only. Keep raw values for state transitions.
public func studioMessage(_ value: String) -> String {
  guard InterfaceLanguage.current == .english, !value.isEmpty, !value.utf8.contains(0),
    let result = value.withCString({ studio_english_message($0) })
  else { return value }
  defer { studio_string_free(result) }
  return String(cString: result)
}

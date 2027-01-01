import AppKit
import Core
import SwiftUI

enum PulseArt {
  // Load the bundled artwork directly, even when Launch Services still has the old thumbnail.
  static let icon: NSImage = {
    if let url = Bundle.main.url(forResource: "DickTator", withExtension: "icns"),
      let image = NSImage(contentsOf: url)
    {
      return image
    }
    return NSApp.applicationIconImage
  }()

  static let menu: NSImage = {
    let size = NSSize(width: 18, height: 18)
    let image = NSImage(size: size)
    for name in ["MenuTemplate", "MenuTemplate@2x"] {
      if let url = Bundle.main.url(forResource: name, withExtension: "png"),
        let data = try? Data(contentsOf: url), let rep = NSBitmapImageRep(data: data)
      {
        rep.size = size
        image.addRepresentation(rep)
      }
    }
    let glyph =
      image.representations.isEmpty
      ? NSImage(systemSymbolName: "mic.fill", accessibilityDescription: nil) ?? image : image
    glyph.isTemplate = true
    return glyph
  }()
}

extension Color {
  init(rgb: Int) {
    self.init(
      .sRGB, red: Double((rgb >> 16) & 255) / 255,
      green: Double((rgb >> 8) & 255) / 255, blue: Double(rgb & 255) / 255)
  }
}

struct PulsePalette {
  let dark: Bool
  init(_ scheme: ColorScheme) { dark = scheme == .dark }
  // The icon's mint is too light for text against a light window.
  var accent: Color { Color(rgb: dark ? 0xFF99BB : 0xAA124E) }
  var mint: Color { Color(rgb: dark ? 0x78F3D8 : 0x006356) }
  var warning: Color { Color(rgb: dark ? 0xFFD08C : 0x843900) }
  var ink: Color { Color(rgb: dark ? 0xF9F9FF : 0x191A30) }
  var secondary: Color { Color(rgb: dark ? 0xC1C6DC : 0x52546D) }
  var surface: Color { Color(rgb: dark ? 0x101324 : 0xEFF2FC) }
  var field: Color { Color(rgb: dark ? 0x1E2134 : 0xFFFFFF) }
  var onAccent: Color { Color(rgb: dark ? 0x211933 : 0xFFFFFF) }
  static let window = NSColor(name: nil) { appearance in
    let dark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
    return NSColor(PulsePalette(dark ? .dark : .light).surface)
  }
}

enum PulseStatus {
  case loading, permissions, ready, connecting, listening, processing, manual, verify, noSpeech,
    microphoneError, modelError

  var busy: Bool { self == .connecting || self == .listening || self == .processing }
  var title: String {
    switch self {
    case .loading: return tr("Загружаю модель…", "Loading model…")
    case .permissions: return tr("Нужны разрешения", "Permissions required")
    case .ready: return tr("Готов к диктовке", "Ready to dictate")
    case .connecting: return tr("Подключаю…", "Connecting…")
    case .listening: return tr("Слушаю", "Listening")
    case .processing: return tr("Обрабатываю…", "Processing…")
    case .manual: return tr("Текст готов", "Text ready")
    case .verify: return tr("Проверь вставку", "Check pasted text")
    case .noSpeech: return tr("Не слышу речи", "No speech detected")
    case .microphoneError: return tr("Проверь микрофон", "Check microphone")
    case .modelError: return tr("Не удалось загрузить модель", "Couldn’t load model")
    }
  }
  func color(_ palette: PulsePalette) -> Color {
    switch self {
    case .permissions, .verify, .noSpeech, .microphoneError, .modelError: return palette.warning
    case .ready, .manual: return palette.mint
    case .connecting, .listening, .processing: return palette.accent
    case .loading: return palette.secondary
    }
  }
}

struct PulseButton: ButtonStyle {
  var primary = false
  var compact = false
  @State private var hovering = false

  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .modifier(
        PulseButtonFace(
          primary: primary, compact: compact, pressed: configuration.isPressed, hovering: hovering)
      )
      .onHover { hovering = $0 }
  }
}

struct PulseButtonFace: ViewModifier {
  let primary: Bool
  let compact: Bool
  let pressed: Bool
  let hovering: Bool
  @Environment(\.colorScheme) private var scheme
  @Environment(\.isEnabled) private var enabled
  @Environment(\.colorSchemeContrast) private var contrast

  @Environment(\.accessibilityReduceMotion) private var still

  func body(content: Content) -> some View {
    let p = PulsePalette(scheme)
    let h: CGFloat = compact ? 28 : 34
    let shape = Capsule()
    let ink = enabled ? (primary ? p.onAccent : p.accent) : p.secondary
    let tint = enabled && primary ? p.accent : p.field
    let strength = pressed ? 0.11 : hovering ? 0.065 : 0
    content
      .font(.system(size: compact ? 12 : 13, weight: .semibold))
      .lineLimit(1)
      .padding(.horizontal, compact ? 11 : 15)
      .frame(minWidth: compact ? 0 : 104, minHeight: h)
      .foregroundStyle(ink)
      .background {
        shape.fill(tint.opacity(primary && enabled ? 0.97 : 0.67))
        if enabled {
          shape.fill((primary ? (p.dark ? .white : Color.black) : p.accent).opacity(strength))
        } else {
          shape.fill(p.secondary.opacity(0.1))
        }
      }
      .studioGlass(h / 2, interactive: enabled, tint: primary && enabled ? tint : nil)
      .overlay {
        if hovering && enabled && !primary {
          shape.strokeBorder(p.accent.opacity(0.38)).allowsHitTesting(false)
        }
      }
      .contentShape(shape)
      .scaleEffect(pressed && !still ? 0.96 : 1)
      .animation(still ? nil : .snappy(duration: 0.14), value: pressed)
      .animation(still ? nil : .easeOut(duration: 0.1), value: hovering)
  }
}

// A scaled-down version of the straight Pulse microphone flanked by its three sound bars.
// The newest sample sits next to the mic. The two older samples move outwards.
struct PulseWave: View {
  let levels: [Float]
  @Environment(\.colorScheme) private var scheme
  @Environment(\.accessibilityReduceMotion) private var reducedMotion

  var body: some View {
    let palette = PulsePalette(scheme)
    HStack(spacing: 5) {
      bars(palette.mint).scaleEffect(x: -1, y: 1)
      ZStack(alignment: .top) {
        UnevenRoundedRectangle(topLeadingRadius: 6, topTrailingRadius: 6)
          .fill(
            LinearGradient(
              colors: [Color(rgb: 0xFFAFA9), Color(rgb: 0xFF3F81)],
              startPoint: .top, endPoint: .bottom))
        VStack(spacing: 2) {
          HStack(spacing: 1) {
            ForEach([2, 4, 6, 3, 1], id: \.self) { h in
              Capsule().frame(width: 1, height: CGFloat(h))
            }
          }
          Rectangle().frame(height: 1)
          Circle().fill(Color(rgb: 0x70FFDE)).frame(width: 3, height: 3)
            .overlay(Circle().strokeBorder(Color(rgb: 0x211933), lineWidth: 0.8))
        }.foregroundStyle(Color(rgb: 0x211933)).padding(.top, 3)
      }.frame(width: 12, height: 22)
      bars(palette.mint)
    }
    .animation(reducedMotion ? nil : .linear(duration: 0.075), value: levels)
    .accessibilityHidden(true)
  }

  private func bars(_ color: Color) -> some View {
    HStack(spacing: 2) {
      ForEach(0..<3, id: \.self) { i in
        let strength = CGFloat(levels[i])
        Capsule().fill(color)
          .frame(width: 3, height: 3 + CGFloat(2 - i) + strength * CGFloat(17 - 3 * i))
      }
    }.frame(height: 22)
  }
}

import SwiftUI

extension PulsePalette {
  var rail: Color { Color(rgb: dark ? 0x23263C : 0xF3F5FD) }
  var border: Color { Color(rgb: dark ? 0x3C4056 : 0xDCE0EF) }
  var current: Color { Color(rgb: dark ? 0x542C4B : 0xFFE4EF) }
  var violet: Color { Color(rgb: dark ? 0xC5B4FF : 0x6142BB) }
  static let pink = Color(rgb: 0xFF9DBB)
  static let sea = Color(rgb: 0x79F5DE)
  static let plum = Color(rgb: 0x211B37)
  var rim: LinearGradient {
    LinearGradient(colors: [
      Color.white.opacity(dark ? 0.27 : 0.98),
      Color.white.opacity(dark ? 0.08 : 0.45),
      Color.white.opacity(dark ? 0.16 : 0.88),
    ], startPoint: .topLeading, endPoint: .bottomTrailing)
  }
}

/// Single stationary colour field, sampled by the navigation and controls.
/// No animated backdrop, display link or blur passes on the audio clock.
struct StudioBackdrop: View {
  @Environment(\.colorScheme) private var theme
  @Environment(\.accessibilityReduceTransparency) private var solid
  @Environment(\.colorSchemeContrast) private var contrast
  var body: some View {
    let p = PulsePalette(theme)
    ZStack {
      p.surface
      if !solid, contrast == .standard {
        wash(p.dark ? 0x56334F : 0xFFDAE7, center: .init(x: 0.05, y: 0.04))
        wash(p.dark ? 0x322C5D : 0xDDD9FF, center: .init(x: 0.74, y: -0.08))
        wash(p.dark ? 0x123A44 : 0xC5F2F0, center: .init(x: -0.04, y: 0.95))
        wash(p.dark ? 0x382239 : 0xFBE2F1, center: .init(x: 1.07, y: 1.08))
      }
    }
    .ignoresSafeArea().allowsHitTesting(false).accessibilityHidden(true)
  }

  private func wash(_ tint: Int, center: UnitPoint) -> some View {
    EllipticalGradient(colors: [Color(rgb: tint), Color(rgb: tint).opacity(0)],
                       center: center, startRadiusFraction: 0, endRadiusFraction: 0.63)
  }
}

// Offscreen renderers have no WindowServer backdrop. Use the frosted
// material there too, without changing the application's appearance settings.
private enum LiveMaterials: EnvironmentKey { static let defaultValue = true }

extension EnvironmentValues {
  var liveMaterials: Bool {
    get { self[LiveMaterials.self] }
    set { self[LiveMaterials.self] = newValue }
  }
}

/// The controls layer uses the OS material where available. Compiling with
/// an earlier SDK or running macOS 14/15 keeps the same layout and hit targets.
private struct StudioGlass: ViewModifier {
  let radius: CGFloat
  let interactive: Bool
  let tint: Color?
  @Environment(\.liveMaterials) private var live
  @Environment(\.colorScheme) private var scheme
  @Environment(\.accessibilityReduceTransparency) private var solid
  @Environment(\.accessibilityReduceMotion) private var still
  @Environment(\.colorSchemeContrast) private var contrast

  func body(content: Content) -> some View {
    let p = PulsePalette(scheme)
    let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
    if solid || contrast == .increased {
      content
        .background(tint ?? p.field, in: shape)
        .overlay {
          shape.strokeBorder(contrast == .increased ? p.ink : p.border,
                             lineWidth: contrast == .increased ? 1.5 : 1)
            .allowsHitTesting(false)
        }
    } else {
      #if compiler(>=6.2)
      if #available(macOS 26.0, *), live {
        content.glassEffect(.regular.tint(tint).interactive(interactive && !still), in: shape)
      } else {
        frost(content, shape, p)
      }
      #else
      frost(content, shape, p)
      #endif
    }
  }

  private func frost(_ content: Content, _ shape: RoundedRectangle, _ p: PulsePalette) -> some View {
    content
      .background((tint ?? p.rail).opacity(tint == nil ? 0.42 : 0.88), in: shape)
      .background(.thinMaterial, in: shape)
      .overlay { shape.strokeBorder(p.rim).allowsHitTesting(false) }
      .shadow(color: PulsePalette.plum.opacity(p.dark ? 0.19 : 0.08), radius: 7, y: 3)
  }
}

extension View {
  func studioGlass(_ radius: CGFloat, interactive: Bool = false, tint: Color? = nil) -> some View {
    modifier(StudioGlass(radius: radius, interactive: interactive, tint: tint))
  }
}

/// Reading surfaces stay optically quieter than buttons. The centre has a
/// defined fill so it never depends on the hue of a desktop or video behind it.
struct StudioCard: ViewModifier {
  @Environment(\.colorScheme) private var scheme
  @Environment(\.accessibilityReduceTransparency) private var solid
  @Environment(\.colorSchemeContrast) private var contrast
  var radius: CGFloat = 20

  func body(content: Content) -> some View {
    let p = PulsePalette(scheme)
    let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
    let flat = solid || contrast == .increased
    content
      .background {
        shape.fill(p.field.opacity(flat ? 1 : (p.dark ? 0.89 : 0.84)))
          .shadow(color: PulsePalette.plum.opacity(flat ? 0 : (p.dark ? 0.12 : 0.055)),
                  radius: 11, y: 5)
      }
      .overlay {
        if flat {
          shape.strokeBorder(contrast == .increased ? p.secondary : p.border)
            .allowsHitTesting(false)
        } else {
          shape.strokeBorder(p.rim, lineWidth: 1).allowsHitTesting(false)
        }
      }
  }
}

struct StudioLamp: View {
  let color: Color
  var diameter: CGFloat = 7
  var body: some View {
    Circle().fill(color).frame(width: diameter, height: diameter)
      .background { Circle().fill(color.opacity(0.16)).padding(-3.5) }
      .accessibilityHidden(true)
  }
}

struct StudioSymbol: View {
  let name: String
  let color: Color
  var size: CGFloat = 30
  var body: some View {
    Image(systemName: name)
      .font(.system(size: size * 0.49, weight: .medium))
      .foregroundStyle(color)
      .frame(width: size, height: size)
      .background(color.opacity(0.105), in: Circle())
      .accessibilityHidden(true)
  }
}

/// No implicit transition is attached to a page's transcript, editor or
/// playback tree. A press only moves its own label and never delays the action.
struct StudioPress: ButtonStyle {
  @Environment(\.accessibilityReduceMotion) private var still
  @Environment(\.isEnabled) private var enabled
  @State private var over = false
  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .contentShape(Rectangle())
      .brightness(over && enabled ? 0.035 : 0)
      .opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.6)
      .scaleEffect(still ? 1 : configuration.isPressed ? 0.955 : over && enabled ? 1.025 : 1)
      .animation(still ? nil : .snappy(duration: 0.16), value: configuration.isPressed)
      .animation(still ? nil : .easeOut(duration: 0.12), value: over)
      .onHover { over = $0 }
  }
}

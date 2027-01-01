import AppKit
import Core
import SwiftUI

/// Fit the most recent words without changing the transcript that will be inserted.
enum DraftLayout {
  static let font = NSFont.systemFont(ofSize: 15)
  static let maxHeight = ceil(NSLayoutManager().defaultLineHeight(for: font)) * 3

  static func height(_ text: String, width: CGFloat, font: NSFont = DraftLayout.font) -> CGFloat {
    let bounds = (text as NSString).boundingRect(
      with: NSSize(width: width, height: 500),
      options: [.usesLineFragmentOrigin, .usesFontLeading], attributes: [.font: font])
    return ceil(bounds.height)
  }

  static func suffix(_ text: String, width: CGFloat) -> String {
    suffix(text, width: width, font: font, maxHeight: maxHeight)
  }

  static func suffix(_ text: String, width: CGFloat, font: NSFont, maxHeight: CGFloat) -> String {
    guard height(text, width: width, font: font) > maxHeight else { return text }

    // Measure logarithmically many suffixes, even if the draft has hundreds of short words.
    let words = text.split(whereSeparator: \.isWhitespace)
    guard let last = words.last else { return "" }
    var low = 1
    var high = words.count
    var best: String?
    while low < high {
      let mid = low + (high - low) / 2
      let candidate = "… " + text[words[mid].startIndex...]
      if height(candidate, width: width, font: font) <= maxHeight {
        best = candidate
        high = mid
      } else {
        low = mid + 1
      }
    }
    if let best { return best }

    // An unusually long last word or URL must still end at the last complete character.
    var tail = String(last.suffix(48))
    while !tail.isEmpty && height("…" + tail, width: width, font: font) > maxHeight {
      tail = String(tail.suffix(tail.count / 2))
    }
    return "…" + tail
  }
}

private final class Meter: ObservableObject {
  @Published var levels: [Float] = [0, 0, 0]
  @Published var phase: PulseStatus = .connecting
  @Published var language = ""
  @Published var text = ""
  var lastDraft: String?
  var retry = false
  var manual: Bool { phase == .manual || phase == .verify }
  var copy: () -> Void = {}
  var dismiss: () -> Void = {}
}

private struct OverlayView: View {
  @ObservedObject var meter: Meter
  @Environment(\.colorScheme) private var scheme
  @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  private var palette: PulsePalette { PulsePalette(scheme) }

  @ViewBuilder private var indicator: some View {
    switch meter.phase {
    case .loading: Image(systemName: "hourglass").foregroundStyle(palette.accent)
    case .connecting: Image(systemName: "mic").foregroundStyle(palette.accent)
    case .listening: PulseWave(levels: meter.levels)
    case .processing:
      Image(systemName: "waveform")
        .foregroundStyle(palette.accent)
        .symbolEffect(.variableColor.iterative, options: .repeating, isActive: !reduceMotion)
    case .manual: Image(systemName: "doc.on.clipboard.fill").foregroundStyle(palette.mint)
    case .verify: Image(systemName: "questionmark.circle.fill").foregroundStyle(palette.warning)
    default: Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(palette.warning)
    }
  }

  @ViewBuilder private var languageBadge: some View {
    if !meter.language.isEmpty {
      Text(meter.language)
        .lineLimit(1).fixedSize()
        .font(.system(size: 11, weight: .semibold, design: .rounded))
        .foregroundStyle(palette.secondary)
    }
  }

  private func manualHeader(compact: Bool) -> some View {
    let copy = tr("Скопировать", "Copy")
    let retry = compact ? tr("Сперва скопируй", "Copy and retry")
      : tr("Скопируй и повтори", "Copy and press again")
    return HStack(spacing: compact ? 7 : 10) {
      if !compact { indicator.accessibilityHidden(true) }
      Text(meter.retry ? retry : meter.phase.title)
        .font(.system(size: 13, weight: .semibold))
        .lineLimit(1)
        .minimumScaleFactor(compact ? 0.88 : 1)
      Spacer(minLength: 0)
      languageBadge
      Button(action: meter.copy) {
        if compact {
          Image(systemName: "doc.on.doc").frame(width: 16, height: 16)
        } else {
          Text(copy)
        }
      }
      .buttonStyle(PulseButton(primary: true, compact: true))
      .accessibilityLabel(copy).help(copy)
      Button(action: meter.dismiss) {
        Image(systemName: "xmark.circle.fill")
          .font(.system(size: 16)).frame(width: 24, height: 26).contentShape(Rectangle())
      }
      .buttonStyle(.plain).foregroundStyle(palette.secondary).accessibilityLabel(tr("Закрыть", "Close"))
    }
  }

  var body: some View {
    let shape = RoundedRectangle(cornerRadius: 23, style: .continuous)
    VStack(alignment: .leading, spacing: 10) {
      Group {
        if meter.manual {
          ViewThatFits(in: .horizontal) {
            manualHeader(compact: false)
            manualHeader(compact: true)
          }
        } else {
          HStack(spacing: 10) {
            indicator.accessibilityHidden(true)
            Text(
              meter.phase == .microphoneError
                ? tr("Проверь микрофон и доступ к нему", "Check microphone access") : meter.phase.title
            )
            .font(.system(size: 13, weight: .semibold))
            .lineLimit(1).allowsTightening(true).minimumScaleFactor(0.9)
            Spacer(minLength: 0)
            languageBadge
          }
        }
      }.frame(height: 26)
      if meter.lastDraft == "" {
        Capsule().fill(palette.secondary.opacity(0.25))
          .frame(width: 54, height: 5).frame(height: 18)
          .accessibilityHidden(true)
      } else if !meter.text.isEmpty {
        if meter.manual {
          ScrollView { Text(meter.text).frame(maxWidth: .infinity, alignment: .leading) }
            .scrollBounceBehavior(.basedOnSize)
        } else {
          Text(meter.text).lineLimit(3)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
      }
    }
    .foregroundStyle(palette.ink)
    .font(.system(size: 15)).lineSpacing(2)
    .padding(.horizontal, 17).padding(.vertical, 11)
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .background(palette.field.opacity(reduceTransparency ? 1 : 0.82), in: shape)
    .studioGlass(23)
    .overlay {
      shape.strokeBorder(palette.rim).allowsHitTesting(false)
    }
    .padding(1)
  }
}
final class OverlayController {
  private static let compactSize = NSSize(width: 212, height: 50)
  private let meter = Meter()
  private let panel: NSPanel
  private var screen: NSScreen?
  private var animationID = UUID()

  init(liveMaterials: Bool = true) {
    panel = NSPanel(
      contentRect: NSRect(origin: .zero, size: Self.compactSize),
      styleMask: [.borderless, .nonactivatingPanel],
      backing: .buffered, defer: false)
    panel.isFloatingPanel = true
    panel.becomesKeyOnlyIfNeeded = true
    panel.level = .statusBar
    panel.isOpaque = false
    panel.hasShadow = true
    panel.backgroundColor = .clear
    panel.hidesOnDeactivate = false
    panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .transient]
    panel.animationBehavior = .none
    panel.isReleasedWhenClosed = false
    let host = NSHostingView(rootView: OverlayView(meter: meter).environment(\.liveMaterials, liveMaterials))
    host.sizingOptions = []
    panel.contentView = host
  }
  func preparing() {
    reset()
    meter.phase = .loading
    screen = NSScreen.main ?? NSScreen.screens.first { $0.frame.contains(NSEvent.mouseLocation) }
    layout()
  }
  func begin(_ code: String) {
    reset()
    meter.language = Language(rawValue: code)?.shortName ?? code
    screen = NSScreen.main ?? NSScreen.screens.first { $0.frame.contains(NSEvent.mouseLocation) }
    layout()
  }
  func listening() {
    // Recognition can publish its first draft before the device queue posts
    // the successful start. Do not reset the words, levels or language.
    if meter.phase == .connecting { meter.phase = .listening }
  }
  func volume(_ value: Float) {
    meter.levels = [min(1, max(0, value)), meter.levels[0], meter.levels[1]]
  }
  func draft(_ text: String?, language: Language? = nil) {
    // A language decision may arrive without a change in the recognized words.
    if let language, language != .automatic {
      let code = language.shortName
      if meter.language != code { meter.language = code }
    }
    guard let text, meter.lastDraft != text else { return }
    // An explicit empty partial retracts the words. Clear them immediately
    // but keep the panel at its current size until the next real draft.
    if text.isEmpty && meter.text.isEmpty { return }
    meter.lastDraft = text
    if text.isEmpty {
      meter.text = ""
      return
    }
    let visible = (screen ?? NSScreen.main)?.visibleFrame.width ?? 450
    let width = min(visible - 30, 420) - 46
    let suffix = DraftLayout.suffix(text, width: width)
    guard meter.text != suffix else { return }
    meter.text = suffix
    layout()
  }
  func processing() {
    meter.phase = .processing
  }
  func manual(
    _ text: String, language: Language?, uncertain: Bool, retry: Bool = false,
    copy: @escaping () -> Void, dismiss: @escaping () -> Void
  ) {
    let code = language?.shortName ?? meter.language
    reset()
    meter.phase = uncertain ? .verify : .manual
    meter.retry = retry && !uncertain
    meter.language = code
    meter.text = text
    meter.copy = copy
    meter.dismiss = dismiss
    layout()
  }
  func noSpeech() {
    reset()
    meter.phase = .noSpeech
    layout()
  }
  func microphoneError() {
    reset()
    meter.phase = .microphoneError
    layout()
  }
  func modelError() {
    reset()
    meter.phase = .modelError
    layout()
  }
  private func reset() {
    animationID = UUID()
    meter.lastDraft = nil
    meter.retry = false
    meter.levels = [0, 0, 0]
    meter.phase = .connecting
    meter.language = ""
    meter.text = ""
    meter.copy = {}
    meter.dismiss = {}
  }
  private func layout() {
    guard let visible = (screen ?? NSScreen.main)?.visibleFrame else { return }
    let compact = meter.text.isEmpty && !meter.manual
    // Both languages and the longer processing title must fit without resizing mid-session.
    let error = meter.phase == .microphoneError || meter.phase == .modelError
    let width: CGFloat = min(visible.width - 30, compact ? (error ? 315 : Self.compactSize.width) : 420)
    let contentHeight = compact ? 0 : DraftLayout.height(meter.text, width: width - 40)
    let height: CGFloat =
      compact ? Self.compactSize.height : 61 + min(meter.manual ? 125 : 64, ceil(contentHeight * 1.17))
    let frame = NSRect(
      x: visible.midX - width / 2, y: visible.minY + 30, width: width, height: height)
    panel.ignoresMouseEvents = !meter.manual
    if panel.frame != frame.integral { panel.setFrame(frame.integral, display: true) }
    if !panel.isVisible || panel.alphaValue < 1 {
      panel.alphaValue = 0
      panel.orderFrontRegardless()
      NSAnimationContext.runAnimationGroup {
        $0.duration = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion ? 0 : 0.075
        panel.animator().alphaValue = 1
      }
    }
  }
  func hide(immediate: Bool = false) {
    let id = UUID()
    animationID = id
    panel.ignoresMouseEvents = true
    let finish = { [weak self] in
      guard let self, self.animationID == id else { return }
      self.panel.orderOut(nil)
      self.reset()
    }
    if immediate {
      finish()
      return
    }
    NSAnimationContext.runAnimationGroup(
      {
        $0.duration = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion ? 0 : 0.1
        panel.animator().alphaValue = 0
      }, completionHandler: finish)
  }
}

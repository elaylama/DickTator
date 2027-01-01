import AppKit
import Core
import SwiftUI

extension PulsePalette {
  func track(_ index: Int) -> Color {
    switch index {
    case 0: return accent
    case 1: return mint
    case 2: return Color(rgb: dark ? 0xBBA6FF : 0x6347B4)
    default: return warning
    }
  }
}

/// Scrub a shared time axis. Only the final position starts decoding. The
/// waveform is a bounded summary of the source, independent of the transcript.
struct StudioTimeline: View {
  @ObservedObject var job: StudioJob
  @Binding var target: Int?
  let expanded: Bool
  @Environment(\.colorScheme) private var scheme
  @Environment(\.colorSchemeContrast) private var contrast
  @FocusState private var focused: Bool
  @State private var resume = false
  @State private var hover: CGFloat?
  private var p: PulsePalette { PulsePalette(scheme) }
  private var rows: [[UInt8]] { job.waveform }
  private var height: CGFloat { rows.count > 2 ? 25 : 32 }
  private var duration: Int { max(1, job.snapshot.durationMs) }
  private var time: Int { target ?? job.positionMs }

  var body: some View {
    HStack(alignment: .top, spacing: 10) {
      if expanded, rows.count > 1 {
        VStack(alignment: .leading, spacing: 0) {
          ForEach(rows.indices, id: \.self) { track in
            label(track)
          }
        }.frame(width: 104)
      }
      GeometryReader { frame in
        let width = max(1, frame.size.width)
        let chart = max(0, frame.size.height - (expanded ? 18 : 0))
        let played = min(width, max(0, width * CGFloat(time) / CGFloat(duration)))
        let cursor = min(max(1, played), max(1, width - 1))
        ZStack(alignment: .topLeading) {
          // Keep the decimated waveform and time marks independent of both
          // playhead clocks. Scrubbing only moves a few small shapes.
          StudioWaveform(rows: rows, duration: duration, expanded: expanded, solo: job.solo)
            .equatable()
          if contrast != .increased {
            Rectangle()
              .fill((expanded ? p.surface : p.field).opacity(0.28))
              .frame(width: width - played, height: chart).offset(x: played)
          }
          if let hover {
            Rectangle().fill(p.ink.opacity(0.5)).frame(width: 1, height: chart).offset(x: hover)
          }
          Rectangle().fill(p.ink)
            .frame(width: 2, height: chart)
            .overlay(alignment: .top) {
              Circle().fill(p.ink).frame(width: 7, height: 7).offset(y: -2)
            }
            .offset(x: cursor - 1)
          if let hover, expanded {
            let seconds = StudioSnapshot.timestamp(position(hover, width))
            Text(seconds).font(.system(size: 10, weight: .medium, design: .monospaced))
              .foregroundStyle(p.field).padding(.vertical, 2).padding(.horizontal, 5)
              .background(p.ink, in: RoundedRectangle(cornerRadius: 5))
              .position(x: min(max(34, hover), width - 34), y: chart + 9)
              .allowsHitTesting(false)
          }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .contentShape(Rectangle())
        .onContinuousHover { phase in
          switch phase {
          case .active(let point): hover = point.x
          case .ended: hover = nil
          }
        }
        .overlay {
          StudioScrubber { x, began in
            if began {
              focused = true
              resume = job.playing
              job.pausePlayback()
            }
            target = position(x, width)
          } commit: { x in
            if let x {
              let ms = position(x, width)
              job.seek(ms, play: resume && ms < duration)
            }
            target = nil
          }
          .accessibilityHidden(true)
        }
      }
      .frame(height: expanded ? height * CGFloat(rows.count) + 18 : 30)
      // The default edit interaction consumes mouse-down before the scrub
      // gesture on macOS. Give focus to the chart explicitly on drag start.
      .focusable(true, interactions: [])
      .focused($focused)
      .focusEffectDisabled()
      .overlay {
        if focused {
          RoundedRectangle(cornerRadius: 5).stroke(p.accent, lineWidth: 1)
            .padding(-2).allowsHitTesting(false)
        }
      }
      .onKeyPress(.leftArrow) { adjust(-1000); return .handled }
      .onKeyPress(.rightArrow) { adjust(1000); return .handled }
      .onKeyPress(.space) {
        if job.playing { job.pausePlayback() } else { job.seek(time, play: true) }
        return .handled
      }
      .accessibilityElement(children: .ignore)
      .accessibilityLabel(tr("Позиция воспроизведения", "Playback position"))
      .accessibilityValue(StudioSnapshot.timestamp(time) + tr(" из ", " of ")
                          + StudioSnapshot.timestamp(duration))
      .accessibilityHint(tr("Стрелки перемещают на секунду. Пробел включает или останавливает звук.",
                            "Use the arrow keys to move one second. Press Space to play or pause."))
      .accessibilityAdjustableAction { adjust($0 == .increment ? 1000 : -1000) }
      .onDisappear { target = nil }
    }
  }

  private func label(_ index: Int) -> some View {
    let title = job.tracks.indices.contains(index)
      ? job.tracks[index].name : tr("Дорожка \(index + 1)", "Track \(index + 1)")
    let selected = job.solo == index
    let audible = selected || job.solo < 0
    let action = selected ? tr("Включить все дорожки", "Play all tracks")
                          : tr("Слушать только «\(title)»", "Play only “\(title)”")
    return Button { job.isolate(selected ? -1 : index) } label: {
      HStack(spacing: 6) {
        if selected {
          Image(systemName: "speaker.wave.2.fill").font(.system(size: 10))
        } else {
          Circle().fill(audible ? p.track(index) : p.secondary).frame(width: 7, height: 7)
        }
        Text(title == tr("Системный микрофон", "System microphone") ? tr("Микрофон", "Microphone") : title)
          .font(.system(size: 12, weight: .medium))
          .lineLimit(1).truncationMode(.tail)
      }
      .foregroundStyle(audible ? p.track(index) : p.secondary)
      .frame(maxWidth: .infinity, minHeight: height, alignment: .leading)
      .contentShape(Rectangle())
    }
    .buttonStyle(StudioPress())
    .accessibilityAddTraits(selected ? .isSelected : [])
    .help(action).accessibilityLabel(action)
    .disabled(job.wavProgress != nil)
  }

  private func position(_ x: CGFloat, _ width: CGFloat) -> Int {
    Int((min(1, max(0, x / width)) * CGFloat(duration)).rounded())
  }

  private func adjust(_ offset: Int) {
    let ms = min(duration, max(0, time + offset))
    job.seek(ms, play: job.playing && ms < duration)
  }
}

/// The source provides a bounded peak summary. Reduce it once for each
/// geometry, theme and solo selection. A silent bin stays on the baseline.
private struct StudioWaveform: View, Equatable {
  let rows: [[UInt8]]
  let duration: Int
  let expanded: Bool
  let solo: Int
  @Environment(\.colorScheme) private var scheme
  @Environment(\.colorSchemeContrast) private var contrast
  private var p: PulsePalette { PulsePalette(scheme) }

  nonisolated static func == (lhs: StudioWaveform, rhs: StudioWaveform) -> Bool {
    lhs.solo == rhs.solo && lhs.duration == rhs.duration &&
      lhs.expanded == rhs.expanded && lhs.rows == rhs.rows
  }

  var body: some View {
    Canvas { context, size in
      let w = size.width, h = size.height - (expanded ? 18 : 0)
      guard w > 0, h > 0, !rows.isEmpty else { return }
      let rowHeight = h / CGFloat(rows.count)
      if expanded { ruler(&context, width: w, height: h) }

      let columns = max(1, Int(w / (expanded ? 3.1 : 2.8)))
      let step = w / CGFloat(columns)
      let stroke = StrokeStyle(lineWidth: min(2.15, step * 0.66), lineCap: .round)
      let span = max(0, rowHeight - (expanded ? 5 : 1))
      for (track, levels) in rows.enumerated() where !levels.isEmpty {
        let mid = (CGFloat(track) + 0.5) * rowHeight
        let muted = solo >= 0 && solo != track
        let color = muted ? p.secondary : p.track(track)
        var signal = Path(), silence = Path()
        for i in 0..<columns {
          let first = i * levels.count / columns
          let end = max(first + 1, (i + 1) * levels.count / columns)
          let peak = levels[first..<end].max() ?? 0
          let x = (CGFloat(i) + 0.5) * step
          if peak == 0 {
            silence.move(to: CGPoint(x: x, y: mid))
            silence.addLine(to: CGPoint(x: x, y: mid))
          } else {
            let half = max(0, (span * CGFloat(peak) / 255 - stroke.lineWidth) / 2)
            signal.move(to: CGPoint(x: x, y: mid - half))
            signal.addLine(to: CGPoint(x: x, y: mid + half))
          }
        }
        let strong = contrast == .increased
        let alpha = muted ? (strong ? 0.78 : 0.46) : 1.0
        context.stroke(silence, with: .color(color.opacity(alpha * (strong ? 0.85 : 0.53))),
                       style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
        context.stroke(signal, with: .color(color.opacity(alpha)), style: stroke)
      }
    }
  }

  private func ruler(_ context: inout GraphicsContext, width: CGFloat, height: CGFloat) {
    let divisions = duration < 4000 ? 1 : 4
    for i in 0...divisions {
      let x = width * CGFloat(i) / CGFloat(divisions)
      context.fill(Path(CGRect(x: min(x, width - 1), y: 0, width: 1, height: height)),
                   with: .color(p.secondary.opacity(0.17)))
      let stamp = StudioSnapshot.timestamp(duration * i / divisions)
      let text = Text(duration < 3_600_000 ? String(stamp.suffix(5)) : stamp)
        .font(.system(size: 10, weight: .medium, design: .monospaced)).foregroundColor(p.secondary)
      context.draw(text, at: CGPoint(x: x, y: height + 9),
                   anchor: i == 0 ? .leading : (i == divisions ? .trailing : .center))
    }
  }
}

/// A native hit surface keeps the drag alive when the search field hands
/// focus to the timeline. SwiftUI owns the keyboard and VoiceOver actions.
private struct StudioScrubber: NSViewRepresentable {
  let change: (CGFloat, Bool) -> Void
  let commit: (CGFloat?) -> Void

  final class Surface: NSView {
    var change: ((CGFloat, Bool) -> Void)?
    var commit: ((CGFloat?) -> Void)?
    private var tracking = false

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) {
      tracking = true
      change?(convert(event.locationInWindow, from: nil).x, true)
    }
    override func mouseDragged(with event: NSEvent) {
      if tracking { change?(convert(event.locationInWindow, from: nil).x, false) }
    }
    override func mouseUp(with event: NSEvent) {
      guard tracking else { return }
      tracking = false
      // Closing Studio during a drag must not restart playback.
      let visible = window?.isVisible == true && !isHiddenOrHasHiddenAncestor
      commit?(visible ? convert(event.locationInWindow, from: nil).x : nil)
    }
  }

  func makeNSView(context: Context) -> Surface { Surface() }
  func updateNSView(_ view: Surface, context: Context) {
    view.change = change
    view.commit = commit
  }
}

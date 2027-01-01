import Core
import SwiftUI

/// One draw per change in real samples. The static ribbon belongs to the
/// ready state only. Pausing retains the waveform and silence has no height.
private struct StudioSignal: View {
  let levels: [Int]
  let idle: Bool
  let paused: Bool
  var compact = false
  @Environment(\.accessibilityReduceMotion) private var still
  @Environment(\.colorSchemeContrast) private var contrast

  private static let gradient = Gradient(colors: [
    PulsePalette.sea, Color(rgb: 0x81E6FA), Color(rgb: 0xCAB0FF), PulsePalette.pink,
  ])

  var body: some View {
    Canvas { context, size in
      let w = size.width, h = size.height
      guard w > 2, h > 2 else { return }
      let clear = contrast == .increased
      let ink = clear ? GraphicsContext.Shading.color(.white) : .linearGradient(
        Self.gradient, startPoint: .zero, endPoint: CGPoint(x: w, y: 0))
      if idle {
        ribbon(&context, ink, w, h)
      } else if still {
        // Keep the level legible without moving the history across the window.
        let amount = paused ? 0 : CGFloat(min(100, max(0, levels.last ?? 0))) / 100
        let rect = CGRect(x: 0, y: h * 0.42, width: w, height: h * 0.16)
        let bar = Path(roundedRect: rect, cornerRadius: rect.height / 2)
        context.fill(bar, with: .color(.white.opacity(0.19)))
        context.clip(to: Path(CGRect(x: 0, y: 0, width: w * amount, height: h)))
        context.fill(bar, with: ink)
      } else {
        history(&context, ink, w, h, simple: compact || clear)
      }
    }
    .accessibilityHidden(true)
  }

  private func ribbon(_ context: inout GraphicsContext, _ ink: GraphicsContext.Shading,
                      _ w: CGFloat, _ h: CGFloat) {
    // Interweave Bézier strands using the same colour stops as the live signal.
    for strand in 0...13 {
      let f = CGFloat(strand) / 13
      var path = Path()
      path.move(to: CGPoint(x: 0, y: h * 0.52))
      path.addCurve(to: CGPoint(x: 0.42 * w, y: h * (0.38 + 0.30 * f)),
                    control1: CGPoint(x: 0.16 * w, y: h * (0.56 + 0.27 * f)),
                    control2: CGPoint(x: 0.22 * w, y: h * (0.95 - 1.08 * f)))
      path.addCurve(to: CGPoint(x: 0.72 * w, y: h * 0.50),
                    control1: CGPoint(x: 0.53 * w, y: h * (-0.19 + 1.44 * f)),
                    control2: CGPoint(x: 0.63 * w, y: h * (0.03 + 0.72 * f)))
      path.addCurve(to: CGPoint(x: w, y: h * 0.49),
                    control1: CGPoint(x: 0.84 * w, y: h * (1.21 - 1.06 * f)),
                    control2: CGPoint(x: 0.90 * w, y: h * (0.21 + 0.25 * f)))
      context.opacity = 0.34 + 0.57 * abs(2 * f - 1)
      context.stroke(path, with: ink, lineWidth: 1)
    }
  }

  private func history(_ context: inout GraphicsContext, _ ink: GraphicsContext.Shading,
                       _ w: CGFloat, _ h: CGFloat, simple: Bool) {
    // At narrow widths use the maximum of each time bin. A short peak
    // stays visible and the entire history still spans the same time.
    let samples = compact ? 7 : 80
    let count = min(samples, max(1, Int(w / 4)))
    let step = w / CGFloat(count), middle = h / 2
    let width = min(4, step * (simple ? 0.63 : 0.58))
    let strength = paused && contrast != .increased ? 0.55 : 1.0
    var marks = Path(), silence = Path(), contour = Path()
    var previous = CGPoint(x: 0, y: middle)
    contour.move(to: previous)
    for column in 0..<count {
      let first = levels.count - samples + column * samples / count
      let end = levels.count - samples + (column + 1) * samples / count
      var level = 0
      for i in first..<end where i >= 0 { level = max(level, min(100, levels[i])) }
      let x = (CGFloat(column) + 0.5) * step
      let radius = CGFloat(level) * h * 0.0045
      if level > 0 {
        let half = max(0, radius - width / 2)
        marks.move(to: CGPoint(x: x, y: middle - half))
        marks.addLine(to: CGPoint(x: x, y: middle + half))
      } else {
        silence.move(to: CGPoint(x: x, y: middle))
        silence.addLine(to: CGPoint(x: x, y: middle))
      }
      if !simple {
        let tip = CGPoint(x: x, y: middle - radius * 0.93)
        let midpoint = CGPoint(x: (previous.x + x) / 2, y: (previous.y + tip.y) / 2)
        contour.addQuadCurve(to: midpoint, control: previous)
        previous = tip
      }
    }
    context.opacity = strength * 0.46
    context.stroke(silence, with: ink, style: StrokeStyle(lineWidth: min(2, width), lineCap: .round))
    guard !marks.isEmpty else { return }
    if !simple {
      contour.addQuadCurve(to: CGPoint(x: w, y: middle), control: previous)
      let mirror = CGAffineTransform(a: 1, b: 0, c: 0, d: -1, tx: 0, ty: h)
      let upper = contour
      contour.addPath(upper, transform: mirror)
      context.opacity = strength * 0.18
      context.fill(contour, with: ink)
      context.opacity = strength * 0.20
      context.stroke(contour, with: ink, lineWidth: 1)
      context.opacity = strength * 0.09
      context.stroke(marks, with: ink, style: StrokeStyle(lineWidth: width + 2, lineCap: .round))
    }
    context.opacity = strength
    context.stroke(marks, with: ink, style: StrokeStyle(lineWidth: width, lineCap: .round))
  }
}

struct StudioTransportPanel: View {
  @Environment(\.accessibilityReduceTransparency) private var solid
  @Environment(\.colorSchemeContrast) private var contrast
  var radius: CGFloat = 24

  var body: some View {
    let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
    let flat = solid || contrast == .increased
    shape.fill(PulsePalette.plum)
      .overlay {
        if !flat {
          ZStack {
            LinearGradient(colors: [Color(rgb: 0x211D3C), Color(rgb: 0x18243D), Color(rgb: 0x34203F)],
                           startPoint: .leading, endPoint: .trailing)
            EllipticalGradient(colors: [Color(rgb: 0x296979).opacity(0.75), .clear],
                               center: .init(x: 0.31, y: 1.48), endRadiusFraction: 0.93)
            EllipticalGradient(colors: [Color(rgb: 0x6F52B3).opacity(0.60), .clear],
                               center: .init(x: 0.56, y: -0.55), endRadiusFraction: 1.07)
            EllipticalGradient(colors: [Color(rgb: 0xA93F78).opacity(0.45), .clear],
                               center: .init(x: 0.99, y: 1.1), endRadiusFraction: 0.72)
          }.clipShape(shape)
        }
      }
      .overlay {
        shape.strokeBorder(LinearGradient(colors: [.white.opacity(flat ? 0.6 : 0.36),
          .white.opacity(0.08), .white.opacity(0.21)], startPoint: .topLeading, endPoint: .bottomTrailing))
      }
      .shadow(color: .black.opacity(flat ? 0 : 0.12), radius: 9, y: 5)
      .allowsHitTesting(false)
  }
}

/// The transition is local to the pressed control. It is never attached to
/// a stream of samples, a playback clock or the transcript.
struct StudioTransportIcon: View {
  let name: String
  @Environment(\.accessibilityReduceMotion) private var still

  var body: some View {
    Image(systemName: name)
      .contentTransition(still ? .identity : .symbolEffect(.replace))
      .animation(still ? nil : .easeOut(duration: 0.16), value: name)
      .accessibilityHidden(true)
  }
}

struct StudioLiveSignal: View {
  @ObservedObject var job: StudioJob
  var compact = false
  var body: some View {
    StudioSignal(levels: job.levels, idle: !compact && !job.running && !job.snapshot.done,
                 paused: job.snapshot.paused, compact: compact)
  }
}

struct StudioTransport: View {
  @ObservedObject var job: StudioJob

  var body: some View {
    StudioTransportFace(job: job, seconds: job.snapshot.durationMs / 1000, activity: job.activity,
                        paused: job.snapshot.paused, running: job.running, preparing: job.preparingAudio,
                        capturing: job.capturing, stopping: job.stopping, saving: job.saving)
  }
}

/// The clock changes once a second. Keep the glass and transport controls
/// out of the signal's faster update path.
private struct StudioTransportFace: View {
  let job: StudioJob
  let seconds: Int
  let activity: String
  let paused, running, preparing, capturing, stopping, saving: Bool
  private var action: String {
    if preparing { return tr("Отмена", "Cancel") }
    if running { return tr("Стоп", "Stop") }
    return job.page == .record ? tr("Записать", "Record") : tr("Начать", "Start")
  }
  var body: some View {
    let button = RoundedRectangle(cornerRadius: 22, style: .continuous)
    HStack(spacing: 18) {
      VStack(alignment: .leading, spacing: 4) {
        HStack(spacing: 10) {
          StudioLamp(color: capturing && !paused ? PulsePalette.pink : PulsePalette.sea)
          Text(activity).font(.system(size: 12, weight: .semibold))
        }
        .lineLimit(1).padding(.leading, 5)
        Text(StudioSnapshot.timestamp(seconds * 1000))
          .font(.system(size: 32, weight: .semibold, design: .rounded))
          .monospacedDigit().tracking(0.25).fixedSize()
      }
      .foregroundStyle(.white)
      .frame(minWidth: 155, alignment: .leading)
      StudioLiveSignal(job: job)
        .frame(height: 64)
      if running {
        let title = paused ? tr("Продолжить", "Resume") : tr("Пауза", "Pause")
        Button(action: job.pause) {
          StudioTransportIcon(name: paused ? "play.fill" : "pause.fill")
            .font(.system(size: 15, weight: .semibold))
            .frame(width: 40, height: 40).foregroundStyle(.white)
            .background(Color(rgb: 0x343350).opacity(0.86), in: Circle())
            .studioGlass(20, interactive: true, tint: Color(rgb: 0x403D63))
        }
        .buttonStyle(StudioPress())
        .disabled(!capturing)
        .help(title).accessibilityLabel(title)
      }
      Button(action: running ? job.stop : job.start) {
        HStack(spacing: 7) {
          if stopping { ProgressView().controlSize(.small) }
          else {
            StudioTransportIcon(name: preparing ? "xmark" : running ? "stop.fill"
                                  : (job.page == .record ? "record.circle.fill" : "captions.bubble.fill"))
              .font(.system(size: 16, weight: .medium))
          }
          Text(action)
            .font(.system(size: 14, weight: .semibold))
        }
        .frame(width: running ? 102 : 132, height: 43)
        .foregroundStyle(PulsePalette.plum)
        .background(LinearGradient(colors: [Color(rgb: 0xFFB4C6), Color(rgb: 0xFF87AC)],
                                   startPoint: .top, endPoint: .bottom), in: button)
        .studioGlass(22, interactive: true, tint: PulsePalette.pink)
        .overlay { button.strokeBorder(.white.opacity(0.46)).allowsHitTesting(false) }
        .shadow(color: PulsePalette.pink.opacity(0.22), radius: 9, y: 3)
      }
      .buttonStyle(StudioPress()).disabled(stopping || saving)
      .keyboardShortcut(.return, modifiers: .command)
      .help("\(action) · \(preparing ? "Esc" : "⌘↩")")
    }
    .padding(.horizontal, 22)
    .frame(height: 100)
    .background { StudioTransportPanel() }
  }
}

struct StudioMixer: View {
  @ObservedObject var job: StudioJob
  @Environment(\.colorScheme) private var scheme
  private var p: PulsePalette { PulsePalette(scheme) }
  private var locked: Bool { job.running || job.saving }

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack(spacing: 12) {
        Text(tr("Источники", "Sources")).font(.system(size: 16, weight: .semibold)).foregroundStyle(p.ink)
        Spacer()
        if !job.running {
          Button(action: job.refresh) {
            Image(systemName: "arrow.clockwise")
              .font(.system(size: 14, weight: .medium))
              .frame(width: 28, height: 26)
          }
          .help(tr("Обновить список. Включи звук в нужном приложении.",
                   "Refresh the list. Play audio in the app you want to capture."))
          .accessibilityLabel(tr("Обновить источники звука", "Refresh audio sources"))
          if job.canSwapApps {
            Button(action: job.swapApps) {
              Label(tr("Поменять местами", "Swap apps"), systemImage: "arrow.up.arrow.down")
                .font(.system(size: 13, weight: .medium))
                .frame(height: 26)
            }
            .help(tr("Поменять дорожки приложений местами вместе с их настройками",
                     "Swap app tracks along with their settings"))
          } else if job.lanes.count < 3 && job.mayChooseApp && job.lanes.last?.source != nil {
            Button {
              guard !locked, job.lanes.count < 3, job.mayChooseApp else { return }
              job.lanes.append(.init(microphone: false, source: nil, language: .automatic))
              job.refresh()
            } label: {
              Label(tr("Приложение", "App"), systemImage: "plus")
                .font(.system(size: 13, weight: .medium))
                .frame(height: 26)
            }
            .accessibilityLabel(tr("Добавить приложение", "Add an app"))
            .help(tr("Добавить ещё одну дорожку приложения", "Add another app as a separate track"))
          }
        }
      }
      .frame(height: 26)
      .buttonStyle(StudioPress()).foregroundStyle(p.accent).disabled(locked)

      // The track id follows the order of the connected inputs, including
      // muted inputs. Empty source slots do not consume an id in the session.
      VStack(spacing: 0) {
        ForEach(Array(job.lanes.enumerated()), id: \.element.id) { index, lane in
          if !job.running || lane.source != nil {
            let track = job.trackIndex(before: index)
            if (job.running ? track : index) > 0 { Divider().padding(.leading, 56) }
            StudioSourceRow(job: job, lane: lane, index: index, track: track, lanes: job.lanes,
                            mics: job.mics, processes: job.processes, running: job.running,
                            saving: job.saving, capturing: job.capturing)
          }
        }
      }
      .padding(.vertical, 3).modifier(StudioCard())

      HStack(spacing: 24) {
        Toggle(tr("Перевод", "Translate"), isOn: $job.translate)
          .disabled(locked)
          .help(tr("Переводить русский на английский, английский на русский",
                   "Translate Russian to English and English to Russian"))
        Toggle(tr("Поверх окон", "Always on top"), isOn: $job.floating)
          .help(tr("Показывать субтитры в плавающем окне", "Show captions in a floating window"))
        Spacer(minLength: 4)
        if !OutputProcess.supported {
          Text(tr("Для звука приложений нужна macOS 14.2+", "App audio requires macOS 14.2+"))
            .foregroundStyle(p.warning).font(.caption)
        } else if job.lanes.contains(where: { $0.source == .system }) {
          Text(tr("Весь системный звук", "All system audio")).foregroundStyle(p.warning).font(.caption)
        }
      }
      .toggleStyle(.switch).controlSize(.small).font(.system(size: 13, weight: .medium))
      .padding(.top, 3)
    }
  }
}

/// The menus depend on the selection, not on every audio sample. Only the
/// small level meter below subscribes to the changing recording snapshot.
private struct StudioSourceRow: View {
  let job: StudioJob
  let lane: StudioLane
  let index: Int
  let track: Int
  let lanes: [StudioLane]
  let mics: [Microphone]
  let processes: [OutputProcess]
  let running: Bool
  let saving: Bool
  let capturing: Bool
  @Environment(\.colorScheme) private var scheme
  private var p: PulsePalette { PulsePalette(scheme) }
  private var connected: Bool { lane.source != nil }
  private var tint: Color { connected ? p.track(track) : p.secondary }
  private var title: String { lane.title(mics) }
  private var icon: String {
    if lane.microphone { return connected ? "mic.fill" : "mic.slash.fill" }
    return lane.source == .system ? "desktopcomputer" : "macwindow"
  }

  var body: some View {
    HStack(spacing: 13) {
      StudioSymbol(name: icon, color: tint)
      if running {
        Text(title).lineLimit(1).truncationMode(.middle)
          .frame(maxWidth: .infinity, alignment: .leading)
          .font(.system(size: 14, weight: .medium)).foregroundStyle(p.ink)
          .help(title)
        StudioMeter(job: job, lane: lane, tint: tint)
        gain
      } else {
        chooser
        if connected {
          gain
          StudioLanguage(language: Binding(
            get: { lane.language },
            set: { value in
              guard !job.running, !job.saving, job.lanes.indices.contains(index),
                    job.lanes[index].id == lane.id else { return }
              job.lanes[index].language = value
            }))
        }
        if lane.microphone || connected || index > 1 { disconnect }
      }
    }
    .padding(.horizontal, 13).frame(height: 48)
    .disabled(saving)
  }

  private var chooser: some View {
    Menu {
      if lane.microphone {
        choice(tr("Выключить микрофон", "Turn off microphone"), nil)
        Divider()
        choice(tr("Системный микрофон", "System microphone"), .microphone(""))
        ForEach(mics, id: \.uid) { mic in
          choice(mic.name, .microphone(mic.uid))
        }
      } else {
        choice(tr("Отключить", "Disconnect"), nil)
        Divider()
        let available = processes.filter { lane.allowsApp($0, in: lanes) }
        if available.isEmpty {
          Text(processes.isEmpty ? tr("Включи звук в приложении", "Play audio in an app")
                                 : tr("Нет других приложений", "No other apps"))
        }
        ForEach(available) { app in
          choice(app.title, .application(app))
        }
        Button(tr("Обновить список", "Refresh list"), action: job.refresh)
        Divider()
        choice(tr("Весь звук Mac", "All Mac audio"), .system)
      }
    } label: {
      HStack(spacing: 7) {
        Text(title).lineLimit(1).truncationMode(.middle)
          .font(.system(size: 14, weight: .medium)).foregroundStyle(connected ? p.ink : p.secondary)
        Image(systemName: "chevron.down").font(.system(size: 10, weight: .semibold))
          .foregroundStyle(p.secondary)
        Spacer(minLength: 1)
      }
      .frame(height: 34).contentShape(Rectangle())
    }
    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
    .disabled(!lane.microphone && !OutputProcess.supported)
    .help(title)
    .accessibilityLabel(lane.microphone ? tr("Микрофон", "Microphone") : tr("Звук приложения", "App audio"))
    .accessibilityValue(title)
    .frame(maxWidth: .infinity, alignment: .leading)
  }

  private var disconnect: some View {
    let hint: String
    if lane.microphone {
      hint = connected ? tr("Выключить микрофон", "Turn off microphone") : tr("Включить микрофон", "Turn on microphone")
    } else {
      hint = index > 1 ? tr("Убрать дорожку", "Remove track") : tr("Отключить источник", "Disconnect source")
    }
    return Button {
      guard !job.running, !job.saving, job.lanes.indices.contains(index),
            job.lanes[index].id == lane.id else { return }
      if lane.microphone { job.toggleMicrophone(index: index) }
      else if index > 1 { job.lanes.remove(at: index) }
      else { job.setSource(nil, index: index) }
    } label: {
      Image(systemName: lane.microphone ? "power" : "xmark")
        .font(.system(size: lane.microphone ? 14 : 12, weight: .semibold))
        .foregroundStyle(connected ? p.ink : p.secondary)
        .frame(width: 28, height: 28)
    }
    .buttonStyle(StudioPress()).accessibilityLabel(hint).help(hint)
  }

  private var gain: some View {
    let toggle = lane.muted ? tr("Вернуть звук дорожки", "Unmute track") : tr("Заглушить дорожку", "Mute track")
    return HStack(spacing: 9) {
      Menu {
        ForEach([25, 50, 75, 100, 125, 150, 200], id: \.self) { percent in
          Button { job.mix(index: index, percent: UInt16(percent), muted: lane.muted) } label: {
            if lane.percent == percent { Label("\(percent)%", systemImage: "checkmark") }
            else { Text("\(percent)%") }
          }
        }
      } label: {
        HStack(spacing: 4) {
          Text("\(lane.percent)%").font(.system(size: 12, weight: .semibold)).monospacedDigit()
          Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
        }
        .frame(width: 64, height: 28)
        .foregroundStyle(p.ink)
        .background(p.ink.opacity(0.055), in: Capsule())
      }
      .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
      .accessibilityLabel(tr("Уровень входа · ", "Input gain · ") + title)
      .accessibilityValue("\(lane.percent)%")
      .help(tr("Уровень входа в Studio. Выше 100% возможны искажения. Громкость устройства не изменится.",
               "Input gain in Studio. Levels above 100% can distort audio. Device volume stays unchanged."))
      Button {
        job.mix(index: index, percent: lane.percent, muted: !lane.muted)
      } label: {
        StudioTransportIcon(name: lane.muted ? "speaker.slash.fill" : "speaker.wave.2.fill")
          .font(.system(size: 13, weight: .medium))
          .foregroundStyle(lane.muted ? p.warning : tint)
          .frame(width: 28, height: 28)
          .background((lane.muted ? p.warning : tint).opacity(0.11), in: Circle())
      }
      .buttonStyle(StudioPress())
      .accessibilityLabel(toggle + " · " + title)
      .help(toggle + tr(". Источник останется подключён.", ". The source stays connected."))
    }.disabled(running && !capturing)
  }

  private func choice(_ name: String, _ source: StudioSource?) -> some View {
    Button {
      guard job.lanes.indices.contains(index), job.lanes[index].id == lane.id else { return }
      job.setSource(source, index: index)
    } label: {
      if StudioSource.sameSelection(lane.source, source) { Label(name, systemImage: "checkmark") }
      else { Text(name) }
    }
  }
}

private struct StudioMeter: View {
  @ObservedObject var job: StudioJob
  let lane: StudioLane
  let tint: Color
  @Environment(\.colorScheme) private var scheme

  private static let segments: Path = {
    var path = Path()
    for i in 0..<16 {
      path.addRoundedRect(in: CGRect(x: i * 7, y: 0, width: 4, height: 14),
                          cornerSize: CGSize(width: 2, height: 2))
    }
    return path
  }()

  var body: some View {
    let meter = job.meter(lane)
    let level = lane.muted ? 0 : min(100, max(0, meter?.level ?? 0))
    let unlit = PulsePalette(scheme).border
    Canvas { context, size in
      context.fill(Self.segments, with: .color(unlit))
      if level > 0 {
        let amount = size.width * CGFloat(level) / 100
        context.clip(to: Path(CGRect(x: 0, y: 0, width: amount, height: size.height)))
        context.fill(Self.segments, with: .color(tint))
      }
    }
    .frame(width: 109, height: 14)
    .accessibilityElement(children: .ignore).accessibilityLabel(tr("Уровень сигнала", "Signal level"))
    .accessibilityValue("\(level)%")
    .help(lane.muted ? tr("Дорожка заглушена", "Track muted")
          : tr("Уровень сигнала · \(level)%", "Signal level · \(level)%"))

    let detected = lane.language == .automatic ? meter?.language.flatMap(Language.init(rawValue:)) : nil
    StudioSpeechTag(language: detected ?? lane.language, detected: detected != nil, tint: tint)
  }
}

/// Keep the menu and gain controls independent of changes to the detected language.
private struct StudioSpeechTag: View {
  let language: Language
  let detected: Bool
  let tint: Color
  @Environment(\.colorScheme) private var scheme

  var body: some View {
    let p = PulsePalette(scheme)
    let label = detected ? tr("Определённый язык речи", "Detected speech language")
                         : tr("Язык речи", "Speech language")
    Text(language.shortName)
      .font(.system(size: 12, weight: .semibold, design: .rounded))
      .foregroundStyle(detected ? tint : p.secondary)
      .frame(width: 46, height: 24)
      .background(detected ? tint.opacity(0.1) : p.ink.opacity(0.065), in: Capsule())
      .accessibilityLabel(label).accessibilityValue(language.name)
      .help(label + " · " + language.name)
  }
}

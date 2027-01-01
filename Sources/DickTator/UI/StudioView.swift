import AppKit
import Core
import SwiftUI

struct StudioView: View {
  static let minimum = NSSize(width: 854, height: 636)
  static let ideal = NSSize(width: 990, height: 704)
  @ObservedObject var studio: StudioWorkspace
  @Environment(\.accessibilityReduceMotion) private var still
  @Namespace private var selection
  @State private var hovering: StudioPage?
  @Environment(\.colorScheme) private var theme
  private var p: PulsePalette { PulsePalette(theme) }

  var body: some View {
    HStack(spacing: 0) {
      rail
      if studio.page == .dictation {
        ScrollView {
          WelcomeView(status: studio.status, settings: studio.settings, embedded: true)
            .padding(.top, 22)
            .frame(maxWidth: .infinity)
        }
      } else if let job = studio.jobs[studio.page] {
        StudioDesk(job: job)
          .id(studio.page)
      }
    }
    .font(.system(size: 13))
    .foregroundStyle(p.ink)
    .tint(p.accent)
    .background { StudioBackdrop() }
    .frame(minWidth: Self.minimum.width, minHeight: Self.minimum.height)
    .dropDestination(for: URL.self) { urls, _ in
      guard urls.count == 1, urls[0].isFileURL else { return false }
      studio.openFiles(urls)
      return true
    }
  }

  private var rail: some View {
    VStack(alignment: .leading, spacing: 5) {
      HStack(spacing: 9) {
        Image(nsImage: PulseArt.icon).resizable().interpolation(.high).frame(width: 46, height: 46)
          .accessibilityHidden(true)
        Text("DickTator").font(.system(size: 20, weight: .bold)).tracking(-0.6)
      }
      .padding(.leading, 1).padding(.bottom, 19)
      ForEach(StudioPage.allCases, id: \.self) { page in
        if page == .dictation { Divider().padding(.vertical, 7).padding(.horizontal, 11) }
        let selected = studio.page == page
        let active = studio.jobs[page]?.running == true
        Button { studio.select(page) } label: {
          HStack(spacing: 11) {
            Image(systemName: page.symbol).font(.system(size: 16, weight: .medium))
              .symbolVariant(selected && page != .record ? .fill : .none)
              .frame(width: 21).accessibilityHidden(true)
            Text(page.title).font(.system(size: 14, weight: selected ? .semibold : .medium))
            Spacer(minLength: 1)
            if active {
              StudioLamp(color: p.accent, diameter: 7)
            }
          }
          .foregroundStyle(selected ? p.accent : p.ink)
          .padding(.horizontal, 13).frame(height: 42)
          .background {
            if selected {
              Capsule().fill(p.current)
                .overlay { Capsule().strokeBorder(p.rim) }
                .shadow(color: p.accent.opacity(0.10), radius: 5, y: 2)
                .matchedGeometryEffect(id: "selected-page", in: selection)
            } else if hovering == page {
              Capsule().fill(p.ink.opacity(0.055))
            }
          }
          .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .onHover { inside in
          if inside { hovering = page }
          else if hovering == page { hovering = nil }
        }
        .accessibilityValue(active ? tr("Активно", "Active") : "")
        .accessibilityAddTraits(selected ? .isSelected : [])
        .keyboardShortcut(key(page), modifiers: [.command])
        .help("\(page.title) · ⌘\(String(key(page).character))")
      }
      Spacer(minLength: 12)
      HStack(spacing: 9) {
        StudioSymbol(name: "lock.shield.fill", color: p.mint, size: 29)
        Text(tr("На устройстве", "On device")).fontWeight(.semibold).foregroundStyle(p.mint)
      }
      .help(tr("Аудио, распознавание и перевод остаются на компьютере.",
               "Audio, transcription and translation stay on your computer."))
      .padding(.horizontal, 7).padding(.bottom, 8)
      Divider().padding(.horizontal, 7)
      Button(action: studio.showDictation) {
        Label(tr("Компактный вид", "Compact view"), systemImage: "rectangle.compress.vertical")
          .font(.system(size: 13, weight: .medium))
          .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 10)
      }
      .buttonStyle(StudioPress()).foregroundStyle(p.secondary).padding(.horizontal, 9)
      .help(tr("Открыть компактное окно диктовки. Запись продолжится.",
               "Open the compact dictation window. Recording continues."))
    }
    .animation(still ? nil : .snappy(duration: 0.23, extraBounce: 0.05), value: studio.page)
    .animation(still ? nil : .easeOut(duration: 0.11), value: hovering)
    .padding(.horizontal, 10).padding(.top, 12).padding(.bottom, 9)
    .frame(width: 190)
    .background(p.rail.opacity(p.dark ? 0.38 : 0.3), in: RoundedRectangle(cornerRadius: 28))
    .studioGlass(28)
    .overlay {
      RoundedRectangle(cornerRadius: 28, style: .continuous).strokeBorder(p.rim).allowsHitTesting(false)
    }
    .padding(.vertical, 12).padding(.leading, 12)
  }
  private func key(_ page: StudioPage) -> KeyEquivalent {
    switch page {
    case .record: return "1"
    case .live: return "2"
    case .file: return "3"
    case .text: return "4"
    case .dictation: return "5"
    }
  }
}

struct StudioDesk: View {
  @ObservedObject var job: StudioJob
  @Environment(\.colorScheme) private var theme
  private var p: PulsePalette { PulsePalette(theme) }
  @State private var targeting = false
  @FocusState private var inputFocused: Bool
  @Environment(\.accessibilityReduceMotion) private var still
  @State private var hovering = false
  private var locked: Bool { job.running || job.saving }

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack(alignment: .center, spacing: 8) {
        VStack(alignment: .leading, spacing: 5) {
          Text(job.page.title).font(.system(size: 27, weight: .bold)).tracking(-0.65)
          if job.expanded, let name = job.fileLabel {
            Text(name + "  ·  " + StudioSnapshot.timestamp(job.snapshot.durationMs))
              .font(.system(size: 13)).foregroundStyle(p.secondary)
              .lineLimit(1).truncationMode(.middle).help(name)
          }
        }
        Spacer(minLength: 0)
        if job.page == .record && !job.expanded {
          Button(action: job.setOutputFolder) {
            Label(job.output.lastPathComponent.isEmpty ? tr("Папка", "Folder") : job.output.lastPathComponent,
                  systemImage: "folder.fill")
              .truncationMode(.middle).frame(maxWidth: 142)
          }
          .buttonStyle(PulseButton(compact: true)).disabled(locked)
          .help(tr("Папка записи · ", "Recording folder · ") + job.output.path)
          .accessibilityLabel(tr("Папка записи · ", "Recording folder · ") + job.output.lastPathComponent)
        }
      }
      .frame(minHeight: 40)
      if !job.expanded {
        if job.page.streams {
          StudioTransport(job: job)
          StudioMixer(job: job)
        } else if job.page == .file { fileInput }
        else { textInput }
      }
      if let text = job.feedback { feedback(text) }
      StudioResult(job: job)
    }
    .padding(.horizontal, 24).padding(.top, 23).padding(.bottom, 24)
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
  }

  private func feedback(_ text: String) -> some View {
    HStack(spacing: 8) {
      Image(systemName: job.confirmed ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
      Text(text)
        .fixedSize(horizontal: false, vertical: true).font(.system(size: 12, weight: .medium))
      Spacer(minLength: 0)
      if job.confirmed && job.wavFolder != nil {
        Button(tr("Открыть папку WAV", "Open WAV folder"), action: job.showWavFolder)
          .buttonStyle(.plain).foregroundStyle(p.accent).font(.system(size: 12, weight: .medium))
      }
      if job.needsMicrophonePermission && !PermissionManager.microphone {
        Button(tr("Настройки", "Settings"), action: PermissionManager.requestMic)
          .buttonStyle(PulseButton(compact: true))
      }
      Button(action: job.dismissFeedback) {
        Image(systemName: "xmark").frame(width: 18, height: 18)
      }
      .buttonStyle(.plain).accessibilityLabel(tr("Закрыть сообщение", "Dismiss message"))
    }
    .foregroundStyle(job.confirmed ? p.mint : p.warning)
  }

  private var fileDetail: String {
    if job.file == nil {
      return tr("Аудио · Видео · Субтитры · Проекты", "Audio · Video · Subtitles · Projects")
    }
    if job.probing { return tr("Ищу аудиодорожки…", "Finding audio tracks…") }
    return tr("Выбрать другой файл", "Choose another file")
  }

  private var fileInput: some View {
    let prompt = targeting ? tr("Отпусти файл", "Drop to open") : tr("Выбрать файл", "Choose a file")
    return VStack(spacing: 14) {
      Button(action: job.chooseAudio) {
        VStack(spacing: 8) {
          dropSymbol
          Text(job.fileLabel ?? prompt)
            .font(.system(size: 16, weight: .semibold)).lineLimit(1).truncationMode(.middle)
          Text(fileDetail).foregroundStyle(p.secondary)
        }
        .frame(maxWidth: .infinity).padding(20)
        .background(p.current.opacity(targeting ? 0.92 : hovering && !locked ? 0.28 : 0),
                    in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .modifier(StudioCard())
        .overlay {
          RoundedRectangle(cornerRadius: 15, style: .continuous)
            .strokeBorder(p.accent.opacity(targeting ? 1 : hovering && !locked ? 0.6 : 0.33),
                          style: .init(lineWidth: 1.25, lineCap: .round, dash: [5, 5]))
            .padding(6).allowsHitTesting(false)
        }
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain).disabled(locked)
      .help(job.fileLabel ?? tr(
        "Выбери или перетащи WAV, MP3, M4A, MP4, MKV, FLAC, OGG, Opus, WebM, SRT, VTT или .dicktator",
        "Choose or drop a WAV, MP3, M4A, MP4, MKV, FLAC, OGG, Opus, WebM, SRT, VTT or .dicktator file"))
      .onHover { hovering = $0 }
      .animation(still ? nil : .easeOut(duration: 0.15), value: hovering)
      .animation(still ? nil : .snappy(duration: 0.2), value: targeting)
      .dropDestination(for: URL.self) { urls, _ in
        guard urls.count == 1, let url = urls.first, !locked else { return false }
        job.selectAudio(url)
        return true
      } isTargeted: { targeting = $0 }
      if job.mediaTracks.count > 1 {
        HStack(spacing: 14) {
          let track = tr("Звук файла", "Audio track")
          Text(track).fontWeight(.medium)
          Picker(track, selection: Binding(get: { job.selectedTrack },
                 set: { if let id = $0 { job.chooseTrack(id) } })) {
            Text(tr("Выбери дорожку для распознавания", "Choose a track to transcribe"))
              .tag(UInt32?.none).disabled(true)
            ForEach(job.mediaTracks) { stream in
              Text(stream.displayLabel).tag(Optional(stream.id))
            }
          }
          .labelsHidden().disabled(locked)
          .help(tr("Распознавание и прослушивание используют только выбранную дорожку",
                   "Transcription and playback use the selected track only"))
        }
      }
      HStack(spacing: 14) {
        if job.isProject {
          Label(tr("Проект DickTator", "DickTator project"), systemImage: "waveform.path")
          Text(tr("Без повторного распознавания", "Open without transcribing again")).foregroundStyle(p.secondary)
        } else {
          Text(job.isSubtitle ? tr("Язык текста", "Text language") : tr("Язык речи", "Speech language")).fontWeight(.medium)
          StudioLanguage(language: $job.language, options: job.languageOptions).disabled(locked)
          Toggle(tr("Перевод", "Translate"), isOn: $job.translate).toggleStyle(.switch).controlSize(.small)
            .disabled(locked)
        }
        Spacer()
        action
      }
    }
  }

  private var dropSymbol: some View {
    let open = (hovering || targeting) && !locked && !still
    let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
    return ZStack {
      ForEach([-1, 1], id: \.self) { side in
        let direction = CGFloat(side)
        let color = side < 0 ? p.violet : p.mint
        shape.fill(color.opacity(0.18))
          .overlay { shape.strokeBorder(color.opacity(0.32)) }
          .frame(width: 31, height: 36)
          .rotationEffect(.degrees(Double(side) * (open ? 23 : 13)))
          .offset(x: direction * (open ? 14 : 9), y: 3)
      }
      Image(systemName: job.file == nil ? "arrow.down" :
              job.isSubtitle ? "captions.bubble" : "waveform")
        .font(.system(size: 18, weight: .semibold)).foregroundStyle(p.onAccent)
        .frame(width: 34, height: 39)
        .background(p.accent.gradient, in: shape)
        .overlay { shape.strokeBorder(p.rim) }
        .shadow(color: p.accent.opacity(0.21), radius: 5, y: 3)
        .offset(y: open ? -4 : -1)
    }
    .frame(height: 49)
    .accessibilityHidden(true)
  }

  private var textInput: some View {
    VStack(alignment: .leading, spacing: 13) {
      HStack(spacing: 12) {
        let swap = tr("Поменять языки местами", "Swap languages")
        let target: Language = job.language == .russian ? .english : .russian
        Text(job.language.name).font(.system(size: 15, weight: .semibold))
        Button(action: job.swap) {
          Image(systemName: "arrow.left.arrow.right").fontWeight(.semibold).frame(width: 26)
        }
        .buttonStyle(PulseButton(compact: true)).disabled(locked)
        .help(swap).accessibilityLabel(swap)
        Text(target.name).font(.system(size: 15, weight: .semibold))
        Toggle(tr("Авто", "Auto"), isOn: $job.automaticLanguage)
          .toggleStyle(.switch).controlSize(.small).disabled(locked)
          .help(tr("Определять направление перевода по введённому тексту",
                   "Detect the language of the original text"))
          .accessibilityLabel(tr("Автоматический выбор языка текста", "Detect text language automatically"))
        Spacer()
        if !job.input.isEmpty {
          Button(tr("Очистить", "Clear")) { job.input = ""; job.clear() }
            .buttonStyle(.plain).foregroundStyle(p.secondary).disabled(locked)
        }
        action
      }
      ZStack(alignment: .topLeading) {
        if job.input.isEmpty { Text(tr("Введи текст…", "Enter text…")).padding(.leading, 5).foregroundStyle(p.secondary) }
        TextEditor(text: $job.input)
          .scrollContentBackground(.hidden)
          .disabled(locked)
          .focused($inputFocused)
          .accessibilityLabel(tr("Исходный текст", "Source text"))
          .onChange(of: job.input) {
            if !job.running && job.snapshot.done { job.clear() }
          }
      }
      .font(.system(size: 16)).lineSpacing(3)
      .padding(15).frame(minHeight: 118, idealHeight: 166, maxHeight: 300)
      .modifier(StudioCard())
      .overlay {
        if inputFocused { RoundedRectangle(cornerRadius: 20, style: .continuous).strokeBorder(p.accent, lineWidth: 1.5) }
      }
    }
  }

  @ViewBuilder private var action: some View {
    if job.running {
      HStack(spacing: 9) {
        if let value = job.snapshot.progress {
          Text("\(value)%").monospacedDigit().foregroundStyle(p.secondary)
        } else { ProgressView().controlSize(.small) }
        Button(tr("Отмена", "Cancel"), action: job.stop)
          .buttonStyle(PulseButton()).disabled(job.stopping)
          .keyboardShortcut(.return, modifiers: .command)
      }
    } else {
      Button(job.actionTitle, action: job.start)
        .buttonStyle(PulseButton(primary: true))
        .disabled(job.saving || (job.page == .file ? !job.canProcessFile
          : job.input.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty))
        .keyboardShortcut(.return, modifiers: .command)
    }
  }
}

struct StudioLanguage: View {
  @Binding var language: Language
  var large = false
  var options = Language.allCases
  private var subject: String {
    options.contains(.automatic) ? tr("Язык речи", "Speech language") : tr("Язык текста", "Text language")
  }

  private func hint(_ option: Language) -> String {
    if option == .automatic {
      return tr("Определять русский и английский по ходу разговора",
                "Detect Russian and English as the conversation switches languages")
    }
    if options.contains(.automatic) {
      return option == .russian
        ? tr("Распознавать речь только на русском", "Keep speech recognition in Russian")
        : tr("Распознавать речь только на английском", "Keep speech recognition in English")
    }
    return subject + " · " + option.name
  }
  @Namespace private var selection
  @Environment(\.colorScheme) private var theme
  @Environment(\.accessibilityReduceMotion) private var still
  @Environment(\.isEnabled) private var enabled
  var body: some View {
    let p = PulsePalette(theme)
    HStack(spacing: 1) {
      ForEach(options, id: \.rawValue) { option in
        let selected = option == language
        let width: CGFloat = option == .automatic ? (large ? 52 : 46) : (large ? 39 : 34)
        Button { language = option } label: {
          Text(option.shortName)
            .font(.system(size: large ? 13 : 12, weight: .semibold, design: .rounded))
            .frame(width: width, height: large ? 28 : 24)
            .foregroundStyle(selected ? p.onAccent : p.secondary)
            .background {
              if selected {
                Capsule().fill(enabled ? p.accent : p.secondary)
                  .matchedGeometryEffect(id: "language", in: selection)
              }
            }
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .help(hint(option))
        .accessibilityLabel(option == .automatic ? hint(option) : option.name)
        .accessibilityAddTraits(selected ? .isSelected : [])
      }
    }
    .padding(3)
    .background(p.ink.opacity(0.075), in: Capsule())
    .overlay { Capsule().strokeBorder(p.ink.opacity(0.06)).allowsHitTesting(false) }
    .animation(still ? nil : .snappy(duration: 0.19), value: language)
    .accessibilityElement(children: .contain).accessibilityLabel(subject)
    .accessibilityValue(language.name)
  }
}

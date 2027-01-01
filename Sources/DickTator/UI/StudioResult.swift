import AppKit
import Core
import SwiftUI

private extension StudioJob {
  var mutedInputs: Bool {
    page.streams && lanes.contains { $0.source != nil } &&
      lanes.allSatisfy { $0.source == nil || $0.muted }
  }
}

struct StudioResult: View {
  @ObservedObject var job: StudioJob
  @Environment(\.colorScheme) private var theme
  private var p: PulsePalette { PulsePalette(theme) }
  private var isText: Bool { job.page == .text }
  private var cues: [StudioSnapshot.Cue] {
    job.running ? job.snapshot.recent : job.history
  }
  // A local import publishes its last few cues while decoding the full
  // history. Opening at that tail first makes the transcript jump.
  private var opening: Bool {
    job.running && (job.isProject || (job.isSubtitle && !job.translate))
  }
  private var hasDraft: Bool { job.snapshot.meters.contains { !$0.draft.isEmpty } }

  var body: some View {
    if let i = job.editing, job.history.indices.contains(i),
       job.tracks.indices.contains(job.history[i].track) {
      StudioEditor(job: job, index: i, cue: job.history[i], track: job.tracks[job.history[i].track])
    } else {
      ScrollViewReader { scroller in result(scroller) }
    }
  }

  private func result(_ scroller: ScrollViewProxy) -> some View {
    VStack(spacing: 0) {
      if !opening, job.hasResult || job.snapshot.done || job.expanded || hasDraft {
        header
      }
      if job.expanded && job.hasResult {
        StudioSearch(job: job) { row in
          scroller.scrollTo(row, anchor: .center)
        }
      }
      if job.reviewable {
        StudioReview(job: job)
      }
      if opening || ((cues.isEmpty || job.matches?.isEmpty == true) && !hasDraft) {
        placeholder
      } else if isText {
        ScrollView {
          Text(cues.map(\.translated).joined())
            .font(.system(size: 16)).lineSpacing(4).textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 17).padding(.top, 5).padding(.bottom, 15)
        }
      } else {
        transcript(scroller)
      }
    }
    .frame(maxWidth: .infinity, minHeight: 108, maxHeight: .infinity)
    .modifier(StudioCard())
  }

  private var header: some View {
    HStack(spacing: 11) {
      Text(isText ? tr("Перевод", "Translation") : tr("Расшифровка", "Transcript"))
        .font(.system(size: 15, weight: .semibold))
      if job.running && job.snapshot.loading { ProgressView().controlSize(.small) }
      Spacer(minLength: 0)
      if job.hasResult {
        if !isText { copy(false) }
        if job.hasTranslation { copy(true) }
      }
      if !job.running {
        if job.snapshot.folder != nil {
          Button(action: job.openResult) {
            Label(tr("Открыть папку", "Open folder"), systemImage: "folder")
          }.buttonStyle(PulseButton(compact: true))
        } else if job.hasResult {
          Button(action: job.export) {
            Label(job.saving && job.wavProgress == nil ? tr("Сохраняю…", "Saving…") : tr("Сохранить", "Save"),
                  systemImage: "square.and.arrow.down")
          }.buttonStyle(PulseButton(compact: true)).disabled(job.saving)
            .help(isText ? tr("Экспорт оригинала и перевода в TXT", "Export the original and translation as TXT")
                         : tr("Экспорт TXT, SRT и WebVTT", "Export TXT, SRT and WebVTT"))
        }
        if !isText && job.snapshot.done && (job.hasResult || job.reviewable) {
          if job.expanded {
            let collapse = tr("Свернуть расшифровку", "Collapse transcript")
            Button(action: job.collapse) {
              Image(systemName: "arrow.down.right.and.arrow.up.left").frame(width: 26, height: 28)
            }
            .buttonStyle(StudioPress()).keyboardShortcut(.cancelAction)
            .help(collapse + " · Esc").accessibilityLabel(collapse)
          } else {
            let expand = tr("Развернуть и найти фразу", "Expand transcript and find a phrase")
            Button(action: job.expand) {
              Image(systemName: "arrow.up.left.and.arrow.down.right").frame(width: 26, height: 28)
            }
            .buttonStyle(StudioPress()).keyboardShortcut("f", modifiers: .command)
            .help(expand + " · ⌘F").accessibilityLabel(expand)
          }
        }
        if job.snapshot.done {
          Button(action: job.clear) {
            Image(systemName: "xmark").frame(width: 26, height: 28)
          }.buttonStyle(StudioPress()).disabled(job.saving)
            .help(tr("Очистить результат в окне", "Clear the result in this window"))
            .accessibilityLabel(tr("Очистить результат", "Clear result"))
        }
      }
    }
    .padding(.leading, 17).padding(.trailing, job.running ? 17 : 12).frame(height: 45)
  }

  private func copy(_ translation: Bool) -> some View {
    let done = job.copied == translation
    let hint = translation ? tr("Скопировать перевод", "Copy translation") : tr("Скопировать текст", "Copy text")
    let label: String
    if done { label = tr("Готово", "Copied") }
    else if isText { label = tr("Скопировать", "Copy") }
    else { label = translation ? tr("Перевод", "Translation") : tr("Текст", "Text") }
    return Button { job.copy(translated: translation) } label: {
      Label(label, systemImage: done ? "checkmark" : "doc.on.doc")
        .font(.system(size: 12, weight: .medium)).foregroundStyle(done ? p.mint : p.accent)
        .frame(minHeight: 28)
    }
    .buttonStyle(StudioPress())
    .help(hint)
    .accessibilityLabel(hint).accessibilityValue(done ? tr("Скопировано", "Copied") : "")
  }

  private var placeholder: some View {
    let hint: String = {
      if opening { return job.activity }
      if job.matches != nil { return tr("Совпадений нет", "No matches") }
      if job.snapshot.done { return tr("Нет распознанных фраз", "No speech recognized") }
      if let hint = job.preparationHint { return hint }
      if job.stopping { return job.activity }
      if job.snapshot.paused { return tr("На паузе", "Paused") }
      if job.mutedInputs { return tr("Все дорожки заглушены", "All tracks muted") }
      if job.snapshot.loading { return tr("Загружаю локальные модели…", "Loading local models…") }
      if job.running { return job.page.streams ? tr("Ожидаю речь…", "Waiting for speech…") : job.activity }
      if isText {
        return job.language == .russian ? tr("Перевод на английский", "English translation")
                                       : tr("Перевод на русский", "Russian translation")
      }
      return job.translate
        ? tr("Текст и перевод появятся здесь", "Your transcript and translation will appear here")
        : tr("Здесь появится текст", "Your transcript will appear here")
    }()
    return ViewThatFits(in: .vertical) {
      VStack(spacing: 13) {
        if job.running && job.snapshot.loading {
          ProgressView().controlSize(.small)
        } else if job.matches != nil {
          StudioSymbol(name: "magnifyingglass", color: p.violet, size: 40)
        } else if job.mutedInputs && !job.snapshot.done {
          StudioSymbol(name: "speaker.slash.fill", color: p.warning, size: 40)
        } else {
          StudioPlaceholder(symbol: isText ? "character.bubble" : "text.quote")
        }
        Text(hint).font(.system(size: 14, weight: .medium))
      }.padding(.vertical, 9)
      Text(hint).font(.system(size: 13, weight: .medium))
    }
    .padding(.horizontal, 12).multilineTextAlignment(.center)
    .foregroundStyle(p.secondary)
    .frame(maxWidth: .infinity, maxHeight: .infinity)
  }

  private func transcript(_ scroller: ScrollViewProxy) -> some View {
    let visible = cues
    let matches = job.running ? nil : job.matches
    return ScrollView {
      LazyVStack(alignment: .leading, spacing: 13) {
        ForEach(0..<(matches?.count ?? visible.count), id: \.self) { index in
          let cue = visible[matches?[index] ?? index]
          StudioPhrase(job: job, row: index, track: cue.track, name: name(cue.track),
                       time: cue.start, text: cue.original, translation: cue.translated,
                       detected: cue.language == nil || (job.running && job.page.streams)
                         ? nil : job.sourceLanguage(for: cue),
                       reviewable: job.reviewable, expanded: job.expanded, saving: job.saving,
                       current: job.atPlayhead(cue), located: index == job.locatedRow)
        }
        ForEach(Array(job.snapshot.meters.enumerated()), id: \.offset) { i, meter in
          if !meter.draft.isEmpty {
            StudioPhrase(job: job, row: nil, track: i, name: name(i), time: nil,
                         text: meter.draft, translation: meter.translated)
          }
        }
        Color.clear.frame(height: 1).id("bottom")
      }
      .padding(.horizontal, 17).padding(.top, 9)
      .textSelection(.enabled)
    }
    .clipShape(UnevenRoundedRectangle(bottomLeadingRadius: 20, bottomTrailingRadius: 20))
    .onAppear {
      if job.running { scroller.scrollTo("bottom", anchor: .bottom) }
    }
    .onChange(of: job.snapshot.count) {
      if job.running { scroller.scrollTo("bottom", anchor: .bottom) }
    }
    .onChange(of: job.snapshot.meters) { before, after in
      guard job.running, !before.elementsEqual(after, by: {
        $0.draft == $1.draft && $0.translated == $1.translated
      }) else { return }
      scroller.scrollTo("bottom", anchor: .bottom)
    }
    .onChange(of: job.matches) {
      if !visible.isEmpty && matches?.isEmpty != true { scroller.scrollTo(0, anchor: .top) }
    }
  }

  private func name(_ track: Int) -> String? {
    guard job.tracks.count > 1, job.tracks.indices.contains(track) else { return nil }
    return job.tracks[track].name
  }
}

/// Two offset sheets echo the two languages without a permanent toolbar in
/// an empty transcript.
private struct StudioPlaceholder: View {
  let symbol: String
  @Environment(\.colorScheme) private var scheme

  var body: some View {
    let p = PulsePalette(scheme)
    let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
    ZStack {
      shape.fill(p.mint.opacity(0.13))
        .overlay { shape.strokeBorder(p.mint.opacity(0.23)) }
        .rotationEffect(.degrees(12)).offset(x: 8, y: -3)
      shape.fill(p.field)
        .overlay { shape.fill(p.violet.opacity(0.1)) }
        .overlay { shape.strokeBorder(p.violet.opacity(0.25)) }
        .overlay {
          Image(systemName: symbol).font(.system(size: 21, weight: .medium)).foregroundStyle(p.violet)
        }
        .rotationEffect(.degrees(-7)).offset(x: -6, y: 3)
    }
    .frame(width: 51, height: 39)
    .padding(.vertical, 6)
    .accessibilityHidden(true)
  }
}

/// A committed row has no direct dependency on the recording or playback
/// clocks. Only the current phrase and live drafts need to change.
private struct StudioPhrase: View {
  let job: StudioJob
  let row: Int?
  let track: Int
  let name: String?
  let time: Int?
  let text: String
  let translation: String
  var detected: Language?
  var reviewable = false
  var expanded = false
  var saving = false
  var current = false
  var located = false
  @Environment(\.colorScheme) private var theme
  private var p: PulsePalette { PulsePalette(theme) }
  private var color: Color { p.track(track) }

  var body: some View {
    HStack(alignment: .top, spacing: 12) {
      timestamp
      VStack(alignment: .leading, spacing: 4) {
        if let name {
          Text(name).font(.system(size: 12, weight: .semibold)).foregroundStyle(color)
            .lineLimit(1).truncationMode(.middle).help(name)
        }
        Text(text).font(.system(size: 15)).foregroundStyle(time == nil ? p.secondary : p.ink)
        if !translation.isEmpty {
          Text(translation).font(.system(size: 14, weight: .medium)).foregroundStyle(p.mint)
        }
      }
      .lineSpacing(2)
      .frame(maxWidth: .infinity, alignment: .leading)
      if expanded, let row, let time {
        Button { job.editVisible(at: row) } label: {
          Image(systemName: "pencil").frame(width: 28, height: 26).foregroundStyle(p.secondary)
        }.buttonStyle(StudioPress()).disabled(saving)
          .help(tr("Исправить фразу и перевод", "Edit the phrase and its translation"))
          .accessibilityLabel(tr("Исправить фразу ", "Edit phrase at ") + StudioSnapshot.timestamp(time))
      }
    }
    .background {
      if current {
        RoundedRectangle(cornerRadius: 11).fill(color.opacity(0.09))
          .padding(-6).allowsHitTesting(false)
      }
    }
    .overlay {
      if located {
        RoundedRectangle(cornerRadius: 11).strokeBorder(color)
          .padding(-6).allowsHitTesting(false)
      }
    }
  }

  @ViewBuilder private var timestamp: some View {
    if let time {
      VStack(spacing: 2) {
        StudioTimecode(job: job, time: time, track: track, reviewable: reviewable, current: current)
        if let detected, detected != .automatic {
          Text(detected.shortName)
            .font(.system(size: 11, weight: .semibold, design: .rounded)).foregroundStyle(p.secondary)
            .accessibilityLabel(tr("Определённый язык речи", "Detected speech language"))
            .accessibilityValue(detected.name)
            .help(detected.name)
        }
      }
    } else {
      Image(systemName: "ellipsis").foregroundStyle(color)
        .frame(width: 68, height: 19)
        .accessibilityLabel(tr("Предварительный текст", "Draft text"))
    }
  }
}

struct StudioTimecode: View {
  let job: StudioJob
  let time: Int
  let track: Int
  let reviewable: Bool
  var current = false
  @Environment(\.colorScheme) private var theme

  var body: some View {
    let p = PulsePalette(theme)
    let stamp = StudioSnapshot.timestamp(time)
    let color = p.track(track)
    Group {
      if reviewable {
        Button { job.seek(time, play: true) } label: {
          Text(stamp).frame(width: 68, height: 23)
            .foregroundStyle(current ? p.onAccent : color)
            .background(current ? color : color.opacity(0.085), in: Capsule())
        }
        .buttonStyle(StudioPress())
        .accessibilityAddTraits(current ? .isSelected : [])
        .help(tr("Слушать с этого момента", "Play from here"))
        .accessibilityLabel(tr("Слушать с ", "Play from ") + stamp)
      } else {
        Text(stamp).foregroundStyle(p.secondary).frame(width: 68, height: 19)
      }
    }
    .font(.system(size: 11, weight: .medium, design: .monospaced))
  }
}

private struct StudioSearch: View {
  @ObservedObject var job: StudioJob
  @Environment(\.colorScheme) private var scheme
  let reveal: (Int) -> Void
  @FocusState private var searching: Bool

  var body: some View {
    let p = PulsePalette(scheme)
    HStack(spacing: 13) {
      HStack(spacing: 8) {
        let focus = tr("Перейти к поиску", "Focus search")
        Button { searching = true } label: {
          Image(systemName: "magnifyingglass").foregroundStyle(p.secondary)
            .frame(width: 22, height: 26).contentShape(Rectangle())
        }
        .buttonStyle(StudioPress()).keyboardShortcut("f", modifiers: .command)
        .accessibilityLabel(focus).help(focus + " · ⌘F")
        let hint = tr("Найти в тексте и переводе", "Search text and translation")
        TextField("", text: $job.query)
          .textFieldStyle(.plain).focused($searching).disableAutocorrection(true)
          .padding(.leading, 2)
          .overlay(alignment: .leading) {
            if job.query.isEmpty {
              Text(hint).foregroundStyle(p.secondary).lineLimit(1)
                .allowsHitTesting(false).accessibilityHidden(true)
            }
          }
          .accessibilityLabel(hint)
        // Reserving the clear button keeps a long pasted query in view.
        let clear = tr("Очистить поиск", "Clear search")
        Button {
          job.query = ""
          searching = true
        } label: {
          Image(systemName: "xmark.circle.fill").foregroundStyle(p.secondary)
            .frame(width: 22, height: 26).contentShape(Rectangle())
        }
        .buttonStyle(StudioPress()).accessibilityLabel(clear).help(clear)
        .opacity(job.query.isEmpty ? 0 : 1).disabled(job.query.isEmpty)
        .accessibilityHidden(job.query.isEmpty)
        let counts = "\(job.matches?.count ?? job.history.count) / \(job.history.count)"
        Text(job.noMatchOnTrack ? tr("Нет фраз на дорожке", "No matches on track") : counts)
          .foregroundStyle(p.secondary).monospacedDigit()
          .help(tr("Показано фраз из всей расшифровки. Копирование и экспорт включают весь текст.",
                   "Phrases shown out of the full transcript. Copy and export include all phrases."))
      }
      .padding(.leading, 7).padding(.trailing, 11).frame(height: 31)
      .background(p.ink.opacity(0.055), in: Capsule())
      .overlay {
        if searching { Capsule().strokeBorder(p.accent.opacity(0.75), lineWidth: 1.5).allowsHitTesting(false) }
      }
      if job.reviewable && job.hasResult {
        Button {
          if let row = job.locate() { reveal(row) }
        } label: {
          Label(tr("К фразе", "Locate"), systemImage: "scope").foregroundStyle(p.accent)
        }.buttonStyle(StudioPress()).keyboardShortcut("j", modifiers: .command)
          .disabled(job.searchPending || job.matches?.isEmpty == true)
          .help(tr("Показать ближайшую фразу на выбранной дорожке с учётом поиска · ⌘J",
                   "Find the nearest matching phrase on the selected track · ⌘J"))
      }
      Button {
        job.editVisible(at: job.locatedRow ?? 0)
      } label: {
        Label(tr("Правка", "Edit"), systemImage: "pencil").foregroundStyle(p.accent)
      }.buttonStyle(StudioPress()).keyboardShortcut("e", modifiers: .command)
        .disabled(job.saving || job.searchPending || (job.matches?.isEmpty ?? job.history.isEmpty))
        .help(tr("Исправить текст и перевод · ⌘E", "Edit text and translation · ⌘E"))
    }
    .font(.system(size: 13))
    .padding(.horizontal, 16).frame(height: 39)
    // Wait for the native field to attach on expansion and on return
    // from the editor. An earlier focus request may be lost.
    .task {
      await Task.yield()
      if !Task.isCancelled { searching = true }
    }
  }
}

struct StudioReview: View {
  @ObservedObject var job: StudioJob
  @Environment(\.colorScheme) private var scheme
  @State private var target: Int?
  @State private var resume = false

  var body: some View {
    let p = PulsePalette(scheme)
    let duration = job.snapshot.durationMs
    let current = target ?? job.positionMs
    let wide = job.expanded && job.editing == nil && !job.waveform.isEmpty
    return VStack(spacing: 0) {
      HStack(spacing: 10) {
        Button {
          if job.playing { job.pausePlayback() }
          else { job.seek(job.positionMs, play: true) }
        } label: {
          StudioTransportIcon(name: job.playing ? "pause.fill" : "play.fill")
            .frame(width: 30, height: 30)
            .foregroundStyle(p.onAccent)
            .background(p.accent, in: Circle())
        }.buttonStyle(StudioPress())
          .accessibilityLabel(job.playing
            ? tr("Пауза воспроизведения", "Pause playback") : tr("Слушать запись", "Play recording"))
          .help(job.playing ? tr("Пауза", "Pause") : tr("Воспроизвести", "Play"))
        if wide {
          let back = tr("Назад на 5 секунд", "Back 5 seconds")
          let forward = tr("Вперёд на 5 секунд", "Forward 5 seconds")
          Button { job.seek(max(0, job.positionMs - 5000)) } label: {
            Image(systemName: "gobackward.5").font(.system(size: 15)).frame(width: 24, height: 28)
          }.buttonStyle(StudioPress()).help(back).accessibilityLabel(back)
          Button {
            let end = min(job.positionMs + 5000, duration)
            job.seek(end, play: job.playing && end < duration)
          } label: {
            Image(systemName: "goforward.5").font(.system(size: 15)).frame(width: 24, height: 28)
          }.buttonStyle(StudioPress()).help(forward).accessibilityLabel(forward)
        }
        Text(StudioSnapshot.timestamp(current)).foregroundStyle(p.ink)
        if wide {
          Text("/").foregroundStyle(p.secondary)
        } else if !job.waveform.isEmpty {
          StudioTimeline(job: job, target: $target, expanded: false)
        } else {
          Slider(value: Binding(get: { Double(current) }, set: { target = Int($0) }),
                 in: 0...Double(max(1, duration))) { editing in
            if editing {
              resume = job.playing
              job.pausePlayback()
            } else {
              job.seek(target ?? job.positionMs, play: resume && current < duration)
              target = nil
            }
          }
          .tint(p.accent).accessibilityLabel(tr("Позиция воспроизведения", "Playback position"))
          .accessibilityValue(StudioSnapshot.timestamp(current))
        }
        Text(StudioSnapshot.timestamp(duration)).foregroundStyle(p.secondary)
        if wide { Spacer(minLength: 0) }
        if job.tracks.count > 1 {
          let all = tr("Все дорожки", "All tracks")
          let name = job.tracks.indices.contains(job.solo) ? job.tracks[job.solo].name : all
          let label = tr("Слушать · ", "Listen to · ") + name
          Menu {
            Button(all) { job.isolate(-1) }
            Divider()
            ForEach(Array(job.tracks.enumerated()), id: \.offset) { i, track in
              Button(track.name) { job.isolate(i) }
            }
          } label: {
            HStack(spacing: 6) {
              Image(systemName: "speaker.wave.2.fill").foregroundStyle(job.solo < 0 ? p.ink : p.track(job.solo))
              Text(name).lineLimit(1).truncationMode(.middle)
              Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
            }
            .frame(height: 28).padding(.horizontal, 8)
            .background(p.ink.opacity(0.055), in: Capsule())
          }
          .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).frame(maxWidth: 164)
          .disabled(job.wavProgress != nil)
          .accessibilityLabel(label).help(label)
        }
        if job.editing == nil {
          let label = job.wavProgress.map { tr("Стоп \($0)%", "Stop \($0)%") } ?? tr("В WAV", "Export WAV")
          Button(label, action: job.exportAudio)
            .buttonStyle(PulseButton(compact: true))
            .disabled(job.saving && job.wavProgress == nil)
            .help(job.wavProgress == nil
                  ? tr("Сохранить выбранный звук целиком в WAV", "Export selected audio as WAV")
                  : tr("Остановить экспорт WAV", "Stop WAV export"))
        }
      }
      .font(.system(size: 12, weight: .medium)).monospacedDigit()
      .frame(height: wide ? 46 : 40)
      if wide {
        StudioTimeline(job: job, target: $target, expanded: true)
          .padding(.vertical, 8).padding(.horizontal, 10)
          .background(p.surface, in: RoundedRectangle(cornerRadius: 13, style: .continuous))
          .padding(.bottom, 8)
      }
    }
    .padding(.horizontal, 16)
  }
}

struct StudioCaptions: View {
  @ObservedObject var job: StudioJob

  struct Column: Identifiable, Equatable {
    let id: Int
    let title: String?
    let source: String
    let translated: String
  }

  var presentation: (columns: [Column], waiting: Bool) {
    func status(_ text: String, waiting: Bool = false) -> ([Column], Bool) {
      ([Column(id: -1, title: nil, source: text, translated: "")], waiting)
    }
    let state = job.snapshot
    if state.paused { return status(tr("Пауза", "Paused")) }
    if job.mutedInputs { return status(tr("Все дорожки заглушены", "All tracks muted")) }

    // Empty input slots have no track. Muted ones still own their track number.
    let inputs = job.lanes.lazy.filter { $0.source != nil }
    var columns = [Column]()
    for (index, lane) in zip(job.tracks.indices, inputs) where !lane.muted {
      let source, translated: String
      let meter = state.meters.indices.contains(index) ? state.meters[index] : nil
      if let meter, !meter.draft.isEmpty {
        source = meter.draft
        // A new draft invalidates even this track's previous translation.
        translated = meter.translated
      } else if let cue = state.recent.last(where: { $0.track == index }),
                state.durationMs - cue.end < 6500 || state.durationMs < (meter?.captionUntilMs ?? 0) {
        source = cue.original
        translated = cue.translated
      } else { continue }
      // The picker uses a process ID to disambiguate applications.
      // The compact overlay already distinguishes tracks by number.
      let name: String
      if case .application(let app) = lane.source {
        name = app.name
      } else {
        name = job.tracks[index].name
      }
      let title = job.tracks.count > 1 ? "\(index + 1) · \(name)" : nil
      columns.append(Column(id: index, title: title, source: source, translated: translated))
    }
    if !columns.isEmpty { return (columns, false) }
    return status(state.loading ? tr("Подготовка…", "Preparing…") : tr("Ожидаю речь…", "Waiting for speech…"),
                  waiting: true)
  }

  var body: some View {
    let (columns, waiting) = presentation
    StudioCaptionPanel(job: job, paused: job.snapshot.paused, waiting: waiting, columns: columns)
  }
}

/// Keep the window, controls and text independent of the meter refresh.
private struct StudioCaptionPanel: View {
  let job: StudioJob
  let paused: Bool
  let waiting: Bool
  let columns: [StudioCaptions.Column]

  var body: some View {
    let action = paused ? tr("Продолжить", "Resume") : tr("Пауза", "Pause")
    let stop = tr("Остановить", "Stop")
    let hide = tr("Скрыть субтитры", "Hide captions")
    HStack(spacing: 15) {
      VStack(spacing: 9) {
        // The signal is useful while waiting for speech. Once the words
        // arrive, leave the caption still and keep the mode visible.
        Group {
          if waiting { StudioLiveSignal(job: job, compact: true) }
          else { StudioLamp(color: paused || job.page == .live ? PulsePalette.sea : PulsePalette.pink) }
        }
        .frame(width: 32, height: 20)
        Button(action: job.pause) {
          StudioTransportIcon(name: paused ? "play.fill" : "pause.fill")
            .frame(width: 32, height: 32)
            .background(.white.opacity(0.15), in: Circle())
            .overlay { Circle().strokeBorder(.white.opacity(0.18)) }
        }
        .accessibilityLabel(action).help(action)
        Button(action: job.stop) {
          Image(systemName: "stop.fill").frame(width: 32, height: 32)
            .foregroundStyle(PulsePalette.plum)
            .background(PulsePalette.pink, in: Circle())
        }
        .accessibilityLabel(stop).help(stop)
      }
      HStack(spacing: 16) {
        ForEach(columns) { column in
          StudioCaptionText(column: column).equatable()
            .overlay(alignment: .trailing) {
              if column.id != columns.last?.id {
                Rectangle().fill(.white.opacity(0.2)).frame(width: 1)
                  .padding(.vertical, 6).offset(x: 8).accessibilityHidden(true)
              }
            }
        }
      }
      Button { job.floating = false } label: {
        Image(systemName: "xmark").font(.system(size: 13, weight: .semibold))
          .frame(width: 32, height: 32)
      }
      .accessibilityLabel(hide).help(hide)
      .frame(maxHeight: .infinity, alignment: .top)
    }
    .buttonStyle(StudioPress()).foregroundStyle(.white)
    .padding(.horizontal, 16).padding(.vertical, 12)
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .background { StudioTransportPanel() }
    .studioGlass(24, tint: PulsePalette.plum)
    .padding(1)
  }
}

/// Truncating a two-line Text at its head leaves the first line visible
/// and cuts the middle of the sentence. Keep the most recent *words* as one
/// continuous suffix. Meter changes do not trigger another text measurement.
private struct StudioCaptionText: View, Equatable {
  let column: StudioCaptions.Column

  @MainActor private struct Style {
    let font: NSFont
    let height: CGFloat

    init(_ size: CGFloat, _ weight: NSFont.Weight) {
      font = NSFont.systemFont(ofSize: size, weight: weight)
      height = ceil(NSLayoutManager().defaultLineHeight(for: font))
    }

    func text(_ value: String, width: CGFloat, lines: Int) -> some View {
      Text(DraftLayout.suffix(value, width: width, font: font, maxHeight: height * CGFloat(lines)))
        .font(Font(font)).lineLimit(lines).accessibilityLabel(value)
    }
  }

  private static let original = Style(19, .medium)
  private static let target = Style(21, .semibold)
  private static let namedOriginal = Style(16, .medium)
  private static let namedTarget = Style(18, .semibold)

  var body: some View {
    GeometryReader { frame in
      let w = max(1, frame.size.width - 6)
      let named = column.title != nil
      let original = named ? Self.namedOriginal : Self.original
      let target = named ? Self.namedTarget : Self.target
      VStack(spacing: 3) {
        if let title = column.title {
          Text(title).font(.system(size: 13, weight: .semibold)).foregroundStyle(.white.opacity(0.8))
            .lineLimit(1).truncationMode(.tail).accessibilityLabel(title)
        }
        VStack(spacing: named ? 4 : 6) {
          original.text(column.source, width: w, lines: column.translated.isEmpty ? 4 : 2)
          if !column.translated.isEmpty {
            target.text(column.translated, width: w, lines: 2).foregroundStyle(PulsePalette.sea)
          }
        }
        .lineSpacing(1).multilineTextAlignment(.center).truncationMode(.head)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
      }
      .accessibilityElement(children: .combine)
    }
  }
}

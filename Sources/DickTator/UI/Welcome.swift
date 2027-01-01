import AppKit
import Core
import SwiftUI

final class WelcomeStatus: ObservableObject {
  @Published var mic = PermissionManager.microphone
  @Published var ax = PermissionManager.accessibility
  @Published var inputs: [Microphone] = []
  @Published var testID = UUID()
  @Published var studioWorking = false
  @Published var streamStatus: String?
  @Published var phase: PulseStatus = .loading
  var finish: () -> Void = {}
  var openStudio: () -> Void = {}

  var permissions: Bool { mic && ax }
  var canFinish: Bool { permissions && phase != .loading && phase != .modelError && !phase.busy }
  var display: PulseStatus {
    if phase == .modelError || phase == .loading { return phase }
    return permissions ? phase : .permissions
  }
  func refresh() {
    let currentMic = PermissionManager.microphone
    let currentAX = PermissionManager.accessibility
    if mic != currentMic { mic = currentMic }
    if ax != currentAX { ax = currentAX }
  }
}

private extension Shortcut {
  var spokenTitle: String {
    title.replacingOccurrences(of: "⌥", with: "Option")
      .replacingOccurrences(of: "⌃", with: "Control")
      .replacingOccurrences(of: "⌘", with: "Command")
      .replacingOccurrences(of: "⇧", with: "Shift")
  }
}

struct WelcomeView: View {
  static let width: CGFloat = 500
  @ObservedObject var status: WelcomeStatus
  @ObservedObject var settings: SettingsStore
  var embedded = false
  @State private var test = ""
  @FocusState private var focused: Bool
  @Environment(\.controlActiveState) private var activity
  @Environment(\.colorScheme) private var scheme
  @Environment(\.colorSchemeContrast) private var contrast
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  private var palette: PulsePalette { PulsePalette(scheme) }
  private var selectedInput: Microphone? {
    status.inputs.first { $0.uid == settings.device }
  }
  private var disconnected: Bool { !settings.device.isEmpty && selectedInput == nil }
  private var microphoneName: String {
    if settings.device.isEmpty { return tr("Системный", "System default") }
    return selectedInput?.name ?? tr("Микрофон отключён", "Mic disconnected")
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 19) {
      heading
      if !status.permissions {
        VStack(spacing: 12) {
          access(
            tr("Микрофон", "Microphone"), tr("Запись при удержании клавиши", "Record while holding the key"), "mic.fill",
            status.mic, tr("Разрешить", "Allow"), PermissionManager.requestMic)
          Divider().padding(.leading, 33)
          access(
            tr("Универсальный доступ", "Accessibility"),
            tr("Горячая клавиша и вставка текста", "Global shortcut and text insertion"),
            "keyboard", status.ax, tr("Настроить", "Set up"), PermissionManager.requestAccessibility)
        }
      }
      preferences
      editor
      if status.phase == .modelError {
        Label(
          tr("Проверь файлы модели или установи приложение заново.", "Check the model files or reinstall DickTator."),
          systemImage: "exclamationmark.triangle.fill")
          .font(.callout).foregroundStyle(palette.warning)
          .fixedSize(horizontal: false, vertical: true)
      }
      HStack(alignment: .top, spacing: 9) {
        Image(systemName: "lock.fill").foregroundStyle(palette.mint)
          .font(.system(size: 14)).accessibilityHidden(true)
        Text(tr(
          "Диктовка и субтитры держат звук только в памяти.\n«Запись» сохраняет WAV и текст в выбранную папку.",
          "Dictation and captions keep audio in memory only.\nRecordings save WAV and text to the folder you choose."))
          .font(.system(size: 12)).foregroundStyle(palette.secondary).lineSpacing(1.5)
          .fixedSize(horizontal: false, vertical: true)
      }
      HStack {
        if !embedded {
          Button(action: status.openStudio) {
            Label(tr("Открыть студию", "Open Studio"), systemImage: "waveform")
          }.buttonStyle(PulseButton())
        }
        Spacer()
        Button(tr("Готово", "Done"), action: status.finish)
          .buttonStyle(PulseButton(primary: true))
          .disabled(!status.canFinish)
      }
    }
    .foregroundStyle(palette.ink)
    .tint(palette.accent)
    .padding(.horizontal, 26).padding(.bottom, 23).padding(.top, 5)
    .frame(width: embedded ? nil : Self.width)
    .frame(maxWidth: embedded ? 640 : nil)
    .background { if !embedded { StudioBackdrop() } }
    .onChange(of: status.testID) { test = "" }
  }

  private var heading: some View {
    HStack(spacing: 10) {
      if !embedded {
        Image(nsImage: PulseArt.icon)
          .resizable().interpolation(.high).frame(width: 68, height: 68)
          .accessibilityHidden(true)
      }
      VStack(alignment: .leading, spacing: 5) {
        Text(embedded ? tr("Диктовка", "Dictation") : "DickTator")
          .font(.system(size: 25, weight: .bold)).tracking(-0.6).lineLimit(1)
        let unavailable = disconnected && status.display == .ready
        let label = unavailable ? tr("Микрофон отключён", "Mic disconnected") : status.display.title
        let tint = status.streamStatus != nil ? palette.accent
          : unavailable ? palette.warning : status.display.color(palette)
        HStack(spacing: 6) {
          StudioLamp(color: tint, diameter: 6)
          Text(status.streamStatus ?? label)
            .font(.system(size: 12, weight: .medium)).lineLimit(2)
        }
        .foregroundStyle(tint)
      }
      Spacer(minLength: 4)
      HStack(spacing: 8) {
        Text(tr("Речь", "Speech"))
          .font(.system(size: 12, weight: .medium)).foregroundStyle(palette.secondary)
          .accessibilityHidden(true)
          .help(tr("Язык речи для диктовки", "Dictation language"))
        StudioLanguage(language: $settings.language, large: true)
      }
      .fixedSize().disabled(status.phase.busy)
    }
    .padding(.leading, embedded ? 0 : -6)
  }

  private var preferences: some View {
    VStack(spacing: 0) {
      let key = tr("Клавиша диктовки", "Dictation key")
      row("keyboard", key) {
        Picker(key, selection: $settings.shortcut) {
          ForEach(Shortcut.allCases, id: \.rawValue) { Text($0.title).tag($0) }
        }
        .accessibilityValue(settings.shortcut.spokenTitle)
      }
      Divider().padding(.leading, 37)
      let microphone = tr("Микрофон", "Microphone")
      row("mic.fill", microphone) {
        Picker(microphone, selection: $settings.device) {
          Text(tr("Системный", "System default")).tag("")
          ForEach(status.inputs, id: \.uid) { Text($0.name).tag($0.uid) }
          if disconnected { Text(tr("Микрофон отключён", "Mic disconnected")).tag(settings.device) }
        }
        .help(microphoneName).accessibilityValue(microphoneName)
      }
      Divider().padding(.leading, 37)
      HStack(spacing: 10) {
        let title = tr("Вставлять автоматически", "Insert automatically")
        symbol("text.cursor")
        Text(title)
        Spacer()
        Toggle(title, isOn: $settings.automaticInsertion)
          .labelsHidden().accessibilityLabel(title)
          .toggleStyle(.switch).controlSize(.small)
          .help(tr("При выключенной вставке фразу можно скопировать с баннера в течение 30 секунд.",
                   "When automatic insertion is off, you have 30 seconds to copy the text from the banner."))
      }.frame(height: 42)
    }
    .font(.system(size: 13, weight: .medium))
    .padding(.horizontal, 14)
    .modifier(StudioCard())
    .disabled(status.phase.busy)
  }

  private func symbol(_ name: String) -> some View {
    StudioSymbol(name: name, color: palette.accent, size: 27)
  }

  private func row<Control: View>(
    _ symbolName: String, _ label: String, @ViewBuilder control: () -> Control
  ) -> some View {
    HStack(spacing: 10) {
      symbol(symbolName)
      Text(label)
      Spacer(minLength: 8)
      control()
        .labelsHidden().accessibilityLabel(label)
        .pickerStyle(.menu).frame(width: 212, alignment: .trailing)
        .lineLimit(1).truncationMode(.middle)
    }.frame(height: 42)
  }

  private var editor: some View {
    VStack(alignment: .leading, spacing: 9) {
      HStack {
        Text(tr("Проверка диктовки", "Try dictation")).font(.system(size: 15, weight: .semibold))
        Spacer()
        if !test.isEmpty {
          Button(tr("Очистить", "Clear")) {
            test = ""
            focused = true
          }
          .buttonStyle(.plain).font(.system(size: 12, weight: .medium))
          .foregroundStyle(palette.accent)
          .disabled(status.phase.busy)
        }
      }
      if status.streamStatus != nil {
        Label(tr("Для диктовки останови запись или субтитры.", "Stop recording or captions to use dictation."),
              systemImage: "info.circle")
          .font(.system(size: 13)).foregroundStyle(palette.warning).frame(minHeight: 22)
      } else { shortcutHint }
      testField
    }
  }

  private var shortcutHint: some View {
    HStack(spacing: 5) {
      Text(tr("Удерживай", "Hold"))
      let listening = status.phase == .listening
      let title = settings.shortcut.title
      let key = InterfaceLanguage.current == .russian ? title.lowercased() : title
      Text(key)
        .font(.system(size: 12, weight: .semibold))
        .padding(.horizontal, 7).frame(height: 22)
        .foregroundStyle(listening ? palette.onAccent : palette.ink)
        .background(
          listening ? palette.accent : palette.field, in: RoundedRectangle(cornerRadius: 5)
        )
        .overlay(
          RoundedRectangle(cornerRadius: 5)
            .strokeBorder(listening ? palette.accent : palette.secondary.opacity(0.35))
        )
        .accessibilityLabel(settings.shortcut.spokenTitle)
      Spacer()
      Text(tr("Esc — отмена", "Esc to cancel")).font(.system(size: 12))
    }
    .font(.system(size: 13)).foregroundStyle(palette.secondary)
    .accessibilityElement(children: .combine)
    .help(tr("Удерживай клавишу, пока говоришь. Отпусти для завершения или нажми Esc для отмены.",
             "Hold the key while speaking. Release to finish or press Esc to cancel."))
  }

  private var testField: some View {
    let prompt = settings.automaticInsertion
      ? tr("Поставь курсор сюда", "Place the cursor here")
      : tr("Скопируй текст с баннера и вставь сюда", "Copy the text from the banner and paste it here")
    // Resizing a native field after a long paste can leave the caret below
    // the last visible line. Keep the field and the compact window steady.
    return TextField("", text: $test, axis: .vertical)
      .textFieldStyle(.plain).font(.system(size: 14))
      .lineLimit(3, reservesSpace: true).clipped()
      .overlay(alignment: .topLeading) {
        if test.isEmpty {
          Text(prompt).font(.system(size: 14)).foregroundStyle(palette.secondary)
            .allowsHitTesting(false).accessibilityHidden(true)
        }
      }
      .accessibilityLabel(tr("Поле для проверки диктовки", "Dictation test field")).accessibilityHint(prompt)
      .focused($focused)
      .id(status.testID)
      .padding(12)
      .background(palette.field, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
      .contentShape(Rectangle()).onTapGesture { focused = true }
      .overlay {
        let active = focused && activity != .inactive
        RoundedRectangle(cornerRadius: 16, style: .continuous)
          .strokeBorder(
            active ? palette.accent : palette.secondary.opacity(contrast == .increased ? 0.9 : 0.36),
            lineWidth: active ? 2 : 1)
          .allowsHitTesting(false)
      }
      .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: focused)
  }

  private func access(
    _ title: String, _ detail: String, _ symbol: String, _ ok: Bool,
    _ action: String, _ handler: @escaping () -> Void
  ) -> some View {
    HStack(spacing: 11) {
      Image(systemName: symbol).font(.system(size: 17, weight: .medium))
        .frame(width: 22).foregroundStyle(ok ? palette.mint : palette.accent)
        .accessibilityHidden(true)
      VStack(alignment: .leading, spacing: 4) {
        Text(title).font(.system(size: 14, weight: .semibold))
        Text(detail).font(.system(size: 12)).foregroundStyle(palette.secondary)
          .fixedSize(horizontal: false, vertical: true)
      }
      Spacer(minLength: 0)
      if ok {
        Label(tr("Есть доступ", "Allowed"), systemImage: "checkmark.circle.fill")
          .font(.system(size: 12, weight: .medium)).foregroundStyle(palette.mint)
          .frame(minWidth: 104)
      } else {
        Button(action, action: handler).buttonStyle(PulseButton())
          .accessibilityLabel("\(action) — \(title)")
      }
    }
  }
}

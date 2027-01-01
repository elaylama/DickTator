import AppKit
import Core
import ServiceManagement
import SwiftUI

private extension WelcomeStatus {
  func menuTitle(_ activity: String?) -> String {
    guard let activity else { return display.title }
    guard phase == .connecting || phase == .listening else { return activity }
    return phase.title + " · " + activity
  }
}

struct PulseMenuHeader: View {
  @ObservedObject var status: WelcomeStatus
  var activity: String?
  @Environment(\.colorScheme) private var scheme

  var body: some View {
    let palette = PulsePalette(scheme)
    HStack(spacing: 9) {
      Image(nsImage: PulseArt.icon)
        .resizable().interpolation(.high).frame(width: 42, height: 42)
        .accessibilityHidden(true)
      VStack(alignment: .leading, spacing: 3) {
        Text("DickTator").font(.system(size: 14, weight: .semibold))
        HStack(spacing: 6) {
          Circle().fill(activity != nil ? palette.accent : status.display.color(palette)).frame(width: 7, height: 7)
          let label = status.menuTitle(activity)
          Text(label).font(.system(size: 12))
            .lineLimit(1).allowsTightening(true).minimumScaleFactor(0.9).help(label)
        }
      }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
    .padding(.horizontal, 12).padding(.vertical, 6)
    .accessibilityElement(children: .combine)
  }
}

final class MenuBarController: NSObject, NSMenuDelegate {
  private let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
  private let settings: SettingsStore
  private let status: WelcomeStatus
  private struct Indicator: Equatable {
    let title: String
    let listening, recording, paused: Bool
  }
  private var lastStatus: Indicator?
  var statusImage: NSImage? { item.button?.image }
  var activity: String?
  // A job can finish while the menu is open. Never route an old command
  // to the next job, including a new session on the same page.
  private var activityID = 0
  var activityPage: StudioPage? {
    didSet { if oldValue != activityPage { activityID &+= 1 } }
  }
  private var pauseID: String { "\(activityID)-\(paused)" }
  var recording: Bool { activityPage?.streams == true }
  var canPause = false
  var paused = false
  var showStudio: () -> Void = {}
  var pauseStudio: () -> Void = {}
  var stopStudio: () -> Void = {}
  var showSetup: () -> Void = {}
  var checkUpdates: () -> Void = {}

  init(_ settings: SettingsStore, status: WelcomeStatus) {
    self.settings = settings
    self.status = status
    super.init()
    item.button?.image = PulseArt.menu
    item.button?.setAccessibilityLabel("DickTator")
    refreshStatus()
    let menu = NSMenu()
    menu.delegate = self
    menu.autoenablesItems = false
    item.menu = menu
  }

  func refreshStatus() {
    let value = status.menuTitle(activity)
    let next = Indicator(title: value, listening: status.phase == .listening,
                         recording: recording && canPause, paused: paused)
    guard lastStatus != next else { return }
    lastStatus = next
    item.button?.toolTip = "DickTator · " + value
    item.button?.setAccessibilityValue(value)
    if next.recording || next.listening {
      let onHold = next.recording && paused && !next.listening
      let symbol = onHold ? "pause.circle.fill" : "record.circle.fill"
      let image = NSImage(systemSymbolName: symbol, accessibilityDescription: value)?
        .withSymbolConfiguration(.init(paletteColors: [onHold ? .systemOrange : .systemRed]))
      image?.isTemplate = false
      item.button?.image = image ?? PulseArt.menu
    } else { item.button?.image = PulseArt.menu }
  }

  private func action(
    _ menu: NSMenu, _ name: String, _ selector: Selector, value: String? = nil,
    checked: Bool = false, symbol: String? = nil
  ) {
    let entry = menu.addItem(withTitle: name, action: selector, keyEquivalent: "")
    entry.target = self
    entry.representedObject = value
    entry.state = checked ? .on : .off
    if let symbol { entry.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) }
  }
  private func choices(
    _ menu: NSMenu, _ name: String, _ symbol: String, _ current: String,
    _ options: [(String, String)], _ selection: String, _ selector: Selector
  ) {
    let root = menu.addItem(withTitle: name, action: nil, keyEquivalent: "")
    root.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
    if #available(macOS 14.4, *) {
      root.subtitle = current
    } else {
      root.title = name + " · " + current
    }
    let nested = NSMenu()
    nested.autoenablesItems = false
    for (code, title) in options {
      action(nested, title, selector, value: code, checked: code == selection)
    }
    root.submenu = nested
    root.isEnabled = !status.phase.busy
  }
  func menuNeedsUpdate(_ menu: NSMenu) {
    status.refresh()
    refreshStatus()
    menu.removeAllItems()
    let heading = NSMenuItem()
    let header = NSHostingView(rootView: PulseMenuHeader(status: status, activity: activity))
    header.frame.size = NSSize(width: 270, height: 54)
    heading.view = header
    heading.isEnabled = false
    menu.addItem(heading)
    action(menu, tr("Открыть диктовку", "Open Dictation"), #selector(setup), symbol: "mic")
    action(menu, tr("Открыть студию", "Open Studio"), #selector(studio), symbol: "waveform")
    if let activityPage {
      if recording && canPause {
        action(menu, paused ? tr("Продолжить", "Resume") : tr("Пауза", "Pause"), #selector(pause),
               value: pauseID, symbol: paused ? "play.fill" : "pause.fill")
      }
      let stopLabel: String
      switch activityPage {
      case .record: stopLabel = tr("Остановить запись", "Stop Recording")
      case .live: stopLabel = tr("Остановить субтитры", "Stop Captions")
      default: stopLabel = tr("Отменить обработку", "Cancel Processing")
      }
      action(menu, stopLabel, #selector(stop), value: String(activityID), symbol: "stop.fill")
    }
    if !status.permissions {
      action(menu, tr("Настроить разрешения…", "Set Up Permissions…"), #selector(setup), symbol: "hand.raised")
    }
    menu.addItem(.separator())
    choices(
      menu, tr("Язык диктовки", "Dictation Language"), "globe", settings.language.name,
      Language.allCases.map { ($0.rawValue, $0.name) }, settings.language.rawValue,
      #selector(language))
    choices(
      menu, tr("Клавиша", "Dictation Key"), "keyboard", settings.shortcut.title,
      Shortcut.allCases.map { ($0.rawValue, $0.title) }, settings.shortcut.rawValue,
      #selector(key))
    let inputs = [("", tr("Системный", "System default"))] + status.inputs.map { ($0.uid, $0.name) }
    let mic = inputs.first { $0.0 == settings.device }?.1 ?? tr("Недоступен", "Unavailable")
    choices(menu, tr("Микрофон", "Microphone"), "mic", mic, inputs, settings.device, #selector(microphone))
    action(
      menu, tr("Вставлять автоматически", "Insert Automatically"), #selector(insertion),
      checked: settings.automaticInsertion, symbol: "text.cursor")
    menu.items.last?.isEnabled = !status.phase.busy
    let state = SMAppService.mainApp.status
    action(
      menu, state == .requiresApproval
        ? tr("Разрешить запуск при входе…", "Allow Open at Login…") : tr("Запускать при входе", "Open at Login"),
      #selector(login), checked: state == .enabled, symbol: "power")
    menu.addItem(.separator())
    action(menu, tr("Проверить обновления…", "Check for Updates…"), #selector(checkRelease), symbol: "arrow.down.circle")
    menu.items.last?.isEnabled = !status.phase.busy
    action(menu, tr("О приложении", "About DickTator"), #selector(about), symbol: "info.circle")
    action(menu, tr("Завершить DickTator", "Quit DickTator"), #selector(quit), symbol: "xmark.circle")
    menu.items.last?.keyEquivalent = "q"
  }
  @objc private func studio() { showStudio() }
  @objc private func pause(_ item: NSMenuItem) {
    guard canPause, recording, item.representedObject as? String == pauseID else { return }
    pauseStudio()
  }
  @objc private func stop(_ item: NSMenuItem) {
    guard activityPage != nil, item.representedObject as? String == String(activityID) else { return }
    stopStudio()
  }
  @objc private func setup() { showSetup() }
  @objc private func checkRelease() { checkUpdates() }
  @objc private func language(_ item: NSMenuItem) {
    if let value = item.representedObject as? String, let option = Language(rawValue: value) {
      settings.language = option
    }
  }
  @objc private func key(_ item: NSMenuItem) {
    if let value = item.representedObject as? String, let option = Shortcut(rawValue: value) {
      settings.shortcut = option
    }
  }
  @objc private func microphone(_ item: NSMenuItem) {
    if let value = item.representedObject as? String { settings.device = value }
  }
  @objc private func insertion() {
    if !status.phase.busy { settings.automaticInsertion.toggle() }
  }
  @objc private func login() {
    let service = SMAppService.mainApp
    do {
      if service.status == .enabled {
        try service.unregister()
      } else if service.status == .requiresApproval {
        SMAppService.openSystemSettingsLoginItems()
      } else {
        try service.register()
      }
    } catch {
      let alert = NSAlert()
      alert.messageText = tr("Не удалось изменить запуск при входе", "Couldn’t change the login setting")
      alert.informativeText = tr(
        "Перемести DickTator в «Программы» и проверь объекты входа в системных настройках.",
        "Move DickTator to Applications and check Login Items in System Settings.")
      alert.addButton(withTitle: tr("Открыть настройки", "Open Settings"))
      alert.addButton(withTitle: tr("Закрыть", "Close"))
      if alert.runModal() == .alertFirstButtonReturn { SMAppService.openSystemSettingsLoginItems() }
    }
  }
  @objc private func about() {
    NSApp.activate(ignoringOtherApps: true)
    NSApp.orderFrontStandardAboutPanel(options: [
      .applicationIcon: PulseArt.icon,
      .credits: NSAttributedString(
        string: tr("Локальная запись, диктовка и перевод", "On-device recording, dictation and translation")
          + "\nTinyASR · Silero VAD · Firefox Translations"
      ),
    ])
  }
  @objc private func quit() { NSApp.terminate(nil) }
}

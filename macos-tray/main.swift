import AppKit
import ApplicationServices
import Foundation

struct HandoffPayload: Codable {
    var title: String
    var direction: String? // "to_gemini" | "to_antigravity" | "idle"
    var task_file: String?
    var project_dir: String?
    var gemini_prompt: String
    var verify_prompt: String
    var updated_at: String?
}

final class FloatingArrowPanel: NSPanel {
    private let arrowButton = NSButton()
    private let subtitleLabel = NSTextField(labelWithString: "")
    private let closeButton = NSButton()
    private var onAction: (() -> Void)?
    private var onDismiss: (() -> Void)?

    init() {
        let rect = NSRect(x: 0, y: 0, width: 320, height: 84)
        super.init(
            contentRect: rect,
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        self.level = .floating
        self.isOpaque = false
        self.backgroundColor = .clear
        self.hasShadow = true
        self.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        self.isMovableByWindowBackground = true

        let visual = NSVisualEffectView(frame: rect)
        visual.material = .hudWindow
        visual.state = .active
        visual.wantsLayer = true
        visual.layer?.cornerRadius = 22
        visual.layer?.borderWidth = 1.5
        visual.layer?.borderColor = NSColor.white.withAlphaComponent(0.22).cgColor
        visual.layer?.masksToBounds = true
        self.contentView = visual

        arrowButton.frame = NSRect(x: 16, y: 30, width: 264, height: 42)
        arrowButton.isBordered = false
        arrowButton.font = NSFont.systemFont(ofSize: 22, weight: .bold)
        arrowButton.contentTintColor = .white
        arrowButton.target = self
        arrowButton.action = #selector(clickedArrow)
        visual.addSubview(arrowButton)

        subtitleLabel.frame = NSRect(x: 20, y: 10, width: 280, height: 18)
        subtitleLabel.font = NSFont.systemFont(ofSize: 11, weight: .regular)
        subtitleLabel.textColor = NSColor.white.withAlphaComponent(0.75)
        subtitleLabel.alignment = .center
        subtitleLabel.lineBreakMode = .byTruncatingTail
        visual.addSubview(subtitleLabel)

        closeButton.frame = NSRect(x: 288, y: 52, width: 22, height: 22)
        closeButton.title = "×"
        closeButton.isBordered = false
        closeButton.font = NSFont.systemFont(ofSize: 15, weight: .semibold)
        closeButton.contentTintColor = NSColor.white.withAlphaComponent(0.65)
        closeButton.target = self
        closeButton.action = #selector(clickedClose)
        visual.addSubview(closeButton)
    }

    func showCentered(
        label: String,
        subtitle: String,
        accentColor: NSColor,
        onAction: @escaping () -> Void,
        onDismiss: @escaping () -> Void
    ) {
        self.onAction = onAction
        self.onDismiss = onDismiss
        arrowButton.title = label
        arrowButton.contentTintColor = accentColor
        subtitleLabel.stringValue = subtitle
        if let screen = NSScreen.main {
            let vf = screen.visibleFrame
            let x = vf.midX - frame.width / 2
            let y = vf.midY - frame.height / 2
            setFrameOrigin(NSPoint(x: x, y: y))
        }
        orderFrontRegardless()
    }

    @objc private func clickedArrow() {
        orderOut(nil)
        onAction?()
    }

    @objc private func clickedClose() {
        orderOut(nil)
        onDismiss?()
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private var statusItem: NSStatusItem!
    private var menu: NSMenu!
    private var pollTimer: Timer?
    private var hudPanel = FloatingArrowPanel()
    private var lastShownKey: String = ""

    /// Non-sensitive handoff file readable/writable by both Antigravity and Gemini.app MCP.
    private var handoffFile: URL {
        if let custom = ProcessInfo.processInfo.environment["GEMINI_BRIDGE_HANDOFF_FILE"],
           !custom.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return URL(fileURLWithPath: custom)
        }
        return FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".gemini-bridge-handoff.json")
    }

    private var configFile: URL {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".gemini-local-bridge", isDirectory: true)
            .appendingPathComponent("config.json")
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        updateStatusTitle(direction: "idle")

        menu = NSMenu()
        menu.delegate = self
        statusItem.menu = menu

        pollTimer = Timer.scheduledTimer(withTimeInterval: 0.6, repeats: true) { [weak self] _ in
            self?.pollHandoff()
        }
        pollHandoff()
    }

    private func isAccessibilityTrusted(prompt: Bool) -> Bool {
        let key = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
        let opts = [key: prompt] as CFDictionary
        return AXIsProcessTrustedWithOptions(opts)
    }

    private func loadHandoff() -> HandoffPayload? {
        guard let data = try? Data(contentsOf: handoffFile) else { return nil }
        return try? JSONDecoder().decode(HandoffPayload.self, from: data)
    }

    private func markHandoffIdle() {
        guard var h = loadHandoff() else { return }
        h.direction = "idle"
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        if let data = try? encoder.encode(h) {
            try? data.write(to: handoffFile, options: .atomic)
        }
        updateStatusTitle(direction: "idle")
    }

    private func loadBridgeMode() -> String {
        guard let data = try? Data(contentsOf: configFile),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let mode = obj["mode"] as? String else {
            return "approval"
        }
        return mode
    }

    private func setBridgeMode(_ mode: String) {
        guard let data = try? Data(contentsOf: configFile),
              var obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return
        }
        obj["mode"] = mode
        if let out = try? JSONSerialization.data(withJSONObject: obj, options: [.prettyPrinted, .sortedKeys]) {
            try? out.write(to: configFile, options: .atomic)
        }
    }

    private func pollHandoff() {
        guard let h = loadHandoff() else { return }
        let dir = h.direction ?? "idle"
        updateStatusTitle(direction: dir)

        if dir == "idle" {
            if hudPanel.isVisible {
                hudPanel.orderOut(nil)
            }
            return
        }

        let key = "\(dir)|\(h.updated_at ?? h.title)"
        if key == lastShownKey {
            return
        }
        lastShownKey = key

        if dir == "to_gemini" {
            hudPanel.showCentered(
                label: "《=  发给 Gemini",
                subtitle: "\(h.title)（点击粘贴，手动回车）",
                accentColor: NSColor.systemCyan,
                onAction: { [weak self] in self?.handleSendToGemini() },
                onDismiss: { [weak self] in self?.markHandoffIdle() }
            )
        } else if dir == "to_antigravity" {
            hudPanel.showCentered(
                label: "贴回 Antigravity  =》",
                subtitle: "\(h.title)（点击粘贴验收，手动回车）",
                accentColor: NSColor.systemGreen,
                onAction: { [weak self] in self?.handleSendToAntigravity() },
                onDismiss: { [weak self] in self?.markHandoffIdle() }
            )
        }
    }

    private func updateStatusTitle(direction: String) {
        guard let button = statusItem?.button else { return }
        switch direction {
        case "to_gemini":
            button.title = "《= GB"
        case "to_antigravity":
            button.title = "GB =》"
        default:
            button.title = "⇄ GB"
        }
        button.toolTip = "Gemini Bridge 人工交接助手（点击箭头粘贴，绝不自动回车）"
    }

    func menuWillOpen(_ menu: NSMenu) {
        rebuildMenu()
    }

    private func rebuildMenu() {
        menu.removeAllItems()
        let handoff = loadHandoff()
        let mode = loadBridgeMode()
        let trusted = isAccessibilityTrusted(prompt: false)

        if !trusted {
            let warn = NSMenuItem(
                title: "⚠️ 未授权辅助功能（点击前往授权以自动 Cmd+N/Cmd+V）",
                action: #selector(handleRequestAccessibility),
                keyEquivalent: ""
            )
            warn.target = self
            menu.addItem(warn)
            menu.addItem(NSMenuItem.separator())
        }

        let headerTitle = handoff.map { "当前任务：\($0.title)" } ?? "当前暂无待交接任务"
        let headerItem = NSMenuItem(title: headerTitle, action: nil, keyEquivalent: "")
        headerItem.isEnabled = false
        menu.addItem(headerItem)

        if let dir = handoff?.project_dir, !dir.isEmpty {
            let dirItem = NSMenuItem(title: "目录：\(dir)", action: nil, keyEquivalent: "")
            dirItem.isEnabled = false
            menu.addItem(dirItem)
        }

        menu.addItem(NSMenuItem.separator())

        let toGemini = NSMenuItem(
            title: "《= 唤起 Gemini.app → 新对话并粘贴（手动回车）",
            action: #selector(handleSendToGemini),
            keyEquivalent: "g"
        )
        toGemini.target = self
        toGemini.isEnabled = (handoff != nil)
        menu.addItem(toGemini)

        let toAntigravity = NSMenuItem(
            title: "=》 唤起 Antigravity → 粘贴验收信息（手动回车）",
            action: #selector(handleSendToAntigravity),
            keyEquivalent: "a"
        )
        toAntigravity.target = self
        toAntigravity.isEnabled = (handoff != nil)
        menu.addItem(toAntigravity)

        menu.addItem(NSMenuItem.separator())

        if let tf = handoff?.task_file, FileManager.default.fileExists(atPath: tf) {
            let openTask = NSMenuItem(
                title: "📄 打开任务单文件",
                action: #selector(handleOpenTaskFile),
                keyEquivalent: ""
            )
            openTask.target = self
            menu.addItem(openTask)
        }

        let modeLabel = (mode == "auto") ? "自动放行模式" : "审批模式"
        let modeItem = NSMenuItem(title: "本机策略：\(modeLabel)", action: nil, keyEquivalent: "")
        modeItem.isEnabled = false
        menu.addItem(modeItem)

        let toggleModeTitle = (mode == "auto") ? "切换为：审批模式（推荐）" : "切换为：自动放行模式"
        let toggleMode = NSMenuItem(title: toggleModeTitle, action: #selector(handleToggleMode), keyEquivalent: "")
        toggleMode.target = self
        menu.addItem(toggleMode)

        menu.addItem(NSMenuItem.separator())

        let quitItem = NSMenuItem(title: "退出 Gemini Bridge 助手", action: #selector(handleQuit), keyEquivalent: "q")
        quitItem.target = self
        menu.addItem(quitItem)
    }

    private func copyToClipboard(_ text: String) {
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setString(text, forType: .string)
    }

    /// Send a single Cmd+<key> shortcut via native CGEvent. Strictly NEVER sends Return/Enter.
    private func sendCmdKey(_ keyCode: CGKeyCode) {
        guard let src = CGEventSource(stateID: .hidSystemState),
              let down = CGEvent(keyboardEventSource: src, virtualKey: keyCode, keyDown: true),
              let up = CGEvent(keyboardEventSource: src, virtualKey: keyCode, keyDown: false) else {
            return
        }
        down.flags = .maskCommand
        up.flags = .maskCommand
        down.post(tap: .cghidEventTap)
        usleep(30_000)
        up.post(tap: .cghidEventTap)
    }

    private func log(_ msg: String) {
        let line = "[\(ISO8601DateFormatter().string(from: Date()))] \(msg)\n"
        let url = URL(fileURLWithPath: "/tmp/gemini-bridge-tray.log")
        if let fh = try? FileHandle(forWritingTo: url) {
            fh.seekToEndOfFile()
            if let d = line.data(using: .utf8) { fh.write(d) }
            try? fh.close()
        } else {
            try? line.write(to: url, atomically: true, encoding: .utf8)
        }
    }

    /// Reliably bring target app to foreground (compatible with AeroSpace/macOS spaces),
    /// then send Cmd+N (if newChat) and Cmd+V. Strictly NEVER presses Return/Enter.
    private func activateAndPaste(appPath: String, processName: String, bundleId: String?, newChat: Bool) {
        let trusted = isAccessibilityTrusted(prompt: false)
        log("activateAndPaste app=\(processName) newChat=\(newChat) axTrusted=\(trusted)")

        DispatchQueue.global(qos: .userInitiated).async {
            // 1. Use LaunchServices `open -a` so tiling WMs like AeroSpace switch workspace cleanly.
            let openProc = Process()
            openProc.executableURL = URL(fileURLWithPath: "/usr/bin/open")
            openProc.arguments = ["-a", appPath]
            try? openProc.run()
            openProc.waitUntilExit()

            // 2. Also activate via NSRunningApplication on main thread.
            DispatchQueue.main.sync {
                if let bid = bundleId,
                   let app = NSRunningApplication.runningApplications(withBundleIdentifier: bid).first {
                    if #available(macOS 14.0, *) {
                        NSApp.yieldActivation(to: app)
                    }
                    app.activate(options: .activateAllWindows)
                }
            }

            usleep(500_000) // 500ms for workspace/window focus settle

            // 3. Send Cmd+N (if newChat) and Cmd+V via CGEvent (NEVER Return/Enter).
            if newChat {
                self.sendCmdKey(45) // Cmd+N
                usleep(550_000)     // 550ms for new chat composer
            }
            self.sendCmdKey(9)      // Cmd+V
            self.log("sent CGEvent keys newChat=\(newChat) paste=true")
        }
    }

    @objc private func handleRequestAccessibility() {
        _ = isAccessibilityTrusted(prompt: true)
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
            NSWorkspace.shared.open(url)
        }
    }

    @objc private func handleSendToGemini() {
        guard let h = loadHandoff() else { return }
        hudPanel.orderOut(nil)
        markHandoffIdle()
        copyToClipboard(h.gemini_prompt)
        activateAndPaste(appPath: "/Applications/Gemini.app", processName: "Gemini", bundleId: "com.google.GeminiMacOS", newChat: true)
    }

    @objc private func handleSendToAntigravity() {
        guard let h = loadHandoff() else { return }
        hudPanel.orderOut(nil)
        markHandoffIdle()
        copyToClipboard(h.verify_prompt)
        activateAndPaste(appPath: "/Applications/Antigravity.app", processName: "Antigravity", bundleId: nil, newChat: false)
    }

    @objc private func handleOpenTaskFile() {
        guard let tf = loadHandoff()?.task_file else { return }
        NSWorkspace.shared.open(URL(fileURLWithPath: tf))
    }

    @objc private func handleToggleMode() {
        let next = (loadBridgeMode() == "auto") ? "approval" : "auto"
        setBridgeMode(next)
    }

    @objc private func handleQuit() {
        NSApplication.shared.terminate(nil)
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let delegate = AppDelegate()
app.delegate = delegate
app.run()

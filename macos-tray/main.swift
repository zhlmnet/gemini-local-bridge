import AppKit
import Foundation

struct HandoffPayload: Codable {
    var title: String
    var task_file: String?
    var project_dir: String?
    var gemini_prompt: String
    var verify_prompt: String
    var updated_at: String?
}

final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private var statusItem: NSStatusItem!
    private var menu: NSMenu!
    private var pollTimer: Timer?
    private var lastLoadedTimestamp: String?
    private var hasUnreadTask: Bool = false

    private var stateDir: URL {
        if let custom = ProcessInfo.processInfo.environment["GEMINI_LOCAL_BRIDGE_STATE_DIR"],
           !custom.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return URL(fileURLWithPath: custom, isDirectory: true)
        }
        return FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".gemini-local-bridge", isDirectory: true)
    }

    private var handoffFile: URL {
        stateDir.appendingPathComponent("handoff.json")
    }

    private var configFile: URL {
        stateDir.appendingPathComponent("config.json")
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        updateStatusTitle()

        menu = NSMenu()
        menu.delegate = self
        statusItem.menu = menu

        pollTimer = Timer.scheduledTimer(withTimeInterval: 2.0, repeats: true) { [weak self] _ in
            self?.checkForNewHandoff()
        }
        checkForNewHandoff()
    }

    private func loadHandoff() -> HandoffPayload? {
        guard let data = try? Data(contentsOf: handoffFile) else { return nil }
        return try? JSONDecoder().decode(HandoffPayload.self, from: data)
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

    private func checkForNewHandoff() {
        guard let h = loadHandoff() else { return }
        let ts = h.updated_at ?? h.title
        if lastLoadedTimestamp == nil {
            lastLoadedTimestamp = ts
            hasUnreadTask = true
            updateStatusTitle()
        } else if lastLoadedTimestamp != ts {
            lastLoadedTimestamp = ts
            hasUnreadTask = true
            updateStatusTitle()
        }
    }

    private func updateStatusTitle() {
        guard let button = statusItem?.button else { return }
        button.title = hasUnreadTask ? "⇄ GB ●" : "⇄ GB"
        button.toolTip = "Gemini Bridge 人工交接助手（点击操作，绝不自动回车）"
    }

    func menuWillOpen(_ menu: NSMenu) {
        rebuildMenu()
    }

    private func rebuildMenu() {
        menu.removeAllItems()
        let handoff = loadHandoff()
        let mode = loadBridgeMode()

        // Current task header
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

        // Action 1: Send to Gemini.app (New chat + Paste, NO auto-enter)
        let toGemini = NSMenuItem(
            title: "📤 唤起 Gemini.app → 新对话并粘贴（手动回车）",
            action: #selector(handleSendToGemini),
            keyEquivalent: "g"
        )
        toGemini.target = self
        toGemini.isEnabled = (handoff != nil)
        menu.addItem(toGemini)

        // Action 2: Send verification prompt back to Antigravity (Paste, NO auto-enter)
        let toAntigravity = NSMenuItem(
            title: "✅ 唤起 Antigravity → 粘贴验收信息（手动回车）",
            action: #selector(handleSendToAntigravity),
            keyEquivalent: "a"
        )
        toAntigravity.target = self
        toAntigravity.isEnabled = (handoff != nil)
        menu.addItem(toAntigravity)

        menu.addItem(NSMenuItem.separator())

        // Open TASK.md if present
        if let tf = handoff?.task_file, FileManager.default.fileExists(atPath: tf) {
            let openTask = NSMenuItem(
                title: "📄 打开任务单文件",
                action: #selector(handleOpenTaskFile),
                keyEquivalent: ""
            )
            openTask.target = self
            menu.addItem(openTask)
        }

        // Mode indicator & quick switch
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

    /// Human-initiated draft helper ONLY: activates app and pastes draft. NEVER presses Enter.
    private func activateAndPaste(appPath: String, processName: String, newChat: Bool) {
        let openTask = Process()
        openTask.executableURL = URL(fileURLWithPath: "/usr/bin/open")
        openTask.arguments = ["-a", appPath]
        try? openTask.run()
        openTask.waitUntilExit()

        let newChatCmd = newChat ? "keystroke \"n\" using command down\ndelay 0.45\n" : ""
        let script = """
        delay 0.35
        tell application "System Events"
            tell process "\(processName)"
                \(newChatCmd)keystroke "v" using command down
            end tell
        end tell
        """

        let osa = Process()
        osa.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        osa.arguments = ["-e", script]
        try? osa.run()
    }

    @objc private func handleSendToGemini() {
        guard let h = loadHandoff() else { return }
        hasUnreadTask = false
        updateStatusTitle()
        copyToClipboard(h.gemini_prompt)
        DispatchQueue.global(qos: .userInitiated).async {
            self.activateAndPaste(appPath: "/Applications/Gemini.app", processName: "Gemini", newChat: true)
        }
    }

    @objc private func handleSendToAntigravity() {
        guard let h = loadHandoff() else { return }
        copyToClipboard(h.verify_prompt)
        DispatchQueue.global(qos: .userInitiated).async {
            self.activateAndPaste(appPath: "/Applications/Antigravity.app", processName: "Antigravity", newChat: false)
        }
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

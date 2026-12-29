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

struct BridgeConfigSummary: Codable {
    var mode: String?
    var control_port: Int?
}

struct BridgeApprovalItem: Codable, Equatable {
    var id: String
    var source: String
    var action: String
    var command: String
    var cwd: String
    var risk: String
    var allow_prefix: String?
    var reason: String
    var status: String
}

struct BridgeJobItem: Codable, Equatable {
    var job_id: String
    var source: String
    var command: String
    var cwd: String
    var status: String
    var elapsed_ms: Int64?
}

struct BridgeTunnelSummary: Codable {
    var state: String?
    var public_origin: String?
    var mcp_url: String?
    var last_error: String?
}

struct BridgeApiState: Codable {
    var config: BridgeConfigSummary?
    var approvals: [BridgeApprovalItem]?
    var jobs: [BridgeJobItem]?
    var tunnel: BridgeTunnelSummary?
    var mcp_port: Int?
}

struct LocalTunnelSettings: Codable {
    var auto_start: Bool?
    var mcp_port: Int?
    var origin: String?
    var tunnel_token: String?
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

final class ApprovalHudPanel: NSPanel {
    private let visualView = NSVisualEffectView()
    private let riskBadge = NSTextField(labelWithString: "")
    private let queueLabel = NSTextField(labelWithString: "")
    private let closeButton = NSButton()
    private let metaLabel = NSTextField(labelWithString: "")
    private let cwdLabel = NSTextField(labelWithString: "")
    private let reasonLabel = NSTextField(labelWithString: "")
    private let scrollView = NSScrollView()
    private let commandTextView = NSTextView()
    private let allowOnceBtn = NSButton()
    private let allowPrefixBtn = NSButton()
    private let denyBtn = NSButton()

    private(set) var currentApprovalId: String?
    private var onDecision: ((String, String) -> Void)?
    private var onDismiss: ((String) -> Void)?

    init() {
        let rect = NSRect(x: 0, y: 0, width: 460, height: 268)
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

        visualView.frame = rect
        visualView.material = .hudWindow
        visualView.state = .active
        visualView.wantsLayer = true
        visualView.layer?.cornerRadius = 16
        visualView.layer?.borderWidth = 1.5
        visualView.layer?.borderColor = NSColor.systemOrange.withAlphaComponent(0.55).cgColor
        visualView.layer?.masksToBounds = true
        self.contentView = visualView

        // Header row
        riskBadge.frame = NSRect(x: 16, y: 232, width: 220, height: 22)
        riskBadge.font = NSFont.systemFont(ofSize: 14, weight: .bold)
        riskBadge.textColor = .systemOrange
        visualView.addSubview(riskBadge)

        queueLabel.frame = NSRect(x: 240, y: 233, width: 175, height: 18)
        queueLabel.font = NSFont.systemFont(ofSize: 11, weight: .medium)
        queueLabel.textColor = NSColor.white.withAlphaComponent(0.70)
        queueLabel.alignment = .right
        visualView.addSubview(queueLabel)

        closeButton.frame = NSRect(x: 424, y: 232, width: 22, height: 22)
        closeButton.title = "×"
        closeButton.isBordered = false
        closeButton.font = NSFont.systemFont(ofSize: 16, weight: .semibold)
        closeButton.contentTintColor = NSColor.white.withAlphaComponent(0.70)
        closeButton.target = self
        closeButton.action = #selector(clickedClose)
        visualView.addSubview(closeButton)

        // Metadata
        metaLabel.frame = NSRect(x: 16, y: 208, width: 428, height: 18)
        metaLabel.font = NSFont.systemFont(ofSize: 12, weight: .medium)
        metaLabel.textColor = NSColor.white.withAlphaComponent(0.92)
        metaLabel.lineBreakMode = .byTruncatingTail
        visualView.addSubview(metaLabel)

        cwdLabel.frame = NSRect(x: 16, y: 188, width: 428, height: 16)
        cwdLabel.font = NSFont.systemFont(ofSize: 11, weight: .regular)
        cwdLabel.textColor = NSColor.white.withAlphaComponent(0.72)
        cwdLabel.lineBreakMode = .byTruncatingMiddle
        visualView.addSubview(cwdLabel)

        reasonLabel.frame = NSRect(x: 16, y: 168, width: 428, height: 16)
        reasonLabel.font = NSFont.systemFont(ofSize: 11, weight: .regular)
        reasonLabel.textColor = NSColor.white.withAlphaComponent(0.65)
        reasonLabel.lineBreakMode = .byTruncatingTail
        visualView.addSubview(reasonLabel)

        // Scrollable command box
        scrollView.frame = NSRect(x: 16, y: 60, width: 428, height: 100)
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = false
        scrollView.borderType = .noBorder
        scrollView.drawsBackground = true
        scrollView.backgroundColor = NSColor.black.withAlphaComponent(0.45)
        scrollView.wantsLayer = true
        scrollView.layer?.cornerRadius = 8
        scrollView.layer?.borderWidth = 1
        scrollView.layer?.borderColor = NSColor.white.withAlphaComponent(0.14).cgColor

        commandTextView.frame = NSRect(x: 0, y: 0, width: 424, height: 100)
        commandTextView.isEditable = false
        commandTextView.isSelectable = true
        commandTextView.drawsBackground = false
        commandTextView.font = NSFont.monospacedSystemFont(ofSize: 12, weight: .regular)
        commandTextView.textColor = NSColor.white.withAlphaComponent(0.95)
        commandTextView.textContainerInset = NSSize(width: 8, height: 8)
        commandTextView.isVerticallyResizable = true
        commandTextView.isHorizontallyResizable = false
        commandTextView.autoresizingMask = [.width]
        commandTextView.textContainer?.widthTracksTextView = true
        scrollView.documentView = commandTextView
        visualView.addSubview(scrollView)

        // Action buttons
        allowOnceBtn.bezelStyle = .rounded
        allowOnceBtn.title = "允许一次"
        allowOnceBtn.contentTintColor = .systemGreen
        allowOnceBtn.font = NSFont.systemFont(ofSize: 12, weight: .semibold)
        allowOnceBtn.target = self
        allowOnceBtn.action = #selector(clickedAllowOnce)
        visualView.addSubview(allowOnceBtn)

        allowPrefixBtn.bezelStyle = .rounded
        allowPrefixBtn.title = "允许同类"
        allowPrefixBtn.contentTintColor = .systemCyan
        allowPrefixBtn.font = NSFont.systemFont(ofSize: 12, weight: .medium)
        allowPrefixBtn.target = self
        allowPrefixBtn.action = #selector(clickedAllowPrefix)
        visualView.addSubview(allowPrefixBtn)

        denyBtn.bezelStyle = .rounded
        denyBtn.title = "拒绝"
        denyBtn.contentTintColor = .systemRed
        denyBtn.font = NSFont.systemFont(ofSize: 12, weight: .semibold)
        denyBtn.target = self
        denyBtn.action = #selector(clickedDeny)
        visualView.addSubview(denyBtn)
    }

    func showApproval(
        _ item: BridgeApprovalItem,
        totalPending: Int,
        onDecision: @escaping (String, String) -> Void,
        onDismiss: @escaping (String) -> Void
    ) {
        self.currentApprovalId = item.id
        self.onDecision = onDecision
        self.onDismiss = onDismiss

        let isHigh = (item.risk.lowercased() == "high")
        if isHigh {
            riskBadge.stringValue = "⚠️ 高危命令 · 需人工审批"
            riskBadge.textColor = .systemRed
            visualView.layer?.borderColor = NSColor.systemRed.withAlphaComponent(0.75).cgColor
        } else {
            riskBadge.stringValue = "🛡️ 待审批操作"
            riskBadge.textColor = .systemOrange
            visualView.layer?.borderColor = NSColor.systemOrange.withAlphaComponent(0.55).cgColor
        }

        queueLabel.stringValue = totalPending > 1 ? "待审队列：共 \(totalPending) 条" : "本地控制面原生审批"
        metaLabel.stringValue = "动作：\(item.action)    来源：\(item.source)"
        cwdLabel.stringValue = "目录：\(item.cwd)"
        reasonLabel.stringValue = item.reason.isEmpty ? "" : "原因：\(item.reason)"
        commandTextView.string = item.command
        commandTextView.scrollToBeginningOfDocument(nil)

        let prefix = item.allow_prefix?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !prefix.isEmpty {
            let shortPrefix = prefix.count > 18 ? String(prefix.prefix(15)) + "..." : prefix
            allowPrefixBtn.title = "允许同类 (\(shortPrefix))"
            allowPrefixBtn.isHidden = false
            allowOnceBtn.frame = NSRect(x: 16, y: 16, width: 108, height: 32)
            allowPrefixBtn.frame = NSRect(x: 132, y: 16, width: 212, height: 32)
            denyBtn.frame = NSRect(x: 352, y: 16, width: 92, height: 32)
        } else {
            allowPrefixBtn.isHidden = true
            allowOnceBtn.frame = NSRect(x: 16, y: 16, width: 210, height: 32)
            denyBtn.frame = NSRect(x: 234, y: 16, width: 210, height: 32)
        }

        if !self.isVisible, let screen = NSScreen.main {
            let vf = screen.visibleFrame
            let x = vf.maxX - frame.width - 24
            let y = vf.maxY - frame.height - 24
            setFrameOrigin(NSPoint(x: x, y: y))
        }
        orderFrontRegardless()
    }

    func hideCard() {
        currentApprovalId = nil
        orderOut(nil)
    }

    @objc private func clickedAllowOnce() {
        guard let id = currentApprovalId else { return }
        hideCard()
        onDecision?(id, "allow_once")
    }

    @objc private func clickedAllowPrefix() {
        guard let id = currentApprovalId else { return }
        hideCard()
        onDecision?(id, "allow_prefix")
    }

    @objc private func clickedDeny() {
        guard let id = currentApprovalId else { return }
        hideCard()
        onDecision?(id, "deny")
    }

    @objc private func clickedClose() {
        guard let id = currentApprovalId else {
            hideCard()
            return
        }
        hideCard()
        onDismiss?(id)
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private var statusItem: NSStatusItem!
    private var menu: NSMenu!
    private var handoffTimer: Timer?
    private var stateTimer: Timer?
    private var hudPanel = FloatingArrowPanel()
    private var approvalPanel = ApprovalHudPanel()
    private var lastShownKey: String = ""
    private var currentDirection: String = "idle"

    private var urlSession: URLSession!
    private var isPollingState: Bool = false
    private var liveMode: String?
    private var liveTunnel: BridgeTunnelSummary?
    private var pendingApprovals: [BridgeApprovalItem] = []
    private var runningJobs: [BridgeJobItem] = []
    private var dismissedApprovalIds = Set<String>()
    private var managedBridgeProcess: Process?

    private var stateDir: URL {
        if let custom = ProcessInfo.processInfo.environment["GEMINI_LOCAL_BRIDGE_STATE_DIR"],
           !custom.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return URL(fileURLWithPath: custom, isDirectory: true)
        }
        return FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".gemini-local-bridge", isDirectory: true)
    }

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
        stateDir.appendingPathComponent("config.json")
    }

    private var runtimeFile: URL {
        stateDir.appendingPathComponent("runtime.json")
    }

    private var tunnelSettingsFile: URL {
        stateDir.appendingPathComponent("tunnel.json")
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 1.0
        cfg.timeoutIntervalForResource = 1.0
        cfg.waitsForConnectivity = false
        urlSession = URLSession(configuration: cfg)

        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        updateStatusTitle()

        menu = NSMenu()
        menu.delegate = self
        statusItem.menu = menu

        let tunnelCfg = loadTunnelSettings()
        if tunnelCfg?.auto_start ?? true {
            startManagedBridgeIfNeeded()
        }

        handoffTimer = Timer.scheduledTimer(withTimeInterval: 0.6, repeats: true) { [weak self] _ in
            self?.pollHandoff()
        }
        stateTimer = Timer.scheduledTimer(withTimeInterval: 0.8, repeats: true) { [weak self] _ in
            self?.pollBridgeState()
        }
        pollHandoff()
        pollBridgeState()
    }

    func applicationWillTerminate(_ notification: Notification) {
        stopManagedBridge()
    }

    private func loadTunnelSettings() -> LocalTunnelSettings? {
        guard let data = try? Data(contentsOf: tunnelSettingsFile) else { return nil }
        return try? JSONDecoder().decode(LocalTunnelSettings.self, from: data)
    }

    private func resolveBridgeBinary() -> URL? {
        let fm = FileManager.default
        let bundled = Bundle.main.bundleURL
            .appendingPathComponent("Contents/MacOS/gemini-local-bridge")
        if fm.isExecutableFile(atPath: bundled.path) {
            return bundled
        }
        let repoBin = Bundle.main.bundleURL
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("target/release/gemini-local-bridge")
        if fm.isExecutableFile(atPath: repoBin.path) {
            return repoBin
        }
        for candidate in ["/opt/homebrew/bin/gemini-local-bridge", "/usr/local/bin/gemini-local-bridge"] {
            if fm.isExecutableFile(atPath: candidate) {
                return URL(fileURLWithPath: candidate)
            }
        }
        return nil
    }

    private func startManagedBridgeIfNeeded() {
        if let proc = managedBridgeProcess, proc.isRunning {
            return
        }
        let mcpPort = loadTunnelSettings()?.mcp_port ?? 47645
        guard let healthUrl = URL(string: "http://127.0.0.1:\(mcpPort)/healthz") else {
            startManagedBridge()
            return
        }
        urlSession.dataTask(with: healthUrl) { [weak self] _, resp, _ in
            if let http = resp as? HTTPURLResponse, http.statusCode == 200 {
                self?.log("bridge already running on 127.0.0.1:\(mcpPort), reusing")
                return
            }
            DispatchQueue.main.async {
                self?.startManagedBridge()
            }
        }.resume()
    }

    private func startManagedBridge() {
        stopManagedBridge()
        guard let bin = resolveBridgeBinary() else {
            log("gemini-local-bridge binary not found")
            return
        }
        let settings = loadTunnelSettings()
        let mcpPort = settings?.mcp_port ?? 47645
        var args = ["tunnel", "--mcp-port", String(mcpPort)]
        if let token = settings?.tunnel_token, !token.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
           let origin = settings?.origin, !origin.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            args.append(contentsOf: ["--tunnel-token", token, "--origin", origin])
        }

        let proc = Process()
        proc.executableURL = bin
        proc.arguments = args
        var env = ProcessInfo.processInfo.environment
        let basePath = env["PATH"] ?? "/usr/bin:/bin"
        env["PATH"] = "/opt/homebrew/bin:/usr/local/bin:\(basePath)"
        proc.environment = env

        let logUrl = URL(fileURLWithPath: "/tmp/gemini-bridge-service.log")
        FileManager.default.createFile(atPath: logUrl.path, contents: nil)
        if let fh = try? FileHandle(forWritingTo: logUrl) {
            fh.seekToEndOfFile()
            proc.standardOutput = fh
            proc.standardError = fh
        }

        do {
            try proc.run()
            managedBridgeProcess = proc
            log("started built-in gemini-local-bridge tunnel pid=\(proc.processIdentifier)")
        } catch {
            log("failed to start gemini-local-bridge: \(error)")
        }
    }

    private func stopManagedBridge() {
        guard let proc = managedBridgeProcess else { return }
        if proc.isRunning {
            proc.terminate()
            let deadline = Date().addingTimeInterval(2.0)
            while proc.isRunning && Date() < deadline {
                usleep(50_000)
            }
            if proc.isRunning {
                kill(proc.processIdentifier, SIGKILL)
            }
            log("stopped built-in gemini-local-bridge tunnel")
        }
        managedBridgeProcess = nil
    }

    private func discoverControlPort() -> Int {
        if let data = try? Data(contentsOf: runtimeFile),
           let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           let port = obj["control_port"] as? Int, port > 0 {
            return port
        }
        if let data = try? Data(contentsOf: configFile),
           let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           let port = obj["control_port"] as? Int, port > 0 {
            return port
        }
        return 47650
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
        currentDirection = "idle"
        updateStatusTitle()
    }

    private func loadBridgeMode() -> String {
        if let m = liveMode, !m.isEmpty {
            return m
        }
        guard let data = try? Data(contentsOf: configFile),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let mode = obj["mode"] as? String else {
            return "approval"
        }
        return mode
    }

    private func writeBridgeModeToConfig(_ mode: String) {
        guard let data = try? Data(contentsOf: configFile),
              var obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return
        }
        obj["mode"] = mode
        if let out = try? JSONSerialization.data(withJSONObject: obj, options: [.prettyPrinted, .sortedKeys]) {
            try? out.write(to: configFile, options: .atomic)
        }
    }

    private func setBridgeMode(_ mode: String) {
        let port = discoverControlPort()
        guard let url = URL(string: "http://127.0.0.1:\(port)/api/mode") else {
            writeBridgeModeToConfig(mode)
            return
        }
        var req = URLRequest(url: url, timeoutInterval: 1.0)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try? JSONSerialization.data(withJSONObject: ["mode": mode])

        urlSession.dataTask(with: req) { [weak self] _, response, error in
            let ok = (error == nil) && ((response as? HTTPURLResponse)?.statusCode == 200)
            DispatchQueue.main.async {
                guard let self = self else { return }
                if ok {
                    self.liveMode = mode
                    self.pollBridgeState()
                } else {
                    self.writeBridgeModeToConfig(mode)
                    self.liveMode = mode
                }
            }
        }.resume()
    }

    private func decideApproval(id: String, decision: String) {
        let port = discoverControlPort()
        guard let url = URL(string: "http://127.0.0.1:\(port)/api/approvals/\(id)/decide") else {
            return
        }
        var req = URLRequest(url: url, timeoutInterval: 1.5)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try? JSONSerialization.data(withJSONObject: ["decision": decision])

        // Optimistically remove from local pending list so UI feels instantaneous
        pendingApprovals.removeAll { $0.id == id }
        dismissedApprovalIds.remove(id)
        if approvalPanel.currentApprovalId == id {
            approvalPanel.hideCard()
        }
        updateStatusTitle()

        urlSession.dataTask(with: req) { [weak self] _, _, _ in
            DispatchQueue.main.async {
                self?.pollBridgeState()
            }
        }.resume()
    }

    private func stopShellJob(jobId: String) {
        let port = discoverControlPort()
        guard let url = URL(string: "http://127.0.0.1:\(port)/api/jobs/\(jobId)/stop") else {
            return
        }
        var req = URLRequest(url: url, timeoutInterval: 1.5)
        req.httpMethod = "POST"
        urlSession.dataTask(with: req) { [weak self] _, _, _ in
            DispatchQueue.main.async {
                self?.pollBridgeState()
            }
        }.resume()
    }

    private func pollBridgeState() {
        if isPollingState { return }
        let port = discoverControlPort()
        guard let url = URL(string: "http://127.0.0.1:\(port)/api/state") else { return }
        isPollingState = true

        var req = URLRequest(url: url, timeoutInterval: 1.0)
        req.httpMethod = "GET"

        urlSession.dataTask(with: req) { [weak self] data, response, error in
            DispatchQueue.main.async {
                guard let self = self else { return }
                self.isPollingState = false

                guard error == nil,
                      let http = response as? HTTPURLResponse,
                      http.statusCode == 200,
                      let data = data,
                      let decoded = try? JSONDecoder().decode(BridgeApiState.self, from: data) else {
                    return
                }

                if let mode = decoded.config?.mode {
                    self.liveMode = mode
                }
                self.liveTunnel = decoded.tunnel

                let pending = (decoded.approvals ?? []).filter { $0.status == "pending" }
                let running = (decoded.jobs ?? []).filter { $0.status == "running" }
                self.pendingApprovals = pending
                self.runningJobs = running

                let pendingIds = Set(pending.map { $0.id })
                self.dismissedApprovalIds = self.dismissedApprovalIds.intersection(pendingIds)

                self.updateStatusTitle()
                self.syncApprovalHud()
            }
        }.resume()
    }

    private func syncApprovalHud() {
        if let curId = approvalPanel.currentApprovalId {
            if let updated = pendingApprovals.first(where: { $0.id == curId }) {
                approvalPanel.showApproval(
                    updated,
                    totalPending: pendingApprovals.count,
                    onDecision: { [weak self] id, decision in
                        self?.decideApproval(id: id, decision: decision)
                    },
                    onDismiss: { [weak self] id in
                        self?.dismissedApprovalIds.insert(id)
                    }
                )
                return
            } else {
                approvalPanel.hideCard()
            }
        }

        if let nextItem = pendingApprovals.first(where: { !dismissedApprovalIds.contains($0.id) }) {
            approvalPanel.showApproval(
                nextItem,
                totalPending: pendingApprovals.count,
                onDecision: { [weak self] id, decision in
                    self?.decideApproval(id: id, decision: decision)
                },
                onDismiss: { [weak self] id in
                    self?.dismissedApprovalIds.insert(id)
                }
            )
        }
    }

    private func pollHandoff() {
        guard let h = loadHandoff() else { return }
        let dir = h.direction ?? "idle"
        currentDirection = dir
        updateStatusTitle()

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

    private func updateStatusTitle() {
        guard let button = statusItem?.button else { return }
        if !pendingApprovals.isEmpty {
            button.title = "⚠️ \(pendingApprovals.count)待审 GB"
            button.toolTip = "Gemini Bridge：有 \(pendingApprovals.count) 条待审批操作（点击原生审批，绝不自动回车）"
            return
        }
        switch currentDirection {
        case "to_gemini":
            button.title = "《= GB"
        case "to_antigravity":
            button.title = "GB =》"
        default:
            button.title = "⇄ GB"
        }
        button.toolTip = "Gemini Bridge 人工交接与原生审批助手（绝不自动回车）"
    }

    func menuWillOpen(_ menu: NSMenu) {
        rebuildMenu()
    }

    private func truncate(_ text: String, maxLen: Int) -> String {
        let singleLine = text.replacingOccurrences(of: "\n", with: " ")
        if singleLine.count <= maxLen {
            return singleLine
        }
        return String(singleLine.prefix(maxLen - 3)) + "..."
    }

    private func rebuildMenu() {
        menu.removeAllItems()
        let handoff = loadHandoff()
        let mode = loadBridgeMode()
        let trusted = isAccessibilityTrusted(prompt: false)

        // 1. Pending Approvals Section (native browser-free approval)
        if !pendingApprovals.isEmpty {
            let aprHeader = NSMenuItem(
                title: "⚠️ 待审批操作（\(pendingApprovals.count)）",
                action: nil,
                keyEquivalent: ""
            )
            aprHeader.isEnabled = false
            menu.addItem(aprHeader)

            for item in pendingApprovals {
                let prefixIcon = (item.risk.lowercased() == "high") ? "🔴 [高危]" : "🟠"
                let summary = "\(prefixIcon) \(item.action): \(truncate(item.command, maxLen: 42))"
                let aprMenuItem = NSMenuItem(title: summary, action: nil, keyEquivalent: "")
                let sub = NSMenu()

                let cwdInfo = NSMenuItem(title: "目录：\(truncate(item.cwd, maxLen: 48))", action: nil, keyEquivalent: "")
                cwdInfo.isEnabled = false
                sub.addItem(cwdInfo)
                sub.addItem(NSMenuItem.separator())

                let allowOnce = NSMenuItem(
                    title: "✅ 允许一次",
                    action: #selector(handleMenuApprovalDecision(_:)),
                    keyEquivalent: ""
                )
                allowOnce.target = self
                allowOnce.representedObject = ["id": item.id, "decision": "allow_once"]
                sub.addItem(allowOnce)

                if let ap = item.allow_prefix?.trimmingCharacters(in: .whitespacesAndNewlines), !ap.isEmpty {
                    let allowPrefix = NSMenuItem(
                        title: "✨ 允许同类 (\(ap))",
                        action: #selector(handleMenuApprovalDecision(_:)),
                        keyEquivalent: ""
                    )
                    allowPrefix.target = self
                    allowPrefix.representedObject = ["id": item.id, "decision": "allow_prefix"]
                    sub.addItem(allowPrefix)
                }

                let deny = NSMenuItem(
                    title: "⛔ 拒绝",
                    action: #selector(handleMenuApprovalDecision(_:)),
                    keyEquivalent: ""
                )
                deny.target = self
                deny.representedObject = ["id": item.id, "decision": "deny"]
                sub.addItem(deny)

                sub.addItem(NSMenuItem.separator())

                let showCard = NSMenuItem(
                    title: "🪟 弹出审批详情卡片",
                    action: #selector(handleShowApprovalCard(_:)),
                    keyEquivalent: ""
                )
                showCard.target = self
                showCard.representedObject = item.id
                sub.addItem(showCard)

                aprMenuItem.submenu = sub
                menu.addItem(aprMenuItem)
            }
            menu.addItem(NSMenuItem.separator())
        }

        // 2. Running Shell Jobs Section
        if !runningJobs.isEmpty {
            let jobHeader = NSMenuItem(
                title: "⚙️ 运行中的 Shell 作业（\(runningJobs.count)）",
                action: nil,
                keyEquivalent: ""
            )
            jobHeader.isEnabled = false
            menu.addItem(jobHeader)

            for job in runningJobs {
                let jobItem = NSMenuItem(
                    title: "▶ \(truncate(job.command, maxLen: 44))",
                    action: nil,
                    keyEquivalent: ""
                )
                let sub = NSMenu()
                let stopItem = NSMenuItem(
                    title: "🛑 停止进程树 (\(job.job_id))",
                    action: #selector(handleStopJob(_:)),
                    keyEquivalent: ""
                )
                stopItem.target = self
                stopItem.representedObject = job.job_id
                sub.addItem(stopItem)
                jobItem.submenu = sub
                menu.addItem(jobItem)
            }
            menu.addItem(NSMenuItem.separator())
        }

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

        // Built-in tunnel status & controls
        let tunnelRunning = (liveTunnel?.state == "running")
        let tunnelStarting = (liveTunnel?.state == "starting")
        let managedAlive = (managedBridgeProcess?.isRunning == true)
        let tunnelStatusText: String
        if tunnelRunning {
            tunnelStatusText = "🟢 内置隧道运行中"
        } else if tunnelStarting || managedAlive {
            tunnelStatusText = "🟡 内置隧道启动中..."
        } else {
            tunnelStatusText = "⚪ 内置隧道未运行"
        }
        let tunnelHeader = NSMenuItem(title: tunnelStatusText, action: nil, keyEquivalent: "")
        tunnelHeader.isEnabled = false
        menu.addItem(tunnelHeader)

        if let mcpUrl = liveTunnel?.mcp_url, !mcpUrl.isEmpty {
            let copyMcp = NSMenuItem(title: "📋 复制 MCP HTTPS 地址", action: #selector(handleCopyMcpUrl), keyEquivalent: "c")
            copyMcp.target = self
            menu.addItem(copyMcp)
        }

        if managedAlive {
            let restartTunnel = NSMenuItem(title: "🔄 重启内置隧道", action: #selector(handleRestartTunnel), keyEquivalent: "")
            restartTunnel.target = self
            menu.addItem(restartTunnel)

            let stopTunnel = NSMenuItem(title: "⏹ 停止内置隧道", action: #selector(handleStopTunnel), keyEquivalent: "")
            stopTunnel.target = self
            menu.addItem(stopTunnel)
        } else if !tunnelRunning {
            let startTunnel = NSMenuItem(title: "🚀 启动内置隧道", action: #selector(handleStartTunnel), keyEquivalent: "")
            startTunnel.target = self
            menu.addItem(startTunnel)
        }

        menu.addItem(NSMenuItem.separator())

        let quitItem = NSMenuItem(title: "退出 Gemini Bridge 助手（同时停止内置隧道）", action: #selector(handleQuit), keyEquivalent: "q")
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

    /// Find the bottom-most editable AXTextArea/AXTextField (the chat composer) in `pid`
    /// and focus + click it so Electron/Chromium restores real DOM keyboard focus before Cmd+V.
    private func focusBottomTextArea(pid: pid_t) -> Bool {
        let appElem = AXUIElementCreateApplication(pid)
        // Hint Electron/Chromium apps to expose their AX tree if not already active.
        AXUIElementSetAttributeValue(appElem, "AXManualAccessibility" as CFString, kCFBooleanTrue)

        var windowRef: CFTypeRef?
        var targetWin: AXUIElement?
        if AXUIElementCopyAttributeValue(appElem, kAXFocusedWindowAttribute as CFString, &windowRef) == .success,
           let w = windowRef {
            targetWin = (w as! AXUIElement)
        } else if AXUIElementCopyAttributeValue(appElem, kAXWindowsAttribute as CFString, &windowRef) == .success,
                  let wins = windowRef as? [AXUIElement], let first = wins.first {
            targetWin = first
        }
        guard let rootWin = targetWin else { return false }

        var bestElem: AXUIElement?
        var bestRect = CGRect.zero
        var visited = 0

        func walk(_ elem: AXUIElement, _ depth: Int) {
            if depth > 18 || visited > 1500 { return }
            visited += 1

            var roleRef: CFTypeRef?
            if AXUIElementCopyAttributeValue(elem, kAXRoleAttribute as CFString, &roleRef) == .success,
               let role = roleRef as? String {
                if role == (kAXTextAreaRole as String) || role == (kAXTextFieldRole as String) {
                    var posRef: CFTypeRef?
                    var sizeRef: CFTypeRef?
                    var pos = CGPoint.zero
                    var size = CGSize.zero
                    if AXUIElementCopyAttributeValue(elem, kAXPositionAttribute as CFString, &posRef) == .success,
                       let pv = posRef, AXValueGetValue(pv as! AXValue, .cgPoint, &pos),
                       AXUIElementCopyAttributeValue(elem, kAXSizeAttribute as CFString, &sizeRef) == .success,
                       let sv = sizeRef, AXValueGetValue(sv as! AXValue, .cgSize, &size) {
                        if size.width >= 140 && size.height >= 20 {
                            // Prefer the bottom-most wide text area (largest Y in AX coordinates)
                            if bestElem == nil || pos.y > bestRect.origin.y {
                                bestElem = elem
                                bestRect = CGRect(origin: pos, size: size)
                            }
                        }
                    }
                }
            }

            var childrenRef: CFTypeRef?
            if AXUIElementCopyAttributeValue(elem, kAXChildrenAttribute as CFString, &childrenRef) == .success,
               let children = childrenRef as? [AXUIElement] {
                for child in children {
                    walk(child, depth + 1)
                }
            }
        }

        walk(rootWin, 0)

        guard let target = bestElem else { return false }
        AXUIElementSetAttributeValue(target, kAXFocusedAttribute as CFString, kCFBooleanTrue)

        // Click inside the composer (slightly left-of-center) to guarantee Electron DOM focus.
        let clickPoint = CGPoint(
            x: bestRect.origin.x + min(bestRect.width * 0.35, 160),
            y: bestRect.origin.y + bestRect.height * 0.5
        )
        if let src = CGEventSource(stateID: .hidSystemState),
           let down = CGEvent(mouseEventSource: src, mouseType: .leftMouseDown, mouseCursorPosition: clickPoint, mouseButton: .left),
           let up = CGEvent(mouseEventSource: src, mouseType: .leftMouseUp, mouseCursorPosition: clickPoint, mouseButton: .left) {
            down.post(tap: .cghidEventTap)
            usleep(25_000)
            up.post(tap: .cghidEventTap)
        }
        return true
    }

    /// Reliably bring target app to foreground (compatible with AeroSpace/macOS spaces),
    /// then focus composer & send Cmd+N (if newChat) and Cmd+V. Strictly NEVER presses Return/Enter.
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

            // 2. Also activate via NSRunningApplication on main thread and wait until frontmost.
            var becameFrontmost = false
            var targetPid: pid_t?
            for attempt in 0..<20 {
                let (currentFront, pid): (String?, pid_t?) = DispatchQueue.main.sync {
                    var foundPid: pid_t?
                    if let bid = bundleId,
                       let app = NSRunningApplication.runningApplications(withBundleIdentifier: bid).first {
                        foundPid = app.processIdentifier
                        if attempt == 0 || attempt == 5 {
                            if #available(macOS 14.0, *) {
                                NSApp.yieldActivation(to: app)
                            }
                            app.activate(options: .activateAllWindows)
                        }
                    }
                    return (NSWorkspace.shared.frontmostApplication?.bundleIdentifier, foundPid)
                }
                if let p = pid { targetPid = p }
                if let bid = bundleId, currentFront == bid {
                    becameFrontmost = true
                    break
                }
                usleep(100_000) // 100ms poll (up to 2.0s max)
            }

            // Settle delay so Electron/SwiftUI composer restores window state after workspace switch.
            usleep(becameFrontmost ? 300_000 : 500_000)

            // 3. When returning to an existing chat (e.g. Antigravity), explicitly focus its bottom composer.
            var composerFocused = false
            if !newChat, let pid = targetPid {
                composerFocused = self.focusBottomTextArea(pid: pid)
                if composerFocused {
                    usleep(180_000)
                }
            }

            // 4. Send Cmd+N (if newChat) and Cmd+V via CGEvent (NEVER Return/Enter).
            if newChat {
                self.sendCmdKey(45) // Cmd+N
                usleep(550_000)     // 550ms for new chat composer
            }
            self.sendCmdKey(9)      // Cmd+V
            self.log("sent CGEvent keys newChat=\(newChat) paste=true frontmostConfirmed=\(becameFrontmost) composerFocused=\(composerFocused)")
        }
    }

    @objc private func handleMenuApprovalDecision(_ sender: NSMenuItem) {
        guard let payload = sender.representedObject as? [String: String],
              let id = payload["id"],
              let decision = payload["decision"] else {
            return
        }
        decideApproval(id: id, decision: decision)
    }

    @objc private func handleShowApprovalCard(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? String,
              let item = pendingApprovals.first(where: { $0.id == id }) else {
            return
        }
        dismissedApprovalIds.remove(id)
        approvalPanel.showApproval(
            item,
            totalPending: pendingApprovals.count,
            onDecision: { [weak self] aprId, decision in
                self?.decideApproval(id: aprId, decision: decision)
            },
            onDismiss: { [weak self] aprId in
                self?.dismissedApprovalIds.insert(aprId)
            }
        )
    }

    @objc private func handleStopJob(_ sender: NSMenuItem) {
        guard let jobId = sender.representedObject as? String else { return }
        stopShellJob(jobId: jobId)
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
        activateAndPaste(appPath: "/Applications/Antigravity.app", processName: "Antigravity", bundleId: "com.google.antigravity", newChat: false)
    }

    @objc private func handleOpenTaskFile() {
        guard let tf = loadHandoff()?.task_file else { return }
        NSWorkspace.shared.open(URL(fileURLWithPath: tf))
    }

    @objc private func handleToggleMode() {
        let next = (loadBridgeMode() == "auto") ? "approval" : "auto"
        setBridgeMode(next)
    }

    @objc private func handleCopyMcpUrl() {
        guard let url = liveTunnel?.mcp_url, !url.isEmpty else { return }
        copyToClipboard(url)
    }

    @objc private func handleStartTunnel() {
        startManagedBridge()
    }

    @objc private func handleRestartTunnel() {
        startManagedBridge()
    }

    @objc private func handleStopTunnel() {
        stopManagedBridge()
        liveTunnel = nil
    }

    @objc private func handleQuit() {
        stopManagedBridge()
        NSApplication.shared.terminate(nil)
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let delegate = AppDelegate()
app.delegate = delegate
app.run()

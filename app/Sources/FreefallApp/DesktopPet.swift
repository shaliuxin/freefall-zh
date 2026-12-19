import AppKit
import Combine
import FreefallClient
import FreefallCore
import SwiftUI

/// 常驻桌面的 Freefall 原生水滴宠物：
/// - 可随意拖动，自动记住位置；
/// - 单击打开/收起命令面板，双击直接开始或停止语音输入，右键呼出快捷菜单；
/// - 默认设置 `sharingType = .none`，截屏时自动隐身，不干扰 AI 看屏。
final class DesktopPetController: NSObject {
    static let panelSize = NSSize(width: 124, height: 102)
    private static let originXKey = "desktopPetOriginX"
    private static let originYKey = "desktopPetOriginY"

    private let state: AppState
    private let onOpenCommandBox: () -> Void
    private let onToggleVoice: () -> Void
    private let onOpenHistory: () -> Void
    private let onOpenSettings: () -> Void

    private var panel: DesktopPetPanel?
    private var cancellables: Set<AnyCancellable> = []

    init(
        state: AppState,
        onOpenCommandBox: @escaping () -> Void,
        onToggleVoice: @escaping () -> Void,
        onOpenHistory: @escaping () -> Void,
        onOpenSettings: @escaping () -> Void
    ) {
        self.state = state
        self.onOpenCommandBox = onOpenCommandBox
        self.onToggleVoice = onToggleVoice
        self.onOpenHistory = onOpenHistory
        self.onOpenSettings = onOpenSettings
        super.init()

        state.$showDesktopPet
            .receive(on: DispatchQueue.main)
            .sink { [weak self] show in
                if show { self?.show() } else { self?.hide() }
            }
            .store(in: &cancellables)

        state.$letModelSeeFreefall
            .receive(on: DispatchQueue.main)
            .sink { [weak self] visible in
                self?.panel?.sharingType = visible ? .readOnly : .none
            }
            .store(in: &cancellables)
    }

    func show() {
        if let panel {
            panel.sharingType = state.letModelSeeFreefall ? .readOnly : .none
            panel.orderFrontRegardless()
            return
        }
        let origin = savedOrigin() ?? defaultOrigin()
        let frame = NSRect(origin: origin, size: Self.panelSize)
        let p = DesktopPetPanel(contentRect: frame)
        p.sharingType = state.letModelSeeFreefall ? .readOnly : .none
        p.onSingleClick = { [weak self] in self?.onOpenCommandBox() }
        p.onDoubleClick = { [weak self] in self?.onToggleVoice() }
        p.onRightClick = { [weak self] point, view in self?.showContextMenu(at: point, in: view) }
        p.onMoved = { [weak self] pt in self?.saveOrigin(pt) }

        let root = DesktopPetView(state: state, buddy: state.overlay.model)
        let host = NSHostingView(rootView: root)
        host.frame = NSRect(origin: .zero, size: Self.panelSize)
        host.autoresizingMask = [.width, .height]
        p.contentView = host
        p.orderFrontRegardless()
        panel = p
    }

    func hide() {
        panel?.orderOut(nil)
    }

    func resetPosition() {
        let origin = defaultOrigin()
        saveOrigin(origin)
        panel?.setFrameOrigin(origin)
    }

    /// 桌宠当前在屏幕上的矩形，用于让命令面板就近弹出。
    var screenFrame: NSRect? {
        guard let p = panel, p.isVisible else { return nil }
        return p.frame
    }

    private func defaultOrigin() -> NSPoint {
        let visible = (NSScreen.main ?? NSScreen.screens.first)?.visibleFrame
            ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        return NSPoint(
            x: visible.maxX - Self.panelSize.width - 20,
            y: visible.minY + 24
        )
    }

    private func savedOrigin() -> NSPoint? {
        let d = state.defaults
        guard d.object(forKey: Self.originXKey) != nil,
              d.object(forKey: Self.originYKey) != nil
        else { return nil }
        let pt = NSPoint(x: d.double(forKey: Self.originXKey), y: d.double(forKey: Self.originYKey))
        let rect = NSRect(origin: pt, size: Self.panelSize)
        let onAnyScreen = NSScreen.screens.contains { $0.visibleFrame.intersects(rect) }
        return onAnyScreen ? pt : nil
    }

    private func saveOrigin(_ origin: NSPoint) {
        state.defaults.set(Double(origin.x), forKey: Self.originXKey)
        state.defaults.set(Double(origin.y), forKey: Self.originYKey)
    }

    private func showContextMenu(at point: NSPoint, in view: NSView) {
        let m = NSMenu()
        m.autoenablesItems = false

        let openItem = NSMenuItem(title: "打开命令面板", action: #selector(menuOpenCommand), keyEquivalent: "")
        openItem.target = self
        m.addItem(openItem)

        let voiceTitle = state.listening ? "停止语音输入" : "开始语音输入（双击桌宠）"
        let voiceItem = NSMenuItem(title: voiceTitle, action: #selector(menuToggleVoice), keyEquivalent: "")
        voiceItem.target = self
        m.addItem(voiceItem)

        if state.current != nil || state.menuBarActivity.isActive {
            let stopItem = NSMenuItem(title: "停止当前任务（Esc × 2）", action: #selector(menuStopTask), keyEquivalent: "")
            stopItem.target = self
            m.addItem(stopItem)
        }

        m.addItem(.separator())

        let modeMenu = NSMenu()
        for mode in InputMode.allCases {
            let item = NSMenuItem(title: mode.title, action: #selector(menuSelectMode(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = mode.rawValue
            item.state = state.mode == mode ? .on : .off
            item.isEnabled = !(mode == .drive && !state.driveConsent)
            modeMenu.addItem(item)
        }
        let modeRoot = NSMenuItem(title: "运行模式（当前：\(state.mode.title)）", action: nil, keyEquivalent: "")
        modeRoot.submenu = modeMenu
        m.addItem(modeRoot)

        m.addItem(.separator())

        let historyItem = NSMenuItem(title: "历史记录…", action: #selector(menuHistory), keyEquivalent: "")
        historyItem.target = self
        m.addItem(historyItem)

        let settingsItem = NSMenuItem(title: "设置…", action: #selector(menuSettings), keyEquivalent: "")
        settingsItem.target = self
        m.addItem(settingsItem)

        let resetItem = NSMenuItem(title: "重置桌宠位置", action: #selector(menuResetPosition), keyEquivalent: "")
        resetItem.target = self
        m.addItem(resetItem)

        let hideItem = NSMenuItem(title: "隐藏桌面宠物", action: #selector(menuHidePet), keyEquivalent: "")
        hideItem.target = self
        m.addItem(hideItem)

        m.addItem(.separator())
        m.addItem(withTitle: "退出 Freefall", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")

        m.popUp(positioning: nil, at: point, in: view)
    }

    @objc private func menuOpenCommand() { onOpenCommandBox() }
    @objc private func menuToggleVoice() { onToggleVoice() }
    @objc private func menuStopTask() { state.stop() }
    @objc private func menuHistory() { onOpenHistory() }
    @objc private func menuSettings() { onOpenSettings() }
    @objc private func menuResetPosition() { resetPosition() }
    @objc private func menuHidePet() { state.showDesktopPet = false }

    @objc private func menuSelectMode(_ sender: NSMenuItem) {
        guard let raw = sender.representedObject as? String,
              let mode = InputMode(rawValue: raw) else { return }
        state.mode = mode
    }
}

/// 支持平滑拖拽、区分单击/双击、响应右键菜单的透明悬浮面板。
private final class DesktopPetPanel: NSPanel {
    var onSingleClick: (() -> Void)?
    var onDoubleClick: (() -> Void)?
    var onRightClick: ((NSPoint, NSView) -> Void)?
    var onMoved: ((NSPoint) -> Void)?

    private var dragStartScreen: NSPoint = .zero
    private var windowStartOrigin: NSPoint = .zero
    private var didDrag = false
    private var pendingSingleClick: DispatchWorkItem?

    init(contentRect: NSRect) {
        super.init(
            contentRect: contentRect,
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        level = .floating
        isOpaque = false
        backgroundColor = .clear
        hasShadow = false
        isReleasedWhenClosed = false
        hidesOnDeactivate = false
        isMovableByWindowBackground = false
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        sharingType = .none
        setAccessibilityLabel("Freefall 桌面宠物")
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    override func mouseDown(with event: NSEvent) {
        if event.modifierFlags.contains(.control) {
            rightMouseDown(with: event)
            return
        }
        dragStartScreen = NSEvent.mouseLocation
        windowStartOrigin = frame.origin
        didDrag = false
    }

    override func mouseDragged(with event: NSEvent) {
        let now = NSEvent.mouseLocation
        let dx = now.x - dragStartScreen.x
        let dy = now.y - dragStartScreen.y
        if !didDrag && hypot(dx, dy) > 4 {
            didDrag = true
            pendingSingleClick?.cancel()
            pendingSingleClick = nil
        }
        guard didDrag else { return }
        var next = NSPoint(x: windowStartOrigin.x + dx, y: windowStartOrigin.y + dy)
        if let screen = NSScreen.screens.first(where: { $0.frame.contains(now) }) ?? NSScreen.main {
            let vf = screen.visibleFrame
            next.x = min(max(vf.minX - 10, next.x), vf.maxX - frame.width + 10)
            next.y = min(max(vf.minY - 6, next.y), vf.maxY - frame.height + 6)
        }
        setFrameOrigin(next)
    }

    override func mouseUp(with event: NSEvent) {
        if didDrag {
            onMoved?(frame.origin)
            return
        }
        if event.clickCount >= 2 {
            pendingSingleClick?.cancel()
            pendingSingleClick = nil
            onDoubleClick?()
            return
        }
        pendingSingleClick?.cancel()
        let work = DispatchWorkItem { [weak self] in
            self?.onSingleClick?()
        }
        pendingSingleClick = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.22, execute: work)
    }

    override func rightMouseDown(with event: NSEvent) {
        guard let view = contentView else { return }
        let pt = view.convert(event.locationInWindow, from: nil)
        onRightClick?(pt, view)
    }
}

/// 桌宠视觉本体：复用 Freefall 原生水滴（BuddyView），带呼吸、声波、工作光晕和状态胶囊。
private struct DesktopPetView: View {
    @ObservedObject var state: AppState
    @ObservedObject var buddy: BuddyModel
    @ViewState private var hovering = false  // 汉化版改进：@ViewState 而非裸 @State（#386，CLT 无 SwiftUI 宏）

    private var petState: BuddyState {
        if state.listening { return .listening }
        switch state.status {
        case .unreachable: return .error
        case .connecting: return .thinking
        case .off: return .idle
        case .connected: return state.menuBarActivity.displayLabel
        }
    }

    private var ringColor: Color {
        switch state.status {
        case .unreachable: return P.cutaway
        case .connecting: return P.hold
        case .off: return P.ink3
        case .connected:
            switch petState {
            case .listening, .working: return P.canopy
            case .thinking: return P.sky
            case .waiting, .paused: return P.hold
            case .error: return P.cutaway
            case .done, .idle: return P.landed
            }
        }
    }

    private var statusBadge: (text: String, color: Color)? {
        if state.listening { return ("正在听…", P.canopy) }
        switch state.status {
        case .off: return ("未连接", P.ink3)
        case .connecting: return ("连接中…", P.hold)
        case .unreachable: return ("未连通", P.cutaway)
        case .connected:
            switch petState {
            case .listening: return ("正在听…", P.canopy)
            case .thinking: return ("思考中…", P.sky)
            case .working:
                if let title = state.current?.title, !title.isEmpty {
                    let short = title.count > 7 ? String(title.prefix(7)) + "…" : title
                    return (short, P.canopy)
                }
                return ("执行中…", P.canopy)
            case .waiting: return ("待确认", P.hold)
            case .paused: return ("已暂停", P.hold)
            case .error: return ("出错了", P.cutaway)
            case .done: return ("已完成", P.landed)
            case .idle:
                return hovering ? ("单击输入 · 双击语音", P.landed) : ("Freefall", P.landed)
            }
        }
    }

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1.0 / 24)) { ctx in
            let t = ctx.date.timeIntervalSinceReferenceDate
            let reduce = Theme.Motion.reduce
            let breath = reduce ? 0 : sin(t * 2.2)
            let floatY: CGFloat = reduce ? 0 : CGFloat(breath * 2.2)

            VStack(spacing: 5) {
                ZStack {
                    // 外部柔和呼吸光晕
                    Circle()
                        .fill(ringColor.opacity(petState == .idle ? (hovering ? 0.22 : 0.12) : 0.26))
                        .frame(width: 62, height: 62)
                        .scaleEffect(reduce ? 1 : (1 + 0.05 * breath))
                        .blur(radius: 5)

                    // 毛玻璃圆形底座
                    Circle()
                        .fill(.ultraThinMaterial)
                        .frame(width: 54, height: 54)
                        .overlay(
                            Circle().stroke(ringColor.opacity(hovering ? 0.78 : 0.45), lineWidth: hovering ? 1.8 : 1.2)
                        )
                        .shadow(color: .black.opacity(0.18), radius: 8, y: 4)

                    // 复用 Freefall 原生水滴形象
                    BuddyView(
                        state: petState,
                        micLevel: buddy.micLevel,
                        time: t,
                        breath: breath,
                        burst: buddy.burstStart.map { t - $0 }
                    )
                    .scaleEffect(1.42)
                    .offset(x: -2, y: -1)
                }
                .scaleEffect(hovering ? 1.06 : 1.0)
                .offset(y: floatY)
                .animation(.spring(response: 0.28, dampingFraction: 0.72), value: hovering)

                if let badge = statusBadge {
                    HStack(spacing: 4) {
                        Circle()
                            .fill(badge.color)
                            .frame(width: 5.5, height: 5.5)
                        Text(badge.text)
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(P.ink)
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 8)
                    .frame(height: 20)
                    .background(Capsule().fill(.regularMaterial))
                    .overlay(Capsule().stroke(P.hairlineStrong, lineWidth: 0.5))
                    .shadow(color: .black.opacity(0.12), radius: 4, y: 2)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .contentShape(Rectangle())
            .onHover { hovering = $0 }
        }
    }
}

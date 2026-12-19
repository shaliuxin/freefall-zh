import FreefallClient
import FreefallCore
import SwiftUI

/// Where a pasted key is: not checked yet, being checked, or the answer.
enum KeyCheckPhase: Equatable {
    case idle, checking
    case done(KeyCheck.Verdict)
}

/// Step 1, Agent: accounts already signed in on this Mac first ("Use
/// ChatGPT"), then Configure manually (a key into the login Keychain,
/// checked before it is saved, or Ollama on this Mac), then the Demo model.
extension OnboardingView {
    static let manualProviders: [(value: String, title: String)] = [
        // 汉化版改进：DeepSeek 置顶，方便中文用户首选。
        ("DeepSeek", "DeepSeek"), ("OpenAI", "OpenAI"), ("Anthropic", "Anthropic"), ("Gemini", "Gemini"),
        ("OpenRouter", "OpenRouter"), ("Local", "Ollama"),
    ]

    var chosen: BrainLaunch.Provider { BrainLaunch.provider(named: state.provider) }
    var hasKey: Bool { chosen.keyAccount.map { state.keyIsSaved($0) } ?? true }

    var checkingAccounts: Bool { state.agentAccounts.isEmpty || state.agentAccounts.values.contains(.checking) }
    var signedInCLIs: [AgentCLI] { AgentAccounts.signedIn(state.agentAccounts) }

    /// Open when nothing is signed in, or when a manual provider is already
    /// set up (its key saved, or Ollama). A first run on the default provider
    /// with no key and a signed-in account keeps it folded: the account comes first.
    var showManual: Bool {
        let manual = Self.manualProviders.contains { $0.value == state.provider }
        return manualOpen ?? (signedInCLIs.isEmpty && !checkingAccounts || manual && hasKey)
    }

    /// Who receives data with this provider, from the same rule as the
    /// disclosure (Live off, as it is during setup).
    func dataLine(_ provider: String) -> String {
        let model = provider == state.provider ? state.model : ModelChoice.preselectedModel(provider: provider)
        let r = Disclosure.recipients(provider: provider, model: model, liveProvider: nil,
                                      openAIKey: state.keyIsSaved("OPENAI_API_KEY"),
                                      localBaseURL: state.localBaseURL, voiceLocal: state.voiceStaysLocal)
        return r.isEmpty ? "Data stays on this Mac" : "Data goes to \(Disclosure.list(r))"
    }

    func pick(_ name: String) {
        let before = state.provider
        state.chooseModel(name)  // restarts a running brain (Run onboarding again)
        if state.provider != before {
            keyDraft = KeychainDraft()
            keyCheck = .idle
            // 汉化版改进：手动地址与模型列表跟着提供商走。
            baseURLDraft = state.baseURLs[BrainLaunch.provider(named: name).vendor] ?? ""
            state.fetchedModels = []
            state.modelFetchNote = nil
        }
    }

    /// Under the Demo model. Not "nothing leaves this Mac": with a saved key,
    /// speech to text and the safety check still go to that company.
    static let demoLine = "Demo 模型仅在本机演练，不会实际点击，适合首次体验。要完成真实任务请选择上方任一真实模型。"

    static let firstLookHint = "无模型、无密钥、无权限的演练：Freefall 把这句话变成一个滚动并展示给你。"
        + "不会移动、不会截屏、不会有任何数据离开这台 Mac。"

    /// What the first look did, in one line; nil before it ran.
    var firstLookLine: String? {
        switch state.firstLookState {
        case .idle: return nil
        case .running: return state.brainNote ?? "正在这台 Mac 上启动 Freefall"
        case .done:
            let time = state.firstLookMS.map { "，耗时 \($0) ms" } ?? ""
            return "已完成\(time)：「\(AppState.instantDemoText)」变成了一个滚动，未使用模型。演练，未发生实际移动。"
        case .failed(let why): return why
        }
    }

    /// "See it work first", before any choice: the instant dry run (OnboardingFlow.firstLookAllowed).
    @ViewBuilder var firstLookSection: some View {
        if state.firstLookAvailable || state.firstLookState != .idle {
            HStack(spacing: 10) {
                Button(state.firstLookState == .idle ? "先看看效果：试试「\(AppState.instantDemoText)」"
                                                     : "再试试「\(AppState.instantDemoText)」") {
                    state.runFirstLook()
                }
                .buttonStyle(OBTextButton(accent: true))
                .disabled(state.firstLook || !state.firstLookAvailable)
                .obControl("先看看效果：试试 \(AppState.instantDemoText)", hint: Self.firstLookHint)
                if let line = firstLookLine {
                    Text(line).font(.callout).foregroundStyle(OB.ink2).lineLimit(2)
                        .obLabel(line)
                }
            }
        }
    }

    @ViewBuilder var agentStep: some View {
        VStack(alignment: .leading, spacing: 16) {
            firstLookSection
            signedInSection
            manualSection
            if state.provider == "Demo" {
                HStack(spacing: 10) {
                    OBStatusTag(on: true, onText: "演示模型")
                    Text(Self.demoLine).font(.callout).foregroundStyle(OB.ink2).fixedSize(horizontal: false, vertical: true)
                }
            } else {
                Button("先逛逛？使用演示模型") { pick("Demo") }
                    .buttonStyle(OBTextButton(accent: true))
                    .obControl("使用演示模型", hint: "无需密钥和联网，仅用于界面预览")
            }
        }
        // Ask each agent CLI whether it is signed in, once, when this page shows.
        .onAppear {
            baseURLDraft = state.baseURLs[chosen.vendor] ?? ""  // 汉化版改进：手动配置区可能已展开
            if state.agentAccounts.isEmpty && !isStatic { state.checkAgentAccounts() }
        }
    }

    // MARK: Signed in on this Mac

    @ViewBuilder var signedInSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("本机已登录的智能体").font(.system(.headline)).foregroundStyle(OB.ink)
                    .obLabel("本机已登录的智能体").accessibilityAddTraits(.isHeader)
                Spacer()
                Button("重新检测") { state.checkAgentAccounts() }
                    .buttonStyle(OBTextButton(accent: true))
                    .disabled(checkingAccounts && !state.agentAccounts.isEmpty)
                    .obControl("重新检测", hint: "重新检测本机 Codex、Claude 与 Antigravity CLI 登录状态")
            }
            if checkingAccounts {
                HStack(spacing: 8) {
                    if isStatic { Image(systemName: "hourglass").foregroundStyle(OB.ink2) } else { ProgressView().controlSize(.small) }
                    Text("正在检测本机已登录的智能体…").font(.callout).foregroundStyle(OB.ink2)
                }
                .obLabel("正在检测本机已登录的智能体")
            } else if signedInCLIs.isEmpty {
                Text("未检测到本机已登录的智能体，可在下方手动配置 DeepSeek 或其他模型。")
                    .font(.callout).foregroundStyle(OB.ink2)
                    .obLabel("未检测到本机已登录的智能体")
            } else {
                VStack(spacing: 0) {
                    ForEach(Array(signedInCLIs.enumerated()), id: \.element) { i, cli in
                        if i > 0 { Rectangle().fill(OB.line).frame(height: 1).padding(.leading, 58) }
                        accountRow(cli)
                    }
                }
                .background(RoundedRectangle(cornerRadius: 14).fill(OB.card))
                .overlay(RoundedRectangle(cornerRadius: 14).stroke(OB.line, lineWidth: 1))
            }
            if !checkingAccounts, [.signedOut, .apiKeyOnly].contains(state.agentAccounts[.codex]) || state.chatgptSigningIn != .idle {
                VStack(alignment: .leading, spacing: 6) {
                    Text("这台 Mac 上装有 Codex，但尚未登录 ChatGPT。登录即可使用你的 ChatGPT 套餐，无需 API Key。")
                        .font(.callout).foregroundStyle(OB.ink2).fixedSize(horizontal: false, vertical: true)
                    ChatGPTSignInControls(state: state)
                }
            }
            Text("Freefall 仅查询各工具是否已登录，从不读取它们的凭证文件。")
                .font(.caption).foregroundStyle(OB.ink2)
        }
    }

    func accountIcon(_ cli: AgentCLI) -> String {
        switch cli {
        case .codex: return "bubble.left.and.text.bubble.right.fill"
        case .claude: return "asterisk"
        case .antigravity: return "triangle.fill"
        }
    }

    func accountRow(_ cli: AgentCLI) -> some View {
        let selected: Bool = {
            switch cli.route {
            case .provider(let name): return state.provider == name
            case .manual: return false
            }
        }()
        return HStack(spacing: 12) {
            Image(systemName: accountIcon(cli)).font(.system(size: 16, weight: .semibold))
                .foregroundStyle(selected ? OB.actionText : OB.ink)
                .frame(width: 34, height: 34)
                .background(RoundedRectangle(cornerRadius: 9).fill(selected ? OB.action : OB.surface))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(cli.accountName).font(.system(.body, weight: .semibold)).foregroundStyle(OB.ink)
                    Text("Signed in on this Mac").font(.callout).foregroundStyle(OB.ink2)
                }
                Text(cli.cardLine).font(.callout).foregroundStyle(OB.ink2).fixedSize(horizontal: false, vertical: true)
                if case .provider(let name) = cli.route {
                    Text(dataLine(name)).font(.system(.callout, weight: .semibold)).foregroundStyle(OB.ink)
                }
            }
            .accessibilityElement(children: .combine)
            Spacer(minLength: 8)
            if selected {
                Label("Selected", systemImage: "checkmark.circle.fill")
                    .font(.system(.callout, weight: .semibold)).foregroundStyle(OB.accentText).labelStyle(.titleAndIcon)
                    .obLabel("\(cli.accountName): selected")
            } else {
                Button(cli.buttonTitle) { use(cli) }
                    .buttonStyle(OBSecondaryButton())
                    .obControl(cli.buttonTitle, hint: cli.cardLine)
            }
        }
        .padding(.horizontal, 12).padding(.vertical, 10)
    }

    func use(_ cli: AgentCLI) {
        switch cli.route {
        case .provider(let name): pick(name)
        case .manual(let name):
            pick(name)
            withAnimation(pageAnimation) { manualOpen = true }
        }
    }

    // MARK: Configure manually

    @ViewBuilder var manualSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Button { withAnimation(pageAnimation) { manualOpen = !showManual } } label: {
                Label("手动配置模型与 API Key", systemImage: showManual ? "chevron.down" : "chevron.right")
                    .labelStyle(.titleAndIcon)
            }
            .buttonStyle(OBTextButton())
            .obControl("手动配置", hint: "使用系统钥匙串保存 API Key，或连接本机 Ollama",
                       value: showManual ? "已展开" : "已收起")
            if showManual {
                VStack(alignment: .leading, spacing: 10) {
                    OBSegments(label: "提供商", options: Self.manualProviders,
                               selection: Binding(get: { state.provider }, set: { pick($0) }))
                    if Self.manualProviders.contains(where: { $0.value == state.provider }) {
                        baseURLRow  // 汉化版改进：手动输入模型地址
                        if state.provider == "Local" {
                            Text("本机 Ollama 模型，无需密钥也不联网。请先在本机安装 Ollama 并拉取视觉模型。")
                                .font(.callout).foregroundStyle(OB.ink2).fixedSize(horizontal: false, vertical: true)
                        } else {
                            keyRow
                        }
                        availableModelsRow  // 汉化版改进：选择可用模型
                        modelRow
                        ModelPicksNote(provider: state.provider, model: state.model)
                        Text(dataLine(state.provider)).font(.system(.callout, weight: .semibold)).foregroundStyle(OB.ink)
                    }
                    if !state.chatgptSignIn.usable, state.chatgptSignIn != .unchecked, state.chatgptSignIn != .missing {
                        Label("ChatGPT 订阅：\(state.chatgptSignIn.summary)", systemImage: "info.circle")
                            .font(.callout).foregroundStyle(OB.ink2).fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(14)
                .background(RoundedRectangle(cornerRadius: 14).fill(OB.card))
            }
        }
        // 汉化版改进：手动配置区每次展开/收起，把已存的模型地址同步进输入框草稿。
        .onChange(of: showManual) { _, open in if open { baseURLDraft = state.baseURLs[chosen.vendor] ?? "" } }
    }

    @ViewBuilder var keyRow: some View {
        if let account = chosen.keyAccount {
            HStack(spacing: 10) {
                if hasKey && !keyDraft.replacing {
                    OBStatusTag(on: true, onText: keyCheck == .done(.notVerified) ? "密钥已保存（未校验）" : "密钥已保存至钥匙串")
                    Button("更换") { keyDraft.beginReplacement(); keyCheck = .idle }.buttonStyle(OBTextButton(accent: true))
                        .obControl("更换密钥", hint: "粘贴新的 \(chosen.name) API Key")
                } else {
                    Group {
                        if isStatic {
                            OBFieldLook(text: "粘贴你的 \(chosen.name) API Key", placeholder: true)
                        } else {
                            SecureField("粘贴你的 \(chosen.name) API Key", text: $keyDraft.value)
                                .textFieldStyle(.roundedBorder).font(.body)
                                .onSubmit(checkAndSaveKey)
                        }
                    }
                    .obControl("\(chosen.name) API 密钥", hint: "校验通过后保存在系统登录钥匙串中")
                    Button(keyCheck == .checking ? "校验中…" : "校验并保存", action: checkAndSaveKey)
                        .buttonStyle(OBSecondaryButton())
                        .disabled(!keyDraft.canSave || keyCheck == .checking)
                        .obControl("校验并保存密钥", hint: "发送一次免费校验请求（不含截图），通过后保存到系统钥匙串")
                }
            }
            if case .done(let verdict) = keyCheck {
                HStack(spacing: 10) {
                    Label(verdict.message, systemImage: verdict.saves ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                        .font(.callout).foregroundStyle(verdict.saves ? OB.ok : OB.ink)
                        .fixedSize(horizontal: false, vertical: true)
                        .obLabel(verdict.message)
                    if (verdict == .unreachable || verdict == .refused) && keyDraft.canSave {
                        Button("跳过校验直接保存") {
                            saveKey()
                            if hasKey { keyCheck = .done(.notVerified) }
                        }
                        .buttonStyle(OBTextButton(accent: true))
                            .obControl("跳过校验直接保存", hint: "不校验直接将密钥保存到本机登录钥匙串")
                    }
                }
            }
            if keyDraft.saveFailed {
                Label("无法保存到钥匙串，请重试。", systemImage: "exclamationmark.triangle.fill")
                    .font(.callout).foregroundStyle(OB.ink)
            }
            Text("获取地址：\(chosen.keyHint)（将保存为系统钥匙串项 \(account)）")
                .font(.callout).foregroundStyle(OB.ink2)
        }
    }

    // MARK: 汉化版改进：手动配置模型（模型地址 / API Key / 选择可用模型）

    /// 各提供商的官方地址（与 src/freefall/config.py 的 DEFAULT_BASE_URLS 一致）：
    /// 「获取可用模型」在没有手动地址、也没有环境变量/配置文件地址时用它。
    static let defaultBaseURLs: [String: String] = [
        "deepseek": "https://api.deepseek.com", "openai": "https://api.openai.com/v1",
        "anthropic": "https://api.anthropic.com/v1", "gemini": "https://generativelanguage.googleapis.com/v1beta",
        "openrouter": "https://openrouter.ai/api/v1", "ollama": "http://127.0.0.1:11434/v1",
    ]

    /// 手动输入模型地址：留空 = 提供商官方地址；填写后，应用把它作为
    /// FREEFALL_<VENDOR>_BASE_URL 交给大脑，请求发往该地址（网关、代理或
    /// 自建服务），密钥校验与「获取可用模型」也用同一地址。
    @ViewBuilder var baseURLRow: some View {
        HStack(spacing: 10) {
            Text("模型地址").font(.system(.callout, weight: .semibold)).foregroundStyle(OB.ink2)
            Group {
                if isStatic {
                    OBFieldLook(text: baseURLDraft.isEmpty ? "留空使用官方地址" : baseURLDraft,
                                placeholder: baseURLDraft.isEmpty, mono: true)
                } else {
                    TextField("留空使用官方地址；可填网关、代理或自建服务地址", text: $baseURLDraft)
                        .textFieldStyle(.roundedBorder).font(.system(.body, design: .monospaced))
                        .onSubmit(commitBaseURL)
                }
            }
            .obControl("模型地址", hint: "手动输入模型地址：留空用提供商官方 API；填写后请求发往该地址")
            if !baseURLDraft.isEmpty {
                Button("恢复官方地址") { baseURLDraft = ""; commitBaseURL() }
                    .buttonStyle(OBTextButton(accent: true))
                    .obControl("恢复官方地址", hint: "清除手动地址，回到提供商官方 API")
            }
        }
    }

    /// 选择可用模型：从生效的模型地址拉取列表（OpenAI 兼容的 /models 接口），
    /// 点选即填入下方「模型」。拉取失败不拦路：仍可在下方手动输入模型名。
    @ViewBuilder var availableModelsRow: some View {
        HStack(spacing: 10) {
            Text("可用模型").font(.system(.callout, weight: .semibold)).foregroundStyle(OB.ink2)
            Button("获取可用模型列表") { fetchModels() }
                .buttonStyle(OBSecondaryButton())
                .obControl("获取可用模型列表", hint: "从模型地址拉取可用模型（/models 接口），供点选")
            if !state.fetchedModels.isEmpty {
                Menu("选择模型（\(state.fetchedModels.count)）") {
                    ForEach(Array(state.fetchedModels.enumerated()), id: \.offset) { _, name in
                        Button(name) { state.model = name; state.applyBrainSettings() }
                    }
                }
                .obControl("选择模型", hint: "点选拉取到的模型，填入下方「模型」")
            }
            if let note = state.modelFetchNote {
                Text(note).font(.callout).foregroundStyle(OB.ink2).fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    /// 提交模型地址：存入 state.baseURLs（持久化并注入大脑环境）；地址变了，
    /// 旧列表作废。
    func commitBaseURL() {
        let before = state.baseURLs[chosen.vendor]
        state.setBaseURL(chosen.vendor, baseURLDraft)
        baseURLDraft = state.baseURLs[chosen.vendor] ?? ""  // 归一化：去首尾空白；空则回到占位符
        if state.baseURLs[chosen.vendor] != before {
            state.fetchedModels = []
            state.modelFetchNote = nil
        }
    }

    /// 「获取可用模型列表」：地址 = 手动配置 > 环境变量/配置文件 > 官方默认；
    /// 鉴权头按提供商而定（OpenAI 兼容用 Bearer；Anthropic 用 x-api-key；
    /// Gemini 用 x-goog-api-key）。密钥优先用正在输入的草稿，其次钥匙串已存的。
    func fetchModels() {
        let vendor = chosen.vendor
        let base = state.brainBaseURL(vendor: vendor) ?? Self.defaultBaseURLs[vendor] ?? ""
        guard let url = URL(string: base), url.scheme == "http" || url.scheme == "https" else {
            state.fetchedModels = []
            state.modelFetchNote = "请先填写有效的模型地址（http/https）。"
            return
        }
        var headers: [String: String] = [:]
        if let account = chosen.keyAccount {
            let key = keyDraft.canSave ? keyDraft.value : KeychainStore.keys(for: [account])[account]
            switch vendor {
            case "anthropic":
                headers["x-api-key"] = key ?? ""
                headers["anthropic-version"] = "2023-06-01"
            case "gemini":
                headers["x-goog-api-key"] = key ?? ""
            default:
                if let key, !key.isEmpty { headers["Authorization"] = "Bearer \(key)" }
            }
        }
        state.modelFetchNote = nil
        state.listModelsAt(base, headers)
    }

    var modelRow: some View {
        HStack(spacing: 10) {
            Text("模型").font(.system(.callout, weight: .semibold)).foregroundStyle(OB.ink2)
            Group {
                if isStatic {
                    OBFieldLook(text: state.model, mono: true).frame(width: 220)
                } else {
                    TextField("Model", text: $state.model).font(.system(.body, design: .monospaced))
                        .textFieldStyle(.roundedBorder).frame(width: 220)
                        .onSubmit { state.applyBrainSettings() }  // as in Settings: a running brain picks it up
                }
            }
            .obControl("Model name", hint: "The model id for \(chosen.name). The default is fine.")
        }
    }

    /// Asks the provider whether the key works (one free request, no
    /// screenshot), then saves it. A refused key is not saved; with no answer
    /// the user may save it anyway.
    func checkAndSaveKey() {
        guard chosen.keyAccount != nil, keyDraft.canSave, keyCheck != .checking else { return }
        let provider = chosen.name, key = keyDraft.value
        keyCheck = .checking
        Task { @MainActor in
            // Where the brain will send this key: a custom base URL (a gateway) when one is set.
            let base = KeyCheck.vendor(provider: provider).flatMap { state.brainBaseURL(vendor: $0) }
            let cleartext = ProcessInfo.processInfo.environment["FREEFALL_ALLOW_CLEARTEXT_BASE_URL"] == "1"
            let verdict = await KeyCheck.check(provider: provider, key: key, baseURL: base, allowCleartext: cleartext,
                                               send: Self.send)
            guard state.provider == provider, keyDraft.value == key else { return }  // changed meanwhile
            keyCheck = .done(verdict)
            if verdict.saves { saveKey() }
        }
    }

    func saveKey() {
        guard let account = chosen.keyAccount else { return }
        if keyDraft.save(using: { KeychainStore.save($0, account: account) }) {
            state.keySaved(account: account)
        }
    }

    /// The key check's network: an ephemeral session (no cookies, no cache).
    static func send(_ request: URLRequest) async -> Int? {
        let session = URLSession(configuration: .ephemeral)
        defer { session.finishTasksAndInvalidate() }
        guard let (_, response) = try? await session.data(for: request) else { return nil }
        return (response as? HTTPURLResponse)?.statusCode
    }
}

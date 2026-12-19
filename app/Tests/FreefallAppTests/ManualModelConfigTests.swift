import Foundation
import FreefallClient
import FreefallCore
import Testing
@testable import FreefallApp

/// 汉化版改进：引导「手动配置模型与 API Key」里的手动模型地址。
/// 地址持久化（UserDefaults）、作为 FREEFALL_<VENDOR>_BASE_URL 交给应用
/// 启动的大脑、清除后回到提供商官方地址。
@MainActor
private func manualConfigState(suite: String = "ai.freefall.app.manual-model-config-tests") -> (AppState, UserDefaults) {
    KeychainStore.service = "ai.freefall.app.manual-model-config-tests"  // never the real keys
    AppState.keyPresence.clear()
    let store = UserDefaults(suiteName: suite)!
    store.removePersistentDomain(forName: suite)
    let s = AppState(store: store)
    s.keyIsSaved = { _ in false }
    s.applyBrainSettings = {}
    s.listModelsAt = { _, _ in }  // no network in tests
    return (s, store)
}

@MainActor
@Test func aManualBaseURLIsSavedAndHandedToTheBrain() {
    let (s, store) = manualConfigState()
    s.setBaseURL("openai", "https://gateway.example/v1")
    #expect(s.baseURLs["openai"] == "https://gateway.example/v1")
    #expect(s.brainBaseURL(vendor: "openai") == "https://gateway.example/v1", "the key check sees it too")
    #expect(s.brain.baseEnvironment["FREEFALL_OPENAI_BASE_URL"] == "https://gateway.example/v1",
            "the name Config.base_url_unchecked reads first")
    #expect(store.data(forKey: "baseURLs") != nil, "persisted, so the next launch keeps it")
    let again = AppState(store: store)
    #expect(again.brainBaseURL(vendor: "openai") == "https://gateway.example/v1", "restored at the next launch")
}

@MainActor
@Test func clearingAManualBaseURLFallsBackToTheProviderDefault() {
    let (s, _) = manualConfigState()
    s.setBaseURL("deepseek", "https://gateway.example")
    #expect(s.brainBaseURL(vendor: "deepseek") == "https://gateway.example")
    s.setBaseURL("deepseek", "")
    #expect(s.baseURLs["deepseek"] == nil)
    #expect(s.brainBaseURL(vendor: "deepseek") == nil, "no env, no config file in tests: the brain's own default")
    #expect(s.brain.baseEnvironment["FREEFALL_DEEPSEEK_BASE_URL"] == nil)
}

@MainActor
@Test func settingAManualBaseURLRestartsARunningBrainOnce() {
    let (s, _) = manualConfigState()
    var applied = 0
    s.applyBrainSettings = { applied += 1 }
    s.setBaseURL("openai", "https://gateway.example/v1")
    #expect(applied == 1)
    s.setBaseURL("openai", "https://gateway.example/v1")  // the same value: nothing changes
    #expect(applied == 1)
    s.setBaseURL("openai", "")
    #expect(applied == 2)
}

@MainActor
@Test func theModelListShapeParses() {
    let data = Data(#"{"data":[{"id":"qwen3-vl:4b"},{"id":"llama3:8b"}]}"#.utf8)
    #expect(AppState.ollamaModelNames(data) == ["qwen3-vl:4b", "llama3:8b"])
    #expect(AppState.ollamaModelNames(Data("not json".utf8)) == nil)
}
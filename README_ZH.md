# Freefall 中文桌宠版（基于 0.3.0）

基于 [walidboulanouar/freefall](https://github.com/walidboulanouar/freefall) `0.3.0` 制作，保留上游全部核心能力与安全门禁，新增**全中文界面**、**原生水滴常驻桌面宠物**与 **DeepSeek 开箱引导**。

## 下载安装

### macOS（Apple Silicon）

1. 前往 [Releases 页面](https://github.com/chuanfan-ai/freefall/releases/latest) 下载 `Freefall-0.3.0-zh-macOS-arm64.dmg`。
2. 双击打开 DMG，将 `Freefall.app` 拖入「应用程序（Applications）」文件夹。
3. 由于社区汉化版采用本地 Ad-hoc 签名、未经 Apple 公证，首次打开若提示「无法验证开发者」或「已损坏」：
   - 方式一：在「应用程序」中**右键点击 `Freefall.app` → 打开**；
   - 方式二：若仍被系统拦截，在终端执行一次：
     ```bash
     xattr -cr /Applications/Freefall.app
     ```

### Windows（x64）

1. 前往 [Releases 页面](https://github.com/chuanfan-ai/freefall/releases/latest) 下载 `Freefall-0.3.0-x64.msi`（Windows 客户端界面为上游英文原文，本汉化版的中文界面目前覆盖 macOS 应用）。
2. 双击 MSI 按向导安装；Windows 客户端与上游 0.3.0 保持一致，未做界面改动。

## 核心特性

### 1. 全中文桌面界面
- 菜单栏主面板、7 项设置页、3 步首次使用引导、任务历史与 6 阶段耗时拆解、隐私发送说明、浮层安全确认条、本地语音模型管理及更新提示全部中文化。
- 新手引导「手动配置模型」已内置 **DeepSeek** 选项（默认 `deepseek-flash`，上游原生适配 `0–1000` 坐标对齐与自动关闭 `thinking`）。
- 手动配置区新增**手动模型配置**三件套：**手动输入模型地址**（网关、代理或自建服务；留空用官方地址，填写后以 `FREEFALL_<VENDOR>_BASE_URL` 注入大脑，密钥校验也发往该地址）、**API Key**（沿用系统钥匙串校验保存）、**选择可用模型**（从模型地址拉取 OpenAI 兼容的 `/models` 列表，点选即填入）。

### 2. 原生水滴常驻桌面宠物
- 复用 Freefall 原生水滴视觉，自带呼吸、麦克风声波、思考、执行光晕、等待确认、出错等实时状态动画。
- **自由拖动**：按住即可拖到屏幕任意角落，自动记忆位置。
- **快捷交互**：
  - **单击**：就近弹出/收起命令输入面板；
  - **双击**：直接开始/停止语音听写；
  - **右键**：快速切换运行模式（演练 / 后台 / 接管 / 引导）、停止任务、打开历史/设置、重置位置或隐藏桌宠。
- **截屏隐身**：默认 `sharingType = .none`，AI 看屏时自动隐藏，不遮挡、不干扰模型点击。
- 可随时在「设置 → 通用 → 显示桌面宠物」或菜单栏右键菜单中开关。

### 3. 本地离线语音 + DeepSeek 快速跑通
1. **接入 DeepSeek**：在引导页或「设置 → 模型」选择 `DeepSeek`（模型 `deepseek-flash`），粘贴你的 `DEEPSEEK_API_KEY`（保存于本机 macOS 钥匙串）。
2. **开启本机离线语音**：在引导页第 3 步或「设置 → 语音 → 本机离线语音模型」中直接下载端侧模型（支持 Whisper / Parakeet / Canary），音频全程留在本机离线转写，无需云端语音 API Key。

## 从源码构建

```bash
# 运行全部 Swift 单元测试
make test-swift

# 编译并保留本机权限稳定签名
make app-stable

# 构建一体化 DMG 安装包（含独立 Python 运行时）
make dmg
```

## 同步上游更新

本仓库作为 `walidboulanouar/freefall` 的 Fork 维护，所有中文化与桌宠改造集中在 `app/Sources/FreefallApp/` 视图层，不破坏上游 `FreefallCore` 协议与单测，可平滑跟进后续上游版本。

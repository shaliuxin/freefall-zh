//! The desktop pet (桌宠): a resident drop window on the desktop, the
//! Windows twin of macOS's `DesktopPet`. Lives in `bin\` next to the CLI.
//!
//! 桌宠是 Freefall 的常驻水滴：拖动并记住位置、单击命令面板、双击语音、
//! 右键菜单、状态色板与徽章、Say 气泡、断线重连。所有会做决定的东西都在
//! OS 中立的 `freefall_windows::pet`；Win32 窗口/绘制/音频在 `win::pet`。

// 桌宠是纯 GUI 应用：从开始菜单启动时不应附带控制台黑框。
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-pet 是 Win32 应用；只能在 Windows 上运行");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    std::process::exit(freefall_windows::win::pet::run());
}

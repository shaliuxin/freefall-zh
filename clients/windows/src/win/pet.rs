//! The Windows desktop pet (桌宠): the twin of macOS's `DesktopPet.swift`.
//!
//! 汉化版改进：macOS 桌宠在 Windows 端的完整实现——常驻水滴窗口、拖动并记住
//! 位置、单击命令面板、双击语音、右键菜单、状态色板与徽章、Say 气泡、单实例、
//! 断线重连、WASAPI 麦克风采集。所有会做决定的东西（状态映射、色板、几何、
//! 音频降混重采样）都在 OS 中立的 [`crate::pet`]，这里只调用 Windows API。
//!
//! 线程：主线程跑消息循环（桌宠窗 + 命令面板 + 气泡）；会话线程持有
//! `Client<WsTransport>`（含大脑 ensure 与重连退避）；语音开启时派生麦克风
//! 线程（WASAPI 采集 → 24 kHz 单声道 → 会话线程）。UI←会话用 PostMessage
//! （Box<UiMsg> 装箱指针），UI→会话与麦克风→会话共用一条 mpsc。
//!
//! 安全默认：会话用 `ClientConfig::new` 的 DryRun 模式（与 CLI 一致）——大脑
//! 规划但不执行，配合 fakes 后端与 ConfirmPolicy::Deny 双保险；桌宠本身从不
//! 截屏、不点击、不输入。
//!
//! 本模块是 FFI 密集区：10 个 `unsafe fn`（WndProc、GDI/注册表/事件封装）体内
//! 直接调用 Win32 API，触发 2024 edition 的 `unsafe_op_in_unsafe_fn` 警告；
//! 该 lint 对此类模块是误报级噪音，统一在此允许（不逐个包 unsafe 块以免引入
//! `unused_unsafe` 新警告）。

#![allow(unsafe_op_in_unsafe_fn)]

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use freefall_client_core::fakes;
use freefall_client_core::media::{self, MediaKind};
use freefall_client_core::protocol::BrainEvent;
use freefall_client_core::safety::ConfirmPolicy;
use freefall_client_core::transport::WsTransport;
use freefall_client_core::{Client, ClientConfig};

use windows::Win32::Foundation::{
    COLORREF, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WAIT_EVENT, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BeginPaint, BitBlt, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DIB_RGB_COLORS, DeleteObject, EndPaint, ExtCreateRegion, FW_MEDIUM,
    FillRect, GetStockObject, GetTextExtentPoint32W, HBRUSH, HDC, HGDIOBJ, HRGN, InvalidateRect, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, RDH_RECTANGLES, RGNDATA, RGNDATAHEADER, SRCCOPY, SelectObject, SetBkMode, SetTextColor, SetWindowRgn,
    TRANSPARENT, TextOutW, WHITE_BRUSH,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    WAVEFORMATEX, eCapture, eConsole,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_ALL_ACCESS, REG_OPEN_CREATE_OPTIONS, REG_QWORD, RegCloseKey, RegCreateKeyExW,
    RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, CreateEventW, CreateMutexW, GetCurrentThreadId, ResetEvent, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, keybd_event,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CallWindowProcW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, KillTimer, LoadCursorW, MA_NOACTIVATE, MB_ICONQUESTION, MB_TOPMOST, MB_YESNO, MSG, MessageBoxW,
    PostMessageW, PostQuitMessage, RegisterClassExW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SendMessageW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW,
    TRACK_POPUP_MENU_FLAGS, WM_SETFONT, WNDCLASSEXW,
};
use windows::core::{PCWSTR, w};

use crate::pet::{
    MenuAction, PET_HEIGHT, PET_WIDTH, PetState, blend, default_origin, drop_sd, edge_coverage, is_drag,
    pet_disclosure, prepare_audio, round_rect_sd,
};

// ---------------------------------------------------------------------------
// 消息、定时器、菜单常量
// ---------------------------------------------------------------------------

/// 桌宠窗体自定义消息：会话线程把 [`UiMsg`] 装箱后 PostMessage 过来。
const WM_PET_STATE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_USER + 1;
/// `WM_MOUSELEAVE` 未在 windows 0.62.2 导出，按 Win32 头文件取值。
const WM_MOUSELEAVE_: u32 = 675;

const IDT_ANIM: usize = 1; // 33 ms 渲染帧（≈30 fps）
const IDT_BUBBLE: usize = 2; // 5 s 后收口气泡
const IDT_CLICK: usize = 3; // 双击延迟：判定单击
const IDT_SHOWPOLL: usize = 4; // 隐藏/重显轮询

const MENU_BASE: usize = 100; // 右键菜单项 ID 起点（范围护栏）

const PET_CLASS: &str = "Freefall.Pet";
const PANEL_CLASS: &str = "Freefall.Pet.Panel";
const BUBBLE_CLASS: &str = "Freefall.Pet.Bubble";
const SINGLE_MUTEX: &str = "Freefall.Pet.SingleInstance";
const SHOW_EVENT: &str = "Freefall.Pet.Show";

const PET_CLIENT_NAME: &str = concat!(
    "freefall-pet/",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
);

// ---------------------------------------------------------------------------
// 跨线程消息
// ---------------------------------------------------------------------------

/// UI→会话 与 麦克风→会话 共用的一条命令队列。
#[derive(Debug, Clone)]
enum Cmd {
    Text(String),
    VoiceOn,
    VoiceOff,
    Audio(Vec<i16>),
}

/// 会话→UI 的状态更新（PostMessage 装箱指针）。
#[derive(Debug)]
enum UiMsg {
    State(PetState),
    Voice(bool),
    Say(String),
}

// ---------------------------------------------------------------------------
// 全局静态
// ---------------------------------------------------------------------------

static QUIT: AtomicBool = AtomicBool::new(false);
static PET_HWND: AtomicIsize = AtomicIsize::new(0);
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);
static BUBBLE_HWND: AtomicIsize = AtomicIsize::new(0);
static EDIT_HWND: AtomicIsize = AtomicIsize::new(0);
static OLD_EDIT_PROC: AtomicIsize = AtomicIsize::new(0);
static VOICE_ON: AtomicBool = AtomicBool::new(false);
static MIC_RUNNING: AtomicBool = AtomicBool::new(false);
static MIC_STOP: AtomicBool = AtomicBool::new(false);
/// 本次语音会话已 send_cmd(Cmd::Audio) 的帧数（诊断用：确认麦克风采到的音频
/// 是否真的转发给大脑；0 = 采到了但没发，>0 = 已发出，问题在大脑转写侧）。
static MIC_SENT: AtomicU64 = AtomicU64::new(0);
/// 隐藏/重显命名事件句柄（第一实例启动时打开一次，轮询复用）。
static SHOW_EVENT_HANDLE: AtomicIsize = AtomicIsize::new(0);

static CMD_TX: OnceLock<Sender<Cmd>> = OnceLock::new();
static BRAIN: OnceLock<Mutex<Option<crate::brain::StartedBrain>>> = OnceLock::new();

// ---------------------------------------------------------------------------
// 诊断日志（%TEMP%\freefall-pet-diag.log）：启动/渲染链定位用，静默追加。
// ---------------------------------------------------------------------------

static DIAG_T0: OnceLock<Instant> = OnceLock::new();

fn diag(msg: &str) {
    use std::io::Write;
    let t0 = *DIAG_T0.get_or_init(Instant::now);
    let ms = t0.elapsed().as_millis();
    let path = std::env::temp_dir().join("freefall-pet-diag.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{ms:>7} ms  {msg}");
    }
}

/// 渲染帧计数（诊断用）。
static FRAMES: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// 渲染资源只在主线程用（DIB 指针、GDI 对象非 Send）。
    static GFX: std::cell::RefCell<Option<Gfx>> = const { std::cell::RefCell::new(None) };
    /// 气泡当前文字（主线程）。
    static BUBBLE_TEXT: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// UI 线程的可变状态。`Mutex` 毒化时用 `into_inner` 恢复。
struct Ui {
    state: PetState,
    voice_on: bool,
    hovering: bool,
    hover_s: f64,
    done_at: Option<Instant>,
    origin: (f64, f64),
    t0: Option<Instant>,
    pressing: bool,
    press_cursor: (i32, i32),
    press_origin: (f64, f64),
    dragging: bool,
    suppress_up: bool,
    disclosed: bool,
}

static UI: Mutex<Ui> = Mutex::new(Ui {
    state: PetState::Idle,
    voice_on: false,
    hovering: false,
    hover_s: 1.0,
    done_at: None,
    origin: (0.0, 0.0),
    t0: None,
    pressing: false,
    press_cursor: (0, 0),
    press_origin: (0.0, 0.0),
    dragging: false,
    suppress_up: false,
    disclosed: false,
});

fn ui<T>(f: impl FnOnce(&mut Ui) -> T) -> T {
    let mut g = UI.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}

fn pet_hwnd() -> HWND {
    HWND(PET_HWND.load(Ordering::Relaxed) as *mut _)
}
fn panel_hwnd() -> HWND {
    HWND(PANEL_HWND.load(Ordering::Relaxed) as *mut _)
}
fn bubble_hwnd() -> HWND {
    HWND(BUBBLE_HWND.load(Ordering::Relaxed) as *mut _)
}
fn edit_hwnd() -> HWND {
    HWND(EDIT_HWND.load(Ordering::Relaxed) as *mut _)
}

fn send_cmd(cmd: Cmd) {
    if let Some(tx) = CMD_TX.get() {
        let _ = tx.send(cmd);
    }
}

/// 会话线程 → UI：装箱 [`UiMsg`] 后 PostMessage。
fn post_ui(msg: UiMsg) {
    let hwnd = pet_hwnd();
    if hwnd.0.is_null() {
        return;
    }
    let boxed: Box<UiMsg> = Box::new(msg);
    let ptr = Box::into_raw(boxed) as isize;
    // SAFETY: PostMessageW 把 lParam 原样投递；窗体 proc 用 Box::from_raw 取回并释放。
    let _ = unsafe { PostMessageW(Some(hwnd), WM_PET_STATE, WPARAM(0), LPARAM(ptr)) };
}

// ---------------------------------------------------------------------------
// 渲染资源
// ---------------------------------------------------------------------------

struct Gfx {
    bits: *mut u32, // 主画布（width*height，0xAARRGGBB，小端 B/G/R/A）
    width: usize,
    height: usize,
    scale: f64, // dpi/96
    memdc: HDC,
    bubble_font: HGDIOBJ, // 气泡 13.5pt
    /// 文字 scratch：不透明黑底 + 白字，通道值即覆盖度。
    scratch_dc: HDC,
    scratch_bits: *mut u32,
    /// 水滴覆盖度掩码（width*height，0=背景，255=水滴实心）。SetWindowRgn 的区域从
    /// 这份掩码切，而不是从合成画布的 alpha——底座圆/光晕的半透明 alpha（≈140/66）
    /// 若混进来会把区域切成"圆盘"而非水滴。掩码只记录水滴本体的 fill_cov。
    drop_mask: *mut u8,
}

impl Gfx {
    fn new(dpi: u32) -> Option<Gfx> {
        let scale = dpi as f64 / 96.0;
        let width = ((PET_WIDTH as f64) * scale).round().max(1.0) as usize;
        let height = ((PET_HEIGHT as f64) * scale).round().max(1.0) as usize;
        unsafe {
            let memdc = CreateCompatibleDC(None);
            if memdc.is_invalid() {
                return None;
            }
            let (dib, bits) = create_dib_32(memdc, width, height)?;
            let _ = dib; // 已选入 memdc，随 DC 存活。
            let scratch_dc = CreateCompatibleDC(None);
            if scratch_dc.is_invalid() {
                return None;
            }
            let (_sdib, scratch_bits) = create_dib_32(scratch_dc, width, height)?;
            let bubble_font = make_font(13.5, scale);
            // 徽章字体选入 scratch_dc，供 TextOutW/测量用。
            SelectObject(scratch_dc, make_font(10.5, scale));
            // 水滴覆盖度掩码：Gfx 每会话只建一次、常驻，分配后不再释放（mem::forget
            // 防止 Vec drop 回收缓冲），与 DIB/DC 随 DC 存活的生命周期一致。
            let mut drop_mask_buf = vec![0u8; width * height];
            let drop_mask = drop_mask_buf.as_mut_ptr();
            std::mem::forget(drop_mask_buf);
            Some(Gfx {
                bits,
                width,
                height,
                scale,
                memdc,
                bubble_font,
                scratch_dc,
                scratch_bits,
                drop_mask,
            })
        }
    }
}

/// 32 bpp top-down DIB（biHeight 取负），返回 (位图句柄, 像素指针)。
unsafe fn create_dib_32(dc: HDC, w: usize, h: usize) -> Option<(HGDIOBJ, *mut u32)> {
    let mut bmi = windows::Win32::Graphics::Gdi::BITMAPINFO::default();
    bmi.bmiHeader.biSize = std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w as i32;
    bmi.bmiHeader.biHeight = -(h as i32); // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB.0;
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    if bits.is_null() {
        return None;
    }
    SelectObject(dc, HGDIOBJ(dib.0));
    Some((HGDIOBJ(dib.0), bits as *mut u32))
}

fn make_font(pt: f64, scale: f64) -> HGDIOBJ {
    unsafe {
        let height = -(pt * scale) as i32;
        CreateFontW(
            height,
            0,
            0,
            0,
            FW_MEDIUM.0 as i32,
            0, // bitalic (u32)
            0, // bunderline
            0, // bstrikeout
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            w!("Microsoft YaHei UI"),
        )
        .into()
    }
}

fn with_gfx<R>(dpi: u32, f: impl FnOnce(&mut Gfx) -> R) -> Option<R> {
    GFX.with(|g| {
        let mut cur = g.borrow_mut();
        if cur.is_none() {
            *cur = Gfx::new(dpi);
            diag(if cur.is_some() {
                "Gfx::new ok"
            } else {
                "Gfx::new FAILED (render disabled)"
            });
        }
        cur.as_mut().map(f)
    })
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 桌宠入口（`bin/pet.rs` 调用）。返回进程退出码。
pub fn run() -> i32 {
    diag("run start");
    if let Err(e) = crate::win::init() {
        diag(&format!("win::init failed: {e}"));
        eprintln!("{e}");
        return 1;
    }
    // 单实例：第二实例唤醒第一实例（命名事件）后退出。
    // another_instance_running() 返回 true 表示互斥量已存在（即本进程是重复实例），
    // 此时应唤醒已在运行的第一实例并退出；第一实例（新建互斥量，返回 false）继续运行。
    if another_instance_running() {
        signal_first_instance();
        return 0;
    }
    // 打开隐藏/重显事件一次（第一实例轮询用；句柄随进程存活）。
    unsafe {
        if let Ok(ev) = CreateEventW(None, true, false, pw(SHOW_EVENT)) {
            SHOW_EVENT_HANDLE.store(ev.0 as isize, Ordering::Relaxed);
        }
    }

    // UI→会话命令队列。
    let (tx, rx) = channel::<Cmd>();
    let _ = CMD_TX.set(tx);
    let _ = BRAIN.set(Mutex::new(None));

    // 注册窗体类 + 建窗（面板/气泡先隐藏）。
    unsafe {
        let hinst = GetModuleHandleW(None).map(|h| HINSTANCE(h.0)).unwrap_or_default();
        register_class(hinst, PET_CLASS, CS_DBLCLKS, Some(pet_proc), WHITE_BRUSH);
        register_class(hinst, PANEL_CLASS, CS_DBLCLKS, Some(panel_proc), WHITE_BRUSH);
        register_class(
            hinst,
            BUBBLE_CLASS,
            windows::Win32::UI::WindowsAndMessaging::WNDCLASS_STYLES(0),
            Some(bubble_proc),
            WHITE_BRUSH,
        );
    }

    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST};
        // 面板：不透明弹出，可激活（要键盘焦点），不上任务栏。
        let _ = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0),
            pw(PANEL_CLASS),
            PCWSTR::default(),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0), // 无 WS_VISIBLE：隐藏创建
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        );
        // 气泡：置顶、不上任务栏、不抢焦点。
        let _ = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(
                WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0,
            ),
            pw(BUBBLE_CLASS),
            PCWSTR::default(),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        );
        // 桌宠：普通窗口（非分层）+ WM_PAINT BitBlt + SetWindowRgn 按 alpha 切形。
        // GDI region 裁剪不经过 DWM 合成，任何机器都可见；分层/ULW 路径在个别机器上
        // 完全不合成（实机：窗口存在、visible、ULW 返回 Ok，屏幕却一个像素都没有）。
        let pet = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(
                WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0,
            ),
            pw(PET_CLASS),
            PCWSTR::default(),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                windows::Win32::UI::WindowsAndMessaging::WS_POPUP.0
                    | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE.0,
            ),
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        );
        if let Err(e) = pet {
            eprintln!("桌宠窗口创建失败：{e}");
            return 1;
        }
    }

    let origin = match load_origin() {
        Some(o) => o,
        None => default_origin(PET_WIDTH as f64, PET_HEIGHT as f64, work_area()),
    };
    ui(|u| u.origin = origin);
    diag(&format!("origin={origin:?}"));
    // WM_CREATE 时已按默认原点摆过一次窗；这里按保存/默认值再摆一次。
    {
        let pet = pet_hwnd();
        if !pet.0.is_null() {
            position_pet(pet, origin.0, origin.1);
        }
    }

    // 首次同意框（DryRun 桌宠也告知共享边界）；同意后持久化，之后启动不再弹。
    let disclosed = ui(|u| u.disclosed) || load_disclosed();
    if !disclosed {
        ask_consent();
        save_disclosed();
        ui(|u| u.disclosed = true);
    }

    // 会话线程。
    std::thread::spawn(move || session_thread(rx));

    // 主消息循环。
    main_loop();

    // 停掉我们启动的大脑（若持有）。
    if let Some(slot) = BRAIN.get() {
        let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
        drop(g.take());
    }
    0
}

fn register_class(
    hinst: HINSTANCE,
    class: &str,
    style: windows::Win32::UI::WindowsAndMessaging::WNDCLASS_STYLES,
    proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
    bg: windows::Win32::Graphics::Gdi::GET_STOCK_OBJECT_FLAGS,
) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style,
            lpfnWndProc: proc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: windows::Win32::UI::WindowsAndMessaging::HICON(std::ptr::null_mut()),
            hCursor: LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(bg).0 as *mut _),
            lpszMenuName: PCWSTR::default(),
            lpszClassName: pw(class),
            hIconSm: windows::Win32::UI::WindowsAndMessaging::HICON(std::ptr::null_mut()),
        };
        let _ = RegisterClassExW(&wc);
    }
}

/// 返回 true 表示已有实例在运行（本进程是重复实例，应唤醒第一实例后退出）。
/// 判据：命名互斥量已存在（`GetLastError()==ERROR_ALREADY_EXISTS`）。拿不到互斥量
/// 时返回 false（继续运行，不因单实例机制挡住使用）。
fn another_instance_running() -> bool {
    unsafe {
        let mutex = match CreateMutexW(None, false, pw(SINGLE_MUTEX)) {
            Ok(h) => h,
            Err(_) => return false, // 拿不到互斥量也继续（不因单实例机制挡住使用）
        };
        // 泄漏句柄以保活（进程退出时系统回收）。HANDLE 是 Copy，forget 无意义，
        // 用 `let _` 显式丢弃即可——句柄从不 CloseHandle，进程存活期间一直有效。
        let _ = mutex;
        GetLastError().0 == 183 // ERROR_ALREADY_EXISTS
    }
}

fn signal_first_instance() {
    unsafe {
        if let Ok(ev) = CreateEventW(None, true, false, pw(SHOW_EVENT)) {
            let _ = SetEvent(ev);
        }
    }
}

fn ask_consent() {
    unsafe {
        let text = pet_disclosure(&[]);
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = MessageBoxW(
            Some(pet_hwnd()),
            PCWSTR(wide.as_ptr()),
            w!("Freefall 桌宠"),
            MB_YESNO | MB_ICONQUESTION | MB_TOPMOST,
        );
    }
}

fn main_loop() {
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
            let _ = windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
            if QUIT.load(Ordering::Relaxed) {
                break;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 桌宠窗体 proc
// ---------------------------------------------------------------------------

unsafe extern "system" fn pet_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        windows::Win32::UI::WindowsAndMessaging::WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        windows::Win32::UI::WindowsAndMessaging::WM_CREATE => {
            PET_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
            let dpi = GetDpiForWindow(hwnd);
            let _ = with_gfx(dpi, |_| ());
            let (x, y) = ui(|u| u.origin);
            position_pet(hwnd, x, y);
            let ta = SetTimer(Some(hwnd), IDT_ANIM, 33, None);
            let ts = SetTimer(Some(hwnd), IDT_SHOWPOLL, 200, None);
            diag(&format!(
                "WM_CREATE dpi={dpi} origin=({x},{y}) timer_anim={ta} timer_poll={ts}"
            ));
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_TIMER => match wparam.0 {
            IDT_ANIM => {
                render_frame(hwnd);
                LRESULT(0)
            }
            IDT_CLICK => {
                let _ = KillTimer(Some(hwnd), IDT_CLICK);
                show_panel();
                LRESULT(0)
            }
            IDT_SHOWPOLL => {
                poll_show_event(hwnd);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        },
        windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN => {
            let (cx, cy) = cursor_pos();
            ui(|u| {
                u.pressing = true;
                u.dragging = false;
                u.press_cursor = (cx, cy);
                u.press_origin = u.origin;
            });
            let _ = SetCapture(hwnd);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE => {
            track_mouse_leave(hwnd);
            let (cx, cy) = cursor_pos();
            let mut became_drag = false;
            let mut new_origin = (0.0f64, 0.0f64);
            ui(|u| {
                u.hovering = true;
                if u.pressing && !u.dragging {
                    let dx = (cx - u.press_cursor.0) as f64;
                    let dy = (cy - u.press_cursor.1) as f64;
                    if is_drag(dx, dy) {
                        u.dragging = true;
                        became_drag = true;
                        u.origin = (u.press_origin.0 + dx, u.press_origin.1 + dy);
                        new_origin = u.origin;
                    }
                }
            });
            if became_drag {
                position_pet(hwnd, new_origin.0, new_origin.1);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_ => {
            ui(|u| u.hovering = false);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP => {
            let suppress = ui(|u| {
                let s = u.suppress_up;
                u.suppress_up = false;
                s
            });
            let was_drag = ui(|u| {
                u.pressing = false;
                u.dragging
            });
            let _ = ReleaseCapture();
            if was_drag {
                let (x, y) = ui(|u| u.origin);
                save_origin(x, y);
            } else if !suppress {
                // 单击：等一个双击窗口期再开面板。
                let dbl = GetDoubleClickTime();
                SetTimer(Some(hwnd), IDT_CLICK, dbl + 50, None);
            }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDBLCLK => {
            let _ = KillTimer(Some(hwnd), IDT_CLICK);
            ui(|u| u.suppress_up = true);
            toggle_voice();
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_RBUTTONDOWN => {
            show_pet_menu(hwnd);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            if (MENU_BASE..MENU_BASE + 5).contains(&id) {
                handle_menu(MenuAction::from_id(id - MENU_BASE));
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_PET_STATE => {
            // SAFETY: 会话线程 Box::into_raw 装箱，这里取回并释放。
            let m = Box::from_raw(lparam.0 as *mut UiMsg);
            handle_ui_msg(*m);
            LRESULT(0)
        }
        // 普通窗口渲染：跳过类背景刷的擦除（避免白闪），WM_PAINT 时把整块画布
        // 从内存 DC BitBlt 到客户区；窗口形状由 present() 的 SetWindowRgn 裁剪。
        windows::Win32::UI::WindowsAndMessaging::WM_ERASEBKGND => LRESULT(1),
        windows::Win32::UI::WindowsAndMessaging::WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let dpi = GetDpiForWindow(hwnd);
            let _ = with_gfx(dpi, |gfx| {
                // SAFETY: 闭包是安全上下文，BitBlt 需显式 unsafe 块；hdc 来自 BeginPaint。
                unsafe {
                    let _ = BitBlt(
                        hdc,
                        0,
                        0,
                        gfx.width as i32,
                        gfx.height as i32,
                        Some(gfx.memdc),
                        0,
                        0,
                        SRCCOPY,
                    );
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DPICHANGED => {
            let rect = *(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0x0004), // SWP_NOZORDER
            );
            let dpi = GetDpiForWindow(hwnd);
            let _ = with_gfx(dpi, |_| ());
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), IDT_ANIM);
            let _ = KillTimer(Some(hwnd), IDT_SHOWPOLL);
            QUIT.store(true, Ordering::Relaxed);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

impl MenuAction {
    fn from_id(id: usize) -> MenuAction {
        match id {
            0 => MenuAction::OpenCommandPanel,
            1 => MenuAction::ToggleVoice,
            2 => MenuAction::ResetPosition,
            3 => MenuAction::HidePet,
            _ => MenuAction::Quit,
        }
    }
}

fn handle_ui_msg(m: UiMsg) {
    match m {
        UiMsg::State(s) => {
            let done = matches!(s, PetState::Done);
            ui(|u| {
                u.state = s.clone();
                if done {
                    u.done_at = Some(Instant::now());
                }
            });
        }
        UiMsg::Voice(on) => ui(|u| u.voice_on = on),
        UiMsg::Say(text) => show_bubble(&text),
    }
}

fn handle_menu(action: MenuAction) {
    match action {
        MenuAction::OpenCommandPanel => show_panel(),
        MenuAction::ToggleVoice => toggle_voice(),
        MenuAction::ResetPosition => {
            let dpi = unsafe { GetDpiForWindow(pet_hwnd()) };
            let scale = dpi as f64 / 96.0;
            let area = work_area();
            let (x, y) = crate::pet::default_origin(PET_WIDTH as f64 * scale, PET_HEIGHT as f64 * scale, area);
            ui(|u| u.origin = (x, y));
            save_origin(x, y);
            position_pet(pet_hwnd(), x, y);
        }
        MenuAction::HidePet => {
            unsafe {
                let _ = ShowWindow(pet_hwnd(), SW_HIDE);
            };
        }
        MenuAction::Quit => {
            QUIT.store(true, Ordering::Relaxed);
            unsafe { PostQuitMessage(0) };
        }
    }
}

fn toggle_voice() {
    let on = !VOICE_ON.load(Ordering::Relaxed);
    VOICE_ON.store(on, Ordering::Relaxed);
    post_ui(UiMsg::Voice(on));
    if on {
        send_cmd(Cmd::VoiceOn);
    } else {
        send_cmd(Cmd::VoiceOff);
    }
}

// ---------------------------------------------------------------------------
// 位置 / 注册表
// ---------------------------------------------------------------------------

fn position_pet(hwnd: HWND, x: f64, y: f64) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let scale = dpi as f64 / 96.0;
        let w = (PET_WIDTH as f64 * scale).round() as i32;
        let h = (PET_HEIGHT as f64 * scale).round() as i32;
        let _ = SetWindowPos(
            hwnd,
            None,
            x.round() as i32,
            y.round() as i32,
            w,
            h,
            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0x0004 | 0x0010),
        );
    }
}

fn cursor_pos() -> (i32, i32) {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        (p.x, p.y)
    }
}

fn work_area() -> (f64, f64, f64, f64) {
    unsafe {
        let mut r = RECT::default();
        let _ = SystemParametersInfoW(
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_ACTION(48), // SPI_GETWORKAREA
            0,
            Some(&mut r as *mut RECT as *mut _),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        (r.left as f64, r.top as f64, r.right as f64, r.bottom as f64)
    }
}

fn load_origin() -> Option<(f64, f64)> {
    unsafe {
        let mut hkey = HKEY(std::ptr::null_mut());
        let err = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            pw(crate::pet::REG_KEY),
            None,
            PCWSTR::default(),
            REG_OPEN_CREATE_OPTIONS(0),
            KEY_ALL_ACCESS,
            None,
            &mut hkey,
            None,
        );
        if err.0 != 0 {
            return None;
        }
        let x = read_qword(hkey, w!("OriginX"));
        let y = read_qword(hkey, w!("OriginY"));
        let _ = RegCloseKey(hkey);
        match (x, y) {
            (Some(x), Some(y)) => Some((x, y)),
            _ => None,
        }
    }
}

fn save_origin(x: f64, y: f64) {
    unsafe {
        let mut hkey = HKEY(std::ptr::null_mut());
        let err = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            pw(crate::pet::REG_KEY),
            None,
            PCWSTR::default(),
            REG_OPEN_CREATE_OPTIONS(0),
            KEY_ALL_ACCESS,
            None,
            &mut hkey,
            None,
        );
        if err.0 != 0 {
            return;
        }
        write_qword(hkey, w!("OriginX"), x);
        write_qword(hkey, w!("OriginY"), y);
        let _ = RegCloseKey(hkey);
    }
}

unsafe fn read_qword(hkey: HKEY, name: PCWSTR) -> Option<f64> {
    let mut buf = [0u8; 8];
    let mut size = buf.len() as u32;
    let err = RegQueryValueExW(hkey, name, None, None, Some(buf.as_mut_ptr()), Some(&mut size));
    if err.0 != 0 || size < 8 {
        return None;
    }
    Some(f64::from_bits(u64::from_le_bytes(buf)))
}

unsafe fn write_qword(hkey: HKEY, name: PCWSTR, v: f64) {
    let bytes = v.to_le_bytes();
    let _ = RegSetValueExW(hkey, name, None, REG_QWORD, Some(&bytes));
}

/// 同意框是否已持久化过（首次启动弹过一次后不再弹）。
fn load_disclosed() -> bool {
    unsafe {
        let mut hkey = HKEY(std::ptr::null_mut());
        let err = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            pw(crate::pet::REG_KEY),
            None,
            PCWSTR::default(),
            REG_OPEN_CREATE_OPTIONS(0),
            KEY_ALL_ACCESS,
            None,
            &mut hkey,
            None,
        );
        if err.0 != 0 {
            return false;
        }
        let v = read_qword(hkey, w!("Disclosed"));
        let _ = RegCloseKey(hkey);
        v.unwrap_or(0.0) > 0.0
    }
}

fn save_disclosed() {
    unsafe {
        let mut hkey = HKEY(std::ptr::null_mut());
        let err = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            pw(crate::pet::REG_KEY),
            None,
            PCWSTR::default(),
            REG_OPEN_CREATE_OPTIONS(0),
            KEY_ALL_ACCESS,
            None,
            &mut hkey,
            None,
        );
        if err.0 != 0 {
            return;
        }
        write_qword(hkey, w!("Disclosed"), 1.0);
        let _ = RegCloseKey(hkey);
    }
}

// ---------------------------------------------------------------------------
// 命令面板 / 气泡 / 菜单
// ---------------------------------------------------------------------------

fn show_panel() {
    unsafe {
        let hwnd = panel_hwnd();
        if hwnd.0.is_null() {
            return;
        }
        let pet = pet_hwnd();
        let mut r = RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(pet, &mut r);
        let dpi = GetDpiForWindow(pet);
        let scale = dpi as f64 / 96.0;
        let pw = (240.0f64 * scale).round() as i32;
        let ph = (40.0f64 * scale).round() as i32;
        let mut px = r.left;
        let py = r.bottom + 4;
        let area = work_area();
        if (px as f64) + pw as f64 > area.2 {
            px = (area.2 - pw as f64).max(area.0) as i32;
        }
        let _ = SetWindowPos(
            hwnd,
            None,
            px,
            py,
            pw,
            ph,
            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0x0004 | 0x0010),
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        let vis = IsWindowVisible(hwnd).as_bool();
        // 前台锁经典解法：桌宠是 NOACTIVATE，单击它不会激活本进程，SetForegroundWindow
        // 可能被系统前台锁拒绝 → 面板可见但键盘焦点仍在用户上一个窗口（打字不进面板，
        // "命令面板无效"）。挂接当前前台线程的输入队列后再强制前台，随即解除。
        let fg = GetForegroundWindow();
        let fg_tid = GetWindowThreadProcessId(fg, None);
        let my_tid = GetCurrentThreadId();
        let fg_ok = if fg_tid != 0 && fg_tid != my_tid {
            let _ = AttachThreadInput(fg_tid, my_tid, true);
            let r = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(fg_tid, my_tid, false);
            r
        } else {
            SetForegroundWindow(hwnd)
        };
        // SetFocus 返回实际拿到焦点的窗口（Result<HWND>）；不等于 EDIT 即焦点没进去。
        let edit = edit_hwnd();
        let mut focus_is_edit = false;
        if !edit.0.is_null() {
            focus_is_edit = SetFocus(Some(edit)).map(|h| h.0 == edit.0).unwrap_or(false);
        }
        if !fg_ok.as_bool() {
            // 前台锁仍拒绝激活：模拟一次 ALT 按键解除锁定后重试（经典手法）。
            keybd_event(0xA4, 0, KEYBD_EVENT_FLAGS(0), 0); // VK_MENU 按下
            keybd_event(0xA4, 0, KEYEVENTF_KEYUP, 0); // VK_MENU 抬起
            let _ = SetForegroundWindow(hwnd);
            if !edit.0.is_null() {
                focus_is_edit = SetFocus(Some(edit)).map(|h| h.0 == edit.0).unwrap_or(false);
            }
        }
        diag(&format!(
            "show_panel: pos=({px},{py},{pw},{ph}) vis={vis} fg_ok={} focus_is_edit={focus_is_edit} fg_tid={fg_tid} my_tid={my_tid}",
            fg_ok.as_bool()
        ));
    }
}

fn hide_panel() {
    unsafe {
        let hwnd = panel_hwnd();
        if hwnd.0.is_null() {
            return;
        }
        if IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn submit_panel() {
    unsafe {
        let edit = edit_hwnd();
        if edit.0.is_null() {
            return;
        }
        let text = get_edit_text(edit);
        diag(&format!("submit_panel: text_len={}", text.trim().chars().count()));
        if !text.trim().is_empty() {
            send_cmd(Cmd::Text(text));
            post_ui(UiMsg::State(PetState::Thinking));
        }
        set_edit_text(edit, "");
        hide_panel();
    }
}

unsafe fn get_edit_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let got = GetWindowTextW(hwnd, buf.as_mut());
    if got <= 0 {
        return String::new();
    }
    buf.truncate(got as usize);
    String::from_utf16_lossy(&buf)
}

unsafe fn set_edit_text(hwnd: HWND, s: &str) {
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
}

fn show_pet_menu(hwnd: HWND) {
    unsafe {
        let listening = VOICE_ON.load(Ordering::Relaxed);
        let Ok(menu) = CreatePopupMenu() else { return };
        for (i, (_, label)) in crate::pet::menu_items(listening).into_iter().enumerate() {
            let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
                menu,
                windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(0), // MF_STRING
                MENU_BASE + i,
                pw(label),
            );
        }
        let (cx, cy) = cursor_pos();
        let _ = windows::Win32::UI::WindowsAndMessaging::TrackPopupMenu(
            menu,
            TRACK_POPUP_MENU_FLAGS(2), // TPM_RIGHTBUTTON
            cx,
            cy,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
    }
}

/// 把 &str 转成 PCWSTR：宽串泄漏保活（用于静态名称——类名、注册表键、
/// 互斥量/事件名、菜单文字；`w!` 宏只接受字面量，const &str 走这里）。
fn pw(s: &str) -> PCWSTR {
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let ptr = wide.as_ptr();
    std::mem::forget(wide);
    PCWSTR(ptr)
}

fn show_bubble(text: &str) {
    unsafe {
        let hwnd = bubble_hwnd();
        if hwnd.0.is_null() {
            return;
        }
        BUBBLE_TEXT.with(|t| *t.borrow_mut() = text.to_string());
        let dpi = GetDpiForWindow(pet_hwnd());
        let scale = dpi as f64 / 96.0;
        let text_w = with_gfx(dpi, |g| measure_text(g.scratch_dc, g.bubble_font, text)).unwrap_or(0);
        let bw = (text_w as f64 + 24.0 * scale).round() as i32;
        let bh = (34.0f64 * scale).round() as i32;
        let mut r = RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(pet_hwnd(), &mut r);
        let bx = r.left;
        let by = r.top - bh - 4;
        let _ = SetWindowPos(
            hwnd,
            None,
            bx,
            by,
            bw,
            bh,
            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0x0004 | 0x0010),
        );
        // 触发重绘（文字在 WM_PAINT 画）。InvalidateRect 在 Gdi 模块。
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, true);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), IDT_BUBBLE, 5000, None);
    }
}

unsafe fn measure_text(dc: HDC, font: HGDIOBJ, text: &str) -> i32 {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let old = SelectObject(dc, font);
    let mut sz = SIZE::default();
    if !wide.is_empty() {
        let _ = GetTextExtentPoint32W(dc, &wide, &mut sz);
    }
    SelectObject(dc, old);
    sz.cx
}

// ---------------------------------------------------------------------------
// 面板 / 气泡 proc + EDIT 子类化
// ---------------------------------------------------------------------------

const ES_AUTOHSCROLL: i32 = 128;
const ES_NOHIDESEL: i32 = 256;

unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        windows::Win32::UI::WindowsAndMessaging::WM_CREATE => {
            PANEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
            let edit_style = windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                windows::Win32::UI::WindowsAndMessaging::WS_CHILD.0
                    | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE.0
                    | windows::Win32::UI::WindowsAndMessaging::WS_BORDER.0
                    | (ES_AUTOHSCROLL as u32)
                    | (ES_NOHIDESEL as u32),
            );
            let edit = CreateWindowExW(
                windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                w!("EDIT"),
                PCWSTR::default(),
                edit_style,
                8,
                8,
                224,
                24,
                Some(hwnd),
                None,
                None,
                None,
            );
            if let Ok(e) = edit {
                EDIT_HWND.store(e.0 as isize, Ordering::Relaxed);
                // EDIT 默认无字体：在 PerMonitorV2 下系统默认字体可能极小甚至不渲染，
                // 视觉上就是一条空白（用户看到"白条"、以为无法输入）。显式设字体 +
                // 边框，让输入框清晰可见、caret 可定位。
                let dpi = GetDpiForWindow(hwnd);
                let font = make_font(10.5, dpi as f64 / 96.0);
                let _ = SendMessageW(e, WM_SETFONT, Some(WPARAM(font.0 as isize as usize)), Some(LPARAM(1)));
                // 子类化 EDIT：拦截回车/Esc/失焦。
                let old = SetWindowLongPtrW(e, GWLP_WNDPROC, edit_proc as *const () as isize);
                OLD_EDIT_PROC.store(old, Ordering::Relaxed);
            }
            diag(&format!(
                "panel WM_CREATE: EDIT_HWND={} (0=EDIT 创建失败)",
                EDIT_HWND.load(Ordering::Relaxed)
            ));
            LRESULT(0)
        }
        // 面板被 show_panel 调整大小时，让 EDIT 填满客户区（留小边距）：用户点面板
        // 任意位置都能获得焦点输入，不再依赖"恰好点到那 224×24 的小输入框"。
        windows::Win32::UI::WindowsAndMessaging::WM_SIZE => {
            let edit = edit_hwnd();
            if !edit.0.is_null() {
                let mut cr = RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut cr);
                let w = (cr.right - cr.left).max(0);
                let h = (cr.bottom - cr.top).max(0);
                const M: i32 = 6;
                let _ = SetWindowPos(
                    edit,
                    None,
                    M,
                    M,
                    (w - 2 * M).max(0),
                    (h - 2 * M).max(0),
                    windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0x0004 | 0x0010),
                );
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DESTROY => {
            PANEL_HWND.store(0, Ordering::Relaxed);
            EDIT_HWND.store(0, Ordering::Relaxed);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

const GWLP_WNDPROC: windows::Win32::UI::WindowsAndMessaging::WINDOW_LONG_PTR_INDEX =
    windows::Win32::UI::WindowsAndMessaging::WINDOW_LONG_PTR_INDEX(-4);

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        windows::Win32::UI::WindowsAndMessaging::WM_KEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u32;
            if vk == 13 {
                submit_panel(); // VK_RETURN
                LRESULT(0)
            } else if vk == 27 {
                hide_panel(); // VK_ESCAPE
                LRESULT(0)
            } else {
                call_old(hwnd, msg, wparam, lparam)
            }
        }
        // 不再"失焦即隐藏"：实机焦点在桌宠(NOACTIVATE)/面板间闪失，EDIT 刚拿到焦点
        // 就被 killfocus 隐藏，用户永远来不及输入（"白条、无法输入"）。面板保持打开，
        // 只在回车(提交)/Esc 时关闭。
        windows::Win32::UI::WindowsAndMessaging::WM_KILLFOCUS => {
            diag("panel edit killfocus (panel stays open)");
            call_old(hwnd, msg, wparam, lparam)
        }
        _ => call_old(hwnd, msg, wparam, lparam),
    }
}

fn call_old(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let old = OLD_EDIT_PROC.load(Ordering::Relaxed);
        if old == 0 {
            return DefWindowProcW(hwnd, msg, w, l);
        }
        type Proc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
        let f: Proc = std::mem::transmute(old as usize);
        CallWindowProcW(Some(f), hwnd, msg, w, l)
    }
}

unsafe extern "system" fn bubble_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        windows::Win32::UI::WindowsAndMessaging::WM_CREATE => {
            BUBBLE_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_TIMER => {
            if wparam.0 == IDT_BUBBLE {
                let _ = KillTimer(Some(hwnd), IDT_BUBBLE);
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        windows::Win32::UI::WindowsAndMessaging::WM_PAINT => {
            let text = BUBBLE_TEXT.with(|t| t.borrow().clone());
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let brush = CreateSolidBrush(COLORREF(0x00FFFFFF));
            let mut rect = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect);
            let _ = FillRect(hdc, &rect, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, COLORREF(0x0015171C));
            let wide: Vec<u16> = text.encode_utf16().collect();
            if !wide.is_empty() {
                let _ = TextOutW(hdc, 8, 8, &wide);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DESTROY => {
            BUBBLE_HWND.store(0, Ordering::Relaxed);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// 渲染
// ---------------------------------------------------------------------------

fn render_frame(hwnd: HWND) {
    let n = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let (t, hovering, state, done_at) = ui(|u| {
        if u.t0.is_none() {
            u.t0 = Some(Instant::now());
        }
        let target = if u.hovering { 1.06 } else { 1.0 };
        u.hover_s += (target - u.hover_s) * 0.3;
        let t = u.t0.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
        (t, u.hovering, u.state.clone(), u.done_at)
    });
    with_gfx(dpi, |gfx| {
        render_pet_pixels(gfx, t, hovering, &state, done_at);
        blend_badge_text(gfx, &state, hovering);
        if n % 600 == 1 {
            let center = unsafe { *gfx.bits.add(gfx.height / 2 * gfx.width + gfx.width / 2) };
            diag(&format!("frame {n} center={center:#010x}"));
        }
        present(gfx);
    });
}

fn render_pet_pixels(gfx: &Gfx, t: f64, hovering: bool, state: &PetState, done_at: Option<Instant>) {
    let b = (t * 2.2).sin(); // 呼吸 [-1,1]
    let h = if hovering { 1.06 } else { 1.0 };
    let breath_scale = 1.0 + 0.035 * b;
    let float_y = 2.2 * b;
    let k = 1.42 * breath_scale * h; // 盒→窗口逻辑缩放
    let ring = state.ring();
    let w = gfx.width;
    let hgt = gfx.height;
    let scale = gfx.scale;
    let feather = 1.0 / scale; // 1 物理像素 → 逻辑单位

    let c_wx = 62.0;
    let c_wy = 38.5 + float_y; // 盒中心 = 光晕/底座中心
    let listening = *state == PetState::Listening;
    let thinking = *state == PetState::Thinking;
    let ring_pulse = (t * 0.9).fract();

    unsafe {
        let bits = std::slice::from_raw_parts_mut(gfx.bits, w * hgt);
        let mask = std::slice::from_raw_parts_mut(gfx.drop_mask, w * hgt);
        for py in 0..hgt {
            let wy = (py as f64 + 0.5) / scale;
            let row = py * w;
            for px in 0..w {
                let wx = (px as f64 + 0.5) / scale;
                let mut out: u32 = 0;
                let mut content_cov: f32 = 0.0; // 水滴∪徽章的内容覆盖度（区域掩码用）

                // 到盒中心/光晕中心的距离（逻辑单位）。
                let cd = (wx - c_wx).hypot(wy - c_wy);

                // ① 光晕（高斯软团）。
                if cd < 45.0 {
                    let sigma = 12.0;
                    let inten = if matches!(state, PetState::Idle | PetState::Disconnected) {
                        if hovering { 0.22 } else { 0.12 }
                    } else {
                        0.26
                    };
                    let a = inten * (-(cd * cd) / (2.0 * sigma * sigma)).exp();
                    if a > 0.004 {
                        out = blend(out, argb(ring), a as f32);
                    }
                }

                // ② 底座圆（r27）+ 环描边。
                let base_cov = edge_coverage(cd - 27.0, feather);
                if base_cov > 0.0 {
                    out = blend(out, 0x00FFFFFF, base_cov * 0.55);
                    let ring_cov = edge_coverage((cd - 27.0).abs() - 0.6, feather);
                    if ring_cov > 0.0 {
                        out = blend(out, argb(ring), ring_cov);
                    }
                }

                // ③ listening 双环 + ④ done burst（中心 = 盒中心）。
                if listening {
                    for (s_mul, lw, alpha) in [(1.0 + ring_pulse * 0.9, 1.6, 0.55), (1.3 + ring_pulse * 1.3, 1.2, 0.22)]
                    {
                        let r = 11.0 * k * s_mul;
                        let cov = edge_coverage((cd - r).abs() - lw * 0.5 * k, feather);
                        if cov > 0.0 {
                            out = blend(out, argb(ring), cov * alpha as f32);
                        }
                    }
                }
                if let Some(at) = done_at {
                    let b0 = at.elapsed().as_secs_f64();
                    if b0 < 0.6 {
                        let s = 0.6 + 1.6 * (b0 / 0.6);
                        let r = 11.0 * k * s;
                        let lw = 2.0 * k * s;
                        let alpha = 0.5 * (1.0 - b0 / 0.6);
                        let cov = edge_coverage((cd - r).abs() - lw * 0.5, feather);
                        if cov > 0.0 {
                            out = blend(out, argb(0x1FA971), cov * alpha as f32);
                        }
                    }
                }

                // ⑤⑥⑦⑧⑨ 水滴（盒坐标）。
                let bx = (wx - c_wx) / k + 16.0;
                let by = (wy - c_wy) / k + 16.0;
                let d_box = drop_sd(bx, by);
                let d_phys = d_box * k * scale;
                let fill_cov = edge_coverage(d_phys, feather);
                content_cov = content_cov.max(fill_cov);
                if fill_cov > 0.0 {
                    let gt = ((bx + by) / 56.0).clamp(0.0, 1.0);
                    let fg = gradient_color(state, gt);
                    out = blend(out, argb(fg), fill_cov);

                    if thinking {
                        let phase = (t % 1.1) / 1.1;
                        let xoff = -24.0 + 48.0 * phase;
                        let cos25 = 25f64.to_radians().cos();
                        let sin25 = 25f64.to_radians().sin();
                        let u = (bx - 14.0 - xoff) * cos25 + (by - 14.0) * sin25;
                        let tgrad = ((u + 7.0) / 14.0).clamp(0.0, 1.0);
                        let alpha = shimmer_alpha(tgrad);
                        if alpha > 0.0 {
                            out = blend(out, 0x00FFFFFF, alpha as f32);
                        }
                    }

                    // 高光椭圆（旋转 -45°，盒坐标 (12.5,12.5)，半轴 4.5/3.0）。
                    let dx = bx - 12.5;
                    let dy = by - 12.5;
                    let c45 = 45f64.to_radians().cos();
                    let s45 = 45f64.to_radians().sin();
                    let xr = dx * c45 + dy * s45;
                    let yr = -dx * s45 + dy * c45;
                    let q = ((xr / 4.5).powi(2) + (yr / 3.0).powi(2)).sqrt();
                    let hd = (q - 1.0) * 3.0;
                    let hcov = edge_coverage(hd * k * scale, feather);
                    if hcov > 0.0 {
                        out = blend(out, 0x00FFFFFF, hcov * 0.35);
                    }

                    // 描边（白@0.95）。
                    let stroke_cov = edge_coverage(d_phys.abs() - 0.8 * k * scale, feather);
                    if stroke_cov > 0.0 {
                        out = blend(out, 0x00FFFFFF, stroke_cov * 0.95);
                    }

                    // 字形。
                    let glyph = glyph_alpha(state, bx, by, k, scale, feather);
                    if glyph > 0.0 {
                        out = blend(out, 0x00FFFFFF, glyph as f32);
                    }
                }

                // ⑩ 徽章胶囊（原始窗口逻辑坐标）。
                if let Some(text) = state.badge(hovering) {
                    let bcy = 84.5;
                    let hh = 10.0;
                    let cap_w = estimate_text_width(&text) + 25.5;
                    let hw = cap_w / 2.0;
                    let pd = round_rect_sd(wx, wy, 62.0, bcy, hw, hh, hh);
                    let pcov = edge_coverage(pd * scale, feather);
                    content_cov = content_cov.max(pcov);
                    if pcov > 0.0 {
                        out = blend(out, 0x00FFFFFF, pcov * 0.8);
                        let stroke = edge_coverage((pd * scale).abs() - 0.25 * scale, feather);
                        if stroke > 0.0 {
                            out = blend(out, 0x0015171C, stroke * 0.16);
                        }
                    }
                    let dot_cx = 62.0 - hw + 10.75;
                    let dd = (wx - dot_cx).hypot(wy - bcy);
                    let dcov = edge_coverage((dd - 2.75) * scale, feather);
                    if dcov > 0.0 {
                        out = blend(out, argb(state.badge_color()), dcov);
                    }
                }

                mask[row + px] = (content_cov * 255.0).round().clamp(0.0, 255.0) as u8;
                bits[row + px] = out;
            }
        }
    }
}

/// 用 GDI 把徽章文字渲染进 scratch，再按覆盖度把白字合成进主画布。
fn blend_badge_text(gfx: &Gfx, state: &PetState, hovering: bool) {
    let Some(text) = state.badge(hovering) else { return };
    unsafe {
        let scale = gfx.scale;
        let cap_w = estimate_text_width(&text) + 25.5;
        let hw = cap_w / 2.0;
        // 文字左缘（逻辑）= 胶囊左 + 17.5。
        let text_left = (62.0 - hw + 17.5) * scale;
        let text_cy = 84.5 * scale;
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return;
        }
        // 测量文字尺寸。
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(gfx.scratch_dc, &wide, &mut sz);
        let tw = sz.cx;
        let th = sz.cy;
        // scratch 区域填黑。
        let x0 = text_left.round() as isize;
        let y0 = (text_cy - th as f64 / 2.0).round() as isize;
        let region_w = (tw as usize + 2).min(gfx.width);
        let region_h = (th as usize + 2).min(gfx.height);
        if x0 < 0
            || y0 < 0
            || (x0 + region_w as isize) > gfx.width as isize
            || (y0 + region_h as isize) > gfx.height as isize
        {
            return;
        }
        let scratch = std::slice::from_raw_parts_mut(gfx.scratch_bits, gfx.width * gfx.height);
        for ry in 0..region_h {
            let base = ((y0 + ry as isize) * gfx.width as isize + x0) as usize;
            for rx in 0..region_w {
                scratch[base + rx] = 0xFF00_0000; // 不透明黑
            }
        }
        // 白字渲染。
        let _ = SetBkMode(gfx.scratch_dc, TRANSPARENT);
        let _ = SetTextColor(gfx.scratch_dc, COLORREF(0x00FFFFFF));
        let _ = TextOutW(gfx.scratch_dc, x0 as i32, y0 as i32, &wide);
        // 按覆盖度合成白字。
        let bits = std::slice::from_raw_parts_mut(gfx.bits, gfx.width * gfx.height);
        for ry in 0..region_h {
            let base = ((y0 + ry as isize) * gfx.width as isize + x0) as usize;
            for rx in 0..region_w {
                let cov = crate::pet::glyph_coverage(scratch[base + rx]);
                if cov > 0.0 {
                    bits[base + rx] = blend(bits[base + rx], 0x00FFFFFF, cov);
                }
            }
        }
    }
}

fn argb(rgb: u32) -> u32 {
    0xFF00_0000 | rgb
}

fn gradient_color(state: &PetState, t: f64) -> u32 {
    let (c0, c1, c2) = match state {
        PetState::Waiting | PetState::Paused => (0xF2A600, 0xF2A600, 0xD48A00),
        PetState::Error => (0xE3365A, 0xE3365A, 0xE3365A),
        _ => (0xFF8F61, 0xFF6233, 0xE34A1C),
    };
    lerp_color(c0, c1, c2, t)
}

fn lerp_color(c0: u32, c1: u32, c2: u32, t: f64) -> u32 {
    let (c, d) = if t < 0.5 { (c0, c1) } else { (c1, c2) };
    let lt = if t < 0.5 { t / 0.5 } else { (t - 0.5) / 0.5 };
    let r = lerp_chan((c >> 16) & 0xFF, (d >> 16) & 0xFF, lt);
    let g = lerp_chan((c >> 8) & 0xFF, (d >> 8) & 0xFF, lt);
    let b = lerp_chan(c & 0xFF, d & 0xFF, lt);
    (r << 16) | (g << 8) | b
}

fn lerp_chan(a: u32, b: u32, t: f64) -> u32 {
    (a as f64 + (b as f64 - a as f64) * t).round().clamp(0.0, 255.0) as u32
}

fn shimmer_alpha(t: f64) -> f64 {
    if t <= 1.0 / 3.0 {
        (t / (1.0 / 3.0)) * 0.8
    } else if t <= 2.0 / 3.0 {
        0.8 + (0.5 - 0.8) * ((t - 1.0 / 3.0) / (1.0 / 3.0))
    } else {
        0.5 + (0.0 - 0.5) * ((t - 2.0 / 3.0) / (1.0 / 3.0))
    }
}

fn glyph_alpha(state: &PetState, bx: f64, by: f64, k: f64, scale: f64, feather: f64) -> f64 {
    match state {
        PetState::Paused | PetState::Waiting => {
            let bar = |cx: f64| round_rect_sd(bx, by, cx, 16.0, 1.1, 3.5, 0.8);
            edge_coverage(bar(13.8).min(bar(18.2)) * k * scale, feather) as f64
        }
        PetState::Error => {
            let stem = round_rect_sd(bx, by, 16.0, 15.9, 1.0, 3.35, 0.8);
            let dot = round_rect_sd(bx, by, 16.0, 21.3, 1.0, 1.0, 0.8);
            edge_coverage(stem.min(dot) * k * scale, feather) as f64
        }
        PetState::Done => {
            let d = seg_sd(bx, by, 12.0, 16.5, 14.5, 19.0).min(seg_sd(bx, by, 14.5, 19.0, 20.0, 12.5));
            edge_coverage((d - 1.0) * k * scale, feather) as f64
        }
        _ => 0.0,
    }
}

fn seg_sd(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let len2 = dx * dx + dy * dy;
    if len2 == 0.0 {
        return (px - ax).hypot(py - ay);
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
    let qx = ax + t * dx;
    let qy = ay + t * dy;
    (px - qx).hypot(py - qy)
}

fn estimate_text_width(text: &str) -> f64 {
    text.chars()
        .map(|c| if (c as u32) > 0x2E7F { 10.5 } else { 6.0 })
        .sum::<f64>()
}

/// 把一帧呈现到桌宠窗口：普通窗口路径，不依赖 DWM 对分层窗口的合成。
///
/// 步骤：①窗口尺寸跟随画布（物理像素）；②按 alpha 掩码用 [`region_from_bits`] +
/// [`SetWindowRgn`] 切出水滴形——**系统接管区域句柄，无需手动释放**，下一帧换新
/// 区域时旧区域由系统自动回收，故逐帧调用不泄漏；③请求重绘 → WM_PAINT 把画布
/// BitBlt 到客户区。GDI region 裁剪不走合成器，任何机器都可见（分层/ULW 路径在
/// 个别机器上完全不合成：窗口存在、visible、ULW 返回 Ok，屏幕却一个像素都没有）。
fn present(gfx: &Gfx) {
    unsafe {
        let hwnd = pet_hwnd();
        if hwnd.0.is_null() {
            return;
        }
        // 窗口客户区 = 画布物理尺寸。SWP_NOMOVE 不动位置（位置由 position_pet/拖动管理）。
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            gfx.width as i32,
            gfx.height as i32,
            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0x0002 | 0x0004 | 0x0010),
        );
        let rgn = region_from_bits(gfx);
        let region_ok = rgn.is_some();
        if let Some(r) = rgn {
            // SetWindowRgn 成功后系统接管 r；之后不得再对 r 做任何调用（含 DeleteObject）。
            let _ = SetWindowRgn(hwnd, Some(r), true);
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
        static FIRST: AtomicBool = AtomicBool::new(false);
        if !FIRST.swap(true, Ordering::Relaxed) {
            let mut rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rect);
            let vis = IsWindowVisible(hwnd).as_bool();
            diag(&format!(
                "present first: win=({},{},{},{}) visible={} region_ok={}",
                rect.left, rect.top, rect.right, rect.bottom, vis, region_ok
            ));
        }
    }
}

/// 从水滴覆盖度掩码（[`Gfx::drop_mask`]，>=128 视为内容）切出区域，用于 [`SetWindowRgn`]
/// 裁剪窗口。掩码只记录水滴本体 + 徽章胶囊的覆盖度——不能用合成画布的 alpha，否则
/// 底座圆/光晕的半透明 alpha 会把区域切成"圆盘"。
///
/// 逐扫描线取水平 run，每个 run 一个矩形；序列化成 RGNDATA（头部 + 矩形数组）交给
/// [`ExtCreateRegion`]。注意 MSDN：ExtCreateRegion 的 `ncount` 参数是**缓冲区字节数**
/// （不是矩形个数），矩形个数写在头部 `RGNDATAHEADER.nCount` 字段里。返回的 HRGN 由
/// 调用方（[`present`] → SetWindowRgn）移交系统接管，本函数不释放。
unsafe fn region_from_bits(gfx: &Gfx) -> Option<HRGN> {
    let w = gfx.width;
    let h = gfx.height;
    if w == 0 || h == 0 {
        return None;
    }
    let mask = std::slice::from_raw_parts(gfx.drop_mask, w * h);
    let mut rects: Vec<RECT> = Vec::new();
    let (mut minx, mut miny, mut maxx, mut maxy) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for y in 0..h {
        let row = y * w;
        let mut x = 0;
        while x < w {
            if mask[row + x] >= 128 {
                let start = x;
                while x < w && mask[row + x] >= 128 {
                    x += 1;
                }
                if (start as i32) < minx {
                    minx = start as i32;
                }
                if (x as i32) > maxx {
                    maxx = x as i32;
                }
                if (y as i32) < miny {
                    miny = y as i32;
                }
                if ((y + 1) as i32) > maxy {
                    maxy = (y + 1) as i32;
                }
                rects.push(RECT {
                    left: start as i32,
                    top: y as i32,
                    right: x as i32,
                    bottom: (y + 1) as i32,
                });
            } else {
                x += 1;
            }
        }
    }
    if rects.is_empty() {
        return None; // 全透明：不设区域，窗口保持默认整矩形（此时本就没有可见内容）。
    }
    // 序列化：RGNDATAHEADER（dwSize/iType/nCount/nRgnSize/rcBound）+ N×RECT，全小端。
    let n = rects.len() as u32;
    let hdr = std::mem::size_of::<RGNDATAHEADER>() as u32;
    let mut buf: Vec<u8> = Vec::with_capacity(hdr as usize + rects.len() * std::mem::size_of::<RECT>());
    buf.extend_from_slice(&hdr.to_ne_bytes()); // dwSize = sizeof(RGNDATAHEADER)
    buf.extend_from_slice(&RDH_RECTANGLES.to_ne_bytes()); // iType
    buf.extend_from_slice(&n.to_ne_bytes()); // nCount（矩形个数）
    buf.extend_from_slice(&0u32.to_ne_bytes()); // nRgnSize
    let bound = RECT {
        left: minx,
        top: miny,
        right: maxx,
        bottom: maxy,
    };
    buf.extend_from_slice(&bound.left.to_ne_bytes());
    buf.extend_from_slice(&bound.top.to_ne_bytes());
    buf.extend_from_slice(&bound.right.to_ne_bytes());
    buf.extend_from_slice(&bound.bottom.to_ne_bytes());
    for r in &rects {
        buf.extend_from_slice(&r.left.to_ne_bytes());
        buf.extend_from_slice(&r.top.to_ne_bytes());
        buf.extend_from_slice(&r.right.to_ne_bytes());
        buf.extend_from_slice(&r.bottom.to_ne_bytes());
    }
    // ExtCreateRegion 的 ncount 参数 = 缓冲区字节数（MSDN）；lpdata 指向上面的 RGNDATA。
    let hrgn = ExtCreateRegion(None, buf.len() as u32, buf.as_ptr() as *const RGNDATA);
    if hrgn.0.is_null() {
        return None;
    }
    Some(hrgn)
}

fn track_mouse_leave(hwnd: HWND) {
    unsafe {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        let _ = TrackMouseEvent(&mut tme);
    }
}

fn poll_show_event(hwnd: HWND) {
    unsafe {
        let h = SHOW_EVENT_HANDLE.load(Ordering::Relaxed);
        if h == 0 {
            return;
        }
        let ev = windows::Win32::Foundation::HANDLE(h as *mut _);
        let r: WAIT_EVENT = WaitForSingleObject(ev, 0);
        if r.0 == WAIT_OBJECT_0.0 {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = ResetEvent(ev);
        }
    }
}

// ---------------------------------------------------------------------------
// 会话线程
// ---------------------------------------------------------------------------

fn session_thread(rx: Receiver<Cmd>) {
    diag("session thread start");
    let mut failures = 0u32;
    let mut backoff = 1u64;
    let mut client: Option<Client<WsTransport>> = None;
    let mut owner_token: Option<String> = None;
    let exe = std::env::current_exe().unwrap_or_default();

    post_ui(UiMsg::State(PetState::Connecting));

    loop {
        if QUIT.load(Ordering::Relaxed) {
            break;
        }
        // 排空命令。
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Cmd::Text(s) => {
                    if let Some(c) = &mut client {
                        let _ = c.send_text(&s);
                    }
                }
                Cmd::VoiceOn => start_mic_thread(),
                Cmd::VoiceOff => stop_mic_thread(),
                Cmd::Audio(pcm) => {
                    if let Some(c) = &mut client {
                        let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
                        let ts = c.now();
                        let frame = media::encode(MediaKind::AudioIn, ts, 0, &bytes);
                        let _ = c.send_media(frame);
                    }
                }
            }
        }

        // 确保连接。
        if client.is_none() {
            match ensure_connected(&exe, &mut owner_token, failures) {
                Ok(c) => {
                    client = Some(c);
                    failures = 0;
                    backoff = 1;
                    diag("brain + websocket connected");
                    post_ui(UiMsg::State(PetState::Idle));
                }
                Err(e) => {
                    diag(&format!("ensure_connected failed: {e}"));
                    failures += 1;
                    let state = if failures >= 2 {
                        PetState::Unreachable
                    } else {
                        PetState::Disconnected
                    };
                    post_ui(UiMsg::State(state));
                    std::thread::sleep(Duration::from_secs(backoff));
                    backoff = (backoff * 2).min(8);
                    continue;
                }
            }
        }

        // pump 事件。
        let c = client.as_mut().unwrap();
        match c.pump(Duration::from_millis(100)) {
            Ok(Some(ev)) => map_brain_event(ev),
            Ok(None) => {}
            Err(e) => {
                diag(&format!("pump err: {e}"));
                client = None;
            }
        }
    }

    stop_mic_thread();
    if let Some(slot) = BRAIN.get() {
        let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
        drop(g.take());
    }
}

fn ensure_connected(
    exe: &std::path::Path,
    owner_token: &mut Option<String>,
    failures: u32,
) -> Result<Client<WsTransport>, String> {
    // 每 5 次失败重新 ensure（可能大脑没起）。
    if failures % 5 == 0 {
        let e = crate::brain::ensure(
            freefall_client_core::protocol::DEFAULT_BRAIN_URL,
            exe,
            Duration::from_secs(20),
        )?;
        diag(&format!(
            "ensure: started={} owner_token={}",
            e.started.is_some(),
            e.owner_token.is_some()
        ));
        if let Some(slot) = BRAIN.get() {
            let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
            drop(g.take());
            *g = e.started;
        }
        *owner_token = e.owner_token.or(owner_token.take());
    }
    let url = freefall_client_core::protocol::DEFAULT_BRAIN_URL.to_string();
    let transport = WsTransport::connect(&url, Duration::from_secs(5))?;
    let backends = fakes::backends(None).0;
    let mut cfg = ClientConfig::new(PET_CLIENT_NAME);
    cfg.confirm = ConfirmPolicy::Deny;
    cfg.owner_token = owner_token.clone();
    let mut client = Client::new(cfg, transport, backends);
    client.start(Duration::from_secs(10))?;
    Ok(client)
}

fn map_brain_event(ev: BrainEvent) {
    match ev {
        BrainEvent::Label(l) => {
            if let Some(s) = PetState::from_label(&l.label) {
                post_ui(UiMsg::State(s));
            }
        }
        BrainEvent::TaskUpdated(t) => {
            if t.state == "active" {
                post_ui(UiMsg::State(PetState::Working(Some(t.title))));
            }
        }
        BrainEvent::Say(s) => post_ui(UiMsg::Say(s.text)),
        BrainEvent::Error(_e) => post_ui(UiMsg::State(PetState::Error)),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// 麦克风线程（WASAPI）
// ---------------------------------------------------------------------------

fn start_mic_thread() {
    if MIC_RUNNING.swap(true, Ordering::Relaxed) {
        return; // 已在跑。
    }
    MIC_STOP.store(false, Ordering::Relaxed);
    MIC_SENT.store(0, Ordering::Relaxed);
    std::thread::spawn(mic_thread);
}

fn stop_mic_thread() {
    if MIC_RUNNING.load(Ordering::Relaxed) {
        MIC_STOP.store(true, Ordering::Relaxed);
        MIC_RUNNING.store(false, Ordering::Relaxed);
    }
}

fn mic_thread() {
    unsafe {
        diag("mic thread start");
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() {
            diag("mic: CoInitializeEx failed");
            MIC_RUNNING.store(false, Ordering::Relaxed);
            return;
        }
        // CLSID_MMDeviceEnumerator 未封装，手动 GUID。
        let clsid = windows::core::GUID {
            data1: 0xBCDE0395,
            data2: 0xE52F,
            data3: 0x467C,
            data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
        };
        let enumerator: Result<IMMDeviceEnumerator, windows::core::Error> = CoCreateInstance(&clsid, None, CLSCTX_ALL);
        let enumerator = match enumerator {
            Ok(e) => e,
            Err(e) => {
                diag(&format!("mic: CoCreateInstance(MMDeviceEnumerator) failed: {e}"));
                MIC_RUNNING.store(false, Ordering::Relaxed);
                return;
            }
        };
        let device = match enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) {
            Ok(d) => d,
            Err(e) => {
                diag(&format!(
                    "mic: GetDefaultAudioEndpoint(capture) failed: {e} — 无默认采集设备或麦克风被隐私设置禁用"
                ));
                MIC_RUNNING.store(false, Ordering::Relaxed);
                return;
            }
        };
        let audio_client: Result<IAudioClient, windows::core::Error> = device.Activate(CLSCTX_ALL, None);
        let audio_client = match audio_client {
            Ok(c) => c,
            Err(e) => {
                diag(&format!(
                    "mic: Activate(IMMDevice) failed: {e} — 0x80070005=E_ACCESSDENIED 即麦克风隐私权限未开"
                ));
                MIC_RUNNING.store(false, Ordering::Relaxed);
                return;
            }
        };
        // 混音格式通常是 WAVEFORMATEXTENSIBLE（wFormatTag=0xFFFE、cbSize=22，头后
        // 还有 22 字节扩展数据：SubFormat GUID / ChannelMask / ValidBits）。只复制
        // 18 字节头就交给 Initialize，它会按 cbSize 读到相邻垃圾内存 → 0x80070057
        // E_INVALIDARG（实机定论）。整块拷进活到 Initialize 结束的 Vec。
        let (wfx_buf, head) = match audio_client.GetMixFormat() {
            Ok(p) => {
                let head = *p;
                let total = std::mem::size_of::<WAVEFORMATEX>() + head.cbSize as usize;
                let mut buf = vec![0u8; total];
                std::ptr::copy_nonoverlapping(p as *const u8, buf.as_mut_ptr(), total);
                CoTaskMemFree(Some(p as *const _));
                (buf, head)
            }
            Err(e) => {
                diag(&format!("mic: GetMixFormat failed: {e}"));
                MIC_RUNNING.store(false, Ordering::Relaxed);
                return;
            }
        };
        let channels = head.nChannels as usize;
        let rate = head.nSamplesPerSec;
        // 现代声卡混音格式几乎都是 WAVE_FORMAT_EXTENSIBLE（wFormatTag=0xFFFE=65534），
        // 真实的 PCM16/IEEE-float 格式藏在扩展数据的 SubFormat GUID 里。布局：
        // WAVEFORMATEX(18) + Samples(2) + dwChannelMask(4) + SubFormat(16)，故
        // SubFormat.Data1 位于 offset 24（=1 KSDATAFORMAT_SUBTYPE_PCM、=3 _IEEE_FLOAT）。
        // 不解析它，tag=65534 会落进下方 match 的 `_ => Vec::new()` 分支，音频被整段
        // 丢弃（实机 sent=0 定论）。
        let tag: u32 = if head.wFormatTag == 0xFFFE {
            let sub = std::ptr::read_unaligned(wfx_buf.as_ptr().add(24) as *const u32);
            sub & 0xFFFF
        } else {
            head.wFormatTag as u32
        };
        let wfx: &WAVEFORMATEX = &*(wfx_buf.as_ptr() as *const WAVEFORMATEX);
        if let Err(e) = audio_client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 100000, 0, wfx, None) {
            diag(&format!("mic: Initialize failed: {e}"));
            MIC_RUNNING.store(false, Ordering::Relaxed);
            return;
        }
        if let Err(e) = audio_client.Start() {
            diag(&format!("mic: Start failed: {e}"));
            MIC_RUNNING.store(false, Ordering::Relaxed);
            return;
        }
        // 采集已启动：此行出现 = 麦克风设备可用且 WASAPI 打开成功；缺失 = 采集
        // 在设备/初始化/权限环节失败（静默），据此区分"麦克风没采到"与"大脑没转写"。
        diag(&format!("mic capture started rate={rate} ch={channels} tag={tag}"));
        let capture: Result<IAudioCaptureClient, windows::core::Error> = audio_client.GetService();
        let capture = match capture {
            Ok(c) => c,
            Err(e) => {
                diag(&format!("mic: GetService(IAudioCaptureClient) failed: {e}"));
                let _ = audio_client.Stop();
                MIC_RUNNING.store(false, Ordering::Relaxed);
                return;
            }
        };
        let mut errors = 0u32;
        while !MIC_STOP.load(Ordering::Relaxed) && !QUIT.load(Ordering::Relaxed) {
            let frames = match capture.GetNextPacketSize() {
                Ok(n) => n,
                Err(_) => {
                    errors += 1;
                    if errors > 50 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
            };
            if frames == 0 {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut num_frames = 0u32;
            let mut flags = 0u32;
            if capture
                .GetBuffer(&mut data, &mut num_frames, &mut flags, None, None)
                .is_err()
            {
                errors += 1;
                if errors > 50 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;
            if !silent && num_frames > 0 {
                let byte_len = (num_frames * wfx.nBlockAlign as u32) as usize;
                let bytes = std::slice::from_raw_parts(data, byte_len);
                let pcm: Vec<i16> = match tag {
                    1 => bytes
                        .chunks_exact(2)
                        .map(|b| i16::from_le_bytes([b[0], b[1]]))
                        .collect(),
                    3 => bytes
                        .chunks_exact(4)
                        .map(|b| {
                            let f = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                            (f * 32767.0).round().clamp(-32768.0, 32767.0) as i16
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                if !pcm.is_empty() {
                    let prepared = prepare_audio(&pcm, channels, rate);
                    if !prepared.is_empty() {
                        send_cmd(Cmd::Audio(prepared));
                        MIC_SENT.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            let _ = capture.ReleaseBuffer(num_frames);
        }
        diag(&format!(
            "mic: capture loop exited errors={} sent={} (sent>0=音频已转发大脑，问题在转写侧；sent=0=采到但没发)",
            errors,
            MIC_SENT.load(Ordering::Relaxed)
        ));
        let _ = audio_client.Stop();
        MIC_RUNNING.store(false, Ordering::Relaxed);
    }
}

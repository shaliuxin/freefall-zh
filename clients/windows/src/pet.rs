//! The desktop pet (桌宠), OS-neutral decisions.
//!
//! 汉化版改进：macOS 的 `DesktopPet.swift` 在 Windows 端的孪生。所有会做决定
//! 的东西都在这里——状态到颜色和徽章文字的映射、拖动阈值、屏幕夹取、麦克风
//! PCM 的降混与重采样、右键菜单的条目——任何 OS 上都能测试（与本项目其余
//! 部分同一规矩）；只有调用 Windows API 的窗口、绘制推送与音频采集在
//! `win::pet`。
//!
//! 视觉沿用 Freefall 原生水滴（`Theme.swift` 的 P 色板，浅色模式取值）：
//! 呼吸光晕、听时声波、思考/执行光晕、待确认、出错、已完成，以及状态胶囊。

/// 桌宠窗口的尺寸（与 macOS `DesktopPetController.panelSize` 一致）。
pub const PET_WIDTH: i32 = 124;
pub const PET_HEIGHT: i32 = 102;

/// 注册表位置（HKCU\Software\Freefall\Pet），与 macOS 的 UserDefaults 键对应。
pub const REG_KEY: &str = r"Software\Freefall\Pet";

/// The pet's visual state. The first five mirror the macOS app's brain
/// status (`off`, `connecting`, `unreachable`, `connected` plus the buddy
/// state); `Working` carries the task title like `state.current?.title`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PetState {
    /// 未连接：大脑不在（macOS `status == .off`）。
    Disconnected,
    /// 连接中…
    Connecting,
    /// 未连通：大脑答不上话（macOS `status == .unreachable`）。
    Unreachable,
    /// 空闲：水滴静静呼吸。
    #[default]
    Idle,
    /// 正在听…：麦克风开着。
    Listening,
    /// 思考中…
    Thinking,
    /// 执行中…：任务在跑，`Some(title)` 时徽章显示任务名。
    Working(Option<String>),
    /// 待确认：大脑在等一个 yes。
    Waiting,
    /// 已暂停。
    Paused,
    /// 出错了。
    Error,
    /// 已完成。
    Done,
}

impl PetState {
    /// The ring color as 0xRRGGBB, the light-mode values of the macOS
    /// palette (`Theme.swift`: canopy/sky/hold/cutaway/landed/ink3).
    pub fn ring(&self) -> u32 {
        match *self {
            // macOS `DesktopPet.swift`: .off 用 ink3（灰），.idle/.done 用 landed（绿）。
            PetState::Disconnected => 0x8C919C,          // ink3
            PetState::Idle | PetState::Done => 0x1FA971, // landed
            PetState::Connecting | PetState::Waiting | PetState::Paused => 0xF2A600, // hold
            PetState::Unreachable | PetState::Error => 0xE3365A, // cutaway
            PetState::Thinking => 0x5E9BFF,              // sky
            PetState::Listening | PetState::Working(_) => 0xFF6233, // canopy
        }
    }

    /// 状态胶囊的文字（None：不显示，macOS 的 `statusBadge` 恒有值，这里
    ///  likewise）。`hovering` 时空闲态显示操作提示。
    pub fn badge(&self, hovering: bool) -> Option<String> {
        Some(match self {
            PetState::Disconnected => "未连接".into(),
            PetState::Connecting => "连接中…".into(),
            PetState::Unreachable => "未连通".into(),
            PetState::Idle => {
                if hovering {
                    "单击输入 · 双击语音".into()
                } else {
                    "Freefall".into()
                }
            }
            PetState::Listening => "正在听…".into(),
            PetState::Thinking => "思考中…".into(),
            PetState::Working(title) => match title.as_ref().filter(|t| !t.is_empty()) {
                Some(t) => {
                    // As on macOS: at most 7 characters, then an ellipsis.
                    let chars: Vec<char> = t.chars().collect();
                    if chars.len() > 7 {
                        format!("{}…", chars[..7].iter().collect::<String>())
                    } else {
                        t.clone()
                    }
                }
                None => "执行中…".into(),
            },
            PetState::Waiting => "待确认".into(),
            PetState::Paused => "已暂停".into(),
            PetState::Error => "出错了".into(),
            PetState::Done => "已完成".into(),
        })
    }

    /// The badge's dot color: the same as the ring, as on macOS.
    pub fn badge_color(&self) -> u32 {
        self.ring()
    }

    /// The brain's `computer.label.updated` text mapped to a state; unknown
    /// labels leave the state as it is (the pet keeps showing what it knows).
    ///
    /// 大脑实发的 label 全集（fork/src/freefall 源码核实）："Listening"、
    /// "Thinking"、"Paused"、"Waiting for you"（dispatch.py）、"Working"
    /// （dispatch.py）以及恢复旧值。"Idle"/"Done" 等是 macOS 侧的状态，
    /// 大脑并不发，这里一并接受以兼容。
    pub fn from_label(label: &str) -> Option<PetState> {
        Some(match label {
            "Idle" => PetState::Idle,
            "Listening" => PetState::Listening,
            "Thinking" => PetState::Thinking,
            "Working" | "Acting" => PetState::Working(None),
            // 大脑在 dispatch.py 里实发的是 "Waiting for you"（不是 "Waiting"）。
            "Waiting" | "Waiting for you" | "Confirming" => PetState::Waiting,
            "Paused" => PetState::Paused,
            "Error" => PetState::Error,
            "Done" => PetState::Done,
            _ => return None,
        })
    }
}

/// A press became a drag once the pointer moved past this many pixels
/// (macOS `DesktopPetPanel.mouseDragged`: `hypot(dx, dy) > 4`).
pub const DRAG_THRESHOLD_PX: f64 = 4.0;

pub fn is_drag(dx: f64, dy: f64) -> bool {
    dx.hypot(dy) > DRAG_THRESHOLD_PX
}

/// Keep the pet near the screen, as on macOS: it may bleed 10 px sideways
/// and 6 px vertically past the visible frame, so it can never be lost.
/// `area` is the work area in top-left coordinates (left, top, right,
/// bottom), physical pixels.
pub fn clamp_origin(x: f64, y: f64, w: f64, h: f64, area: (f64, f64, f64, f64)) -> (f64, f64) {
    let (left, top, right, bottom) = area;
    let x = x.clamp(left - 10.0, right - w + 10.0);
    let y = y.clamp(top - 6.0, bottom - h + 6.0);
    (x, y)
}

/// The default spot: the bottom-right corner of the work area, 20 px in
/// from the right edge and 24 px above the bottom (macOS `defaultOrigin`,
/// converted to top-left coordinates).
pub fn default_origin(w: f64, h: f64, area: (f64, f64, f64, f64)) -> (f64, f64) {
    let (_left, _top, right, bottom) = area;
    (right - w - 20.0, bottom - h - 24.0)
}

/// PCM16 downmix to mono: the brain hears 24 kHz mono (`media.rs`).
pub fn to_mono(samples: &[i16], channels: usize) -> Vec<i16> {
    if channels <= 1 {
        return samples.to_vec();
    }
    samples
        .chunks(channels)
        .map(|frame| {
            let sum: i32 = frame.iter().map(|&s| s as i32).sum();
            (sum / channels as i32) as i16
        })
        .collect()
}

/// Linear resample to `to` Hz. The microphone's mix format is whatever the
/// device runs at (often 44.1 or 48 kHz); the brain transcribes 24 kHz.
pub fn resample(samples: &[i16], from: u32, to: u32) -> Vec<i16> {
    if from == 0 || to == 0 || from == to || samples.is_empty() {
        return samples.to_vec();
    }
    let from = from as f64;
    let to = to as f64;
    let n = ((samples.len() as f64 - 1.0) * to / from).floor() as usize + 1;
    (0..n)
        .map(|i| {
            let pos = i as f64 * from / to;
            let lo = pos.floor() as usize;
            let hi = (lo + 1).min(samples.len() - 1);
            let frac = (pos - lo as f64) as f32;
            let a = samples[lo] as f32;
            let b = samples[hi] as f32;
            (a + (b - a) * frac).round().clamp(-32768.0, 32767.0) as i16
        })
        .collect()
}

/// One microphone block ready for the brain: mono, 24 kHz, PCM16.
pub fn prepare_audio(pcm: &[i16], channels: usize, rate: u32) -> Vec<i16> {
    resample(&to_mono(pcm, channels), rate, 24000)
}

/// The right-click menu, in the order the macOS pet shows them (minus the
/// items a terminal-free pet has no use for: 历史记录 and 设置 live in the
/// CLI client; 停止当前任务 needs the client's monitor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    OpenCommandPanel,
    ToggleVoice,
    ResetPosition,
    HidePet,
    Quit,
}

pub fn menu_items(listening: bool) -> Vec<(MenuAction, &'static str)> {
    vec![
        (MenuAction::OpenCommandPanel, "打开命令面板"),
        (
            MenuAction::ToggleVoice,
            if listening {
                "停止语音输入"
            } else {
                "开始语音输入（双击桌宠）"
            },
        ),
        (MenuAction::ResetPosition, "重置桌宠位置"),
        (MenuAction::HidePet, "隐藏桌面宠物"),
        (MenuAction::Quit, "退出 Freefall"),
    ]
}

// ---------------------------------------------------------------------------
// 绘制几何：全部是纯函数，任何 OS 上都能测试（项目铁律：会做决定的东西
// OS 中立）。win::pet 只负责把结果交给 Windows API。
// ---------------------------------------------------------------------------

/// 桌宠缓冲里的一个像素：0xAARRGGBB（DIB 32 bpp 的小端布局：B、G、R、A 字节）。
pub type Pixel = u32;

/// 把 0xAARRGGBB 拆成 (r, g, b, a)。
pub fn split(px: Pixel) -> (u8, u8, u8, u8) {
    (
        ((px >> 16) & 0xFF) as u8,
        ((px >> 8) & 0xFF) as u8,
        (px & 0xFF) as u8,
        ((px >> 24) & 0xFF) as u8,
    )
}

/// 源覆盖（source-over）合成：`fg` 以 `src_a` 的覆盖度叠在 `dst` 上。
/// alpha 通道必须一起合成（`out_a = a + dst_a·(1−a)`），UpdateLayeredWindow
/// 会拿缓冲的 alpha 当逐像素透明度——背景必须保持 alpha=0，光晕才是半透明，
/// 否则整个窗体会变成一块不透明矩形。颜色通道按 out_a 归一（直线 alpha）。
pub fn blend(dst: Pixel, fg: Pixel, src_a: f32) -> Pixel {
    let a = src_a.clamp(0.0, 1.0);
    let (dr, dg, db, da) = split(dst);
    let (fr, fg_, fb, _fa) = split(fg); // fg 的 alpha 不用：覆盖度由 src_a 给出
    let dst_a = da as f32 / 255.0;
    let out_a = a + dst_a * (1.0 - a);
    if out_a <= 0.0 {
        return 0; // 完全透明
    }
    // 直线 alpha 的源覆盖：out = (fg·a + dst·dst_a·(1−a)) / out_a。
    let mix = |d: u8, f: u8| -> u8 {
        let v = (f as f32 * a + d as f32 * dst_a * (1.0 - a)) / out_a;
        v.round().clamp(0.0, 255.0) as u8
    };
    let out_a_u8 = (out_a * 255.0).round().clamp(0.0, 255.0) as u32;
    (out_a_u8 << 24) | ((mix(dr, fr) as u32) << 16) | ((mix(dg, fg_) as u32) << 8) | mix(db, fb) as u32
}

/// 边缘抗锯齿覆盖度：有符号距离 `d`（负=内部）经羽化 `feather` 平滑到 0..1。
pub fn edge_coverage(d: f64, feather: f64) -> f32 {
    if feather <= 0.0 {
        return if d <= 0.0 { 1.0 } else { 0.0 };
    }
    let t = (feather * 0.5 - d) / feather; // d=-f/2 → 1，d=+f/2 → 0
    t.clamp(0.0, 1.0) as f32
}

/// macOS `DropShape` 的常量（28×28 伙伴盒，提示角在 (3,3)）：
/// 圆（圆心 (16,16) 半径 9）与从提示角引出的两条切线的凸包。
pub const DROP_TIP: (f64, f64) = (3.0, 3.0);
pub const DROP_CENTER: (f64, f64) = (16.0, 16.0);
pub const DROP_RADIUS: f64 = 9.0;
/// 两个切点（提示角到圆的切线落点），与 macOS 的 (18.43, 7.34)/(7.34, 18.43) 一致。
pub const DROP_TANGENT_A: (f64, f64) = (18.43, 7.34);
pub const DROP_TANGENT_B: (f64, f64) = (7.34, 18.43);

/// 三角形有符号距离（三条边平面最小值的相反数：内负外正；角部在羽化下略圆，视觉无差）。
fn tri_sd(x: f64, y: f64, a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
    // 有向边平面的最大值：内侧为负。
    let side = |p: (f64, f64), q: (f64, f64)| -> f64 {
        // 边 p→q 左侧的符号距离（逆时针为正）；顶点外取到两端点的最远距离。
        let dx = q.0 - p.0;
        let dy = q.1 - p.1;
        let vx = x - p.0;
        let vy = y - p.1;
        let cross = dx * vy - dy * vx;
        let len = dx.hypot(dy);
        if len == 0.0 {
            return vx.hypot(vy);
        }
        // 平面距离 + 顶点修正（顶点外由另两条边兜底）。
        cross / len
    };
    // 顶点序 TIP→A→B 在坐标代数里是逆时针（鞋带公式 > 0），内侧三个平面皆正。凸包
    // SDF 必须内负外正，取 -min。旧代码取 max：内外皆正，min(circle, tri) 里三角
    // 一边永远输——水滴尖端整块缺失，只剩一个圆球（实机"奇怪图形"根因之一）。
    -(side(a, b).min(side(b, c)).min(side(c, a)))
}

/// 水滴在 28×28 伙伴盒坐标下的有符号距离（负=内部）：圆 ∪ 切线三角形。
pub fn drop_sd(x: f64, y: f64) -> f64 {
    let (cx, cy) = DROP_CENTER;
    let circle = (x - cx).hypot(y - cy) - DROP_RADIUS;
    let triangle = tri_sd(x, y, DROP_TIP, DROP_TANGENT_A, DROP_TANGENT_B);
    circle.min(triangle)
}

/// GDI 抗锯齿文字留下的覆盖度：scratch 缓冲以不透明黑为底、白字绘制，
/// 像素通道值即 255×覆盖度。取各有效通道的最大者。
pub fn glyph_coverage(px: Pixel) -> f32 {
    let (r, g, b, _) = split(px);
    let a = (r as f32).max(g as f32).max(b as f32) / 255.0;
    a.clamp(0.0, 1.0)
}

/// 圆角矩形的有符号距离（中心 (cx,cy)，半宽半高 (hw,hh)，圆角 r）。
pub fn round_rect_sd(x: f64, y: f64, cx: f64, cy: f64, hw: f64, hh: f64, r: f64) -> f64 {
    let qx = (x - cx).abs() - (hw - r);
    let qy = (y - cy).abs() - (hh - r);
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    // 正确 SDF 取 max(qx,qy) 再夹 0（矩形外的角部距离场）；旧代码 min(qx,qy) 让
    // 圆角矩形退化成菱形（min 最负的斜带漏进内侧），徽章胶囊被画成菱形。
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

/// The consent the pet asks before its first words: what leaves this Mac-
/// like machine once the pet speaks or types. Shown once per recipient set
/// (the gate remembers it, as the CLI client's does).
pub fn pet_disclosure(recipients: &[String]) -> String {
    let whom = if recipients.is_empty() {
        "本机的大脑；未涉及任何托管服务".to_string()
    } else {
        recipients.join(", ")
    };
    format!(
        "Freefall 桌宠会把你说出的话（经语音转写）和你输入的文字发送给 {whom}，\
         直到桌宠退出。桌宠从不截屏、不点击、不输入。\
         点「是」接受，点「否」停止。"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_colors_follow_the_macos_palette() {
        assert_eq!(PetState::Listening.ring(), 0xFF6233);
        assert_eq!(PetState::Thinking.ring(), 0x5E9BFF);
        assert_eq!(PetState::Waiting.ring(), 0xF2A600);
        assert_eq!(PetState::Error.ring(), 0xE3365A);
        assert_eq!(PetState::Done.ring(), 0x1FA971);
        assert_eq!(PetState::Disconnected.ring(), 0x8C919C, "ink3, not landed");
        assert_eq!(PetState::Working(Some("t".into())).ring(), 0xFF6233);
    }

    #[test]
    fn the_badges_are_the_chinese_ones() {
        assert_eq!(PetState::Idle.badge(false).as_deref(), Some("Freefall"));
        assert_eq!(PetState::Idle.badge(true).as_deref(), Some("单击输入 · 双击语音"));
        assert_eq!(PetState::Listening.badge(false).as_deref(), Some("正在听…"));
        assert_eq!(PetState::Error.badge(false).as_deref(), Some("出错了"));
    }

    #[test]
    fn a_task_title_is_shortened_like_on_the_mac() {
        let short = PetState::Working(Some("打开记事本".into()));
        assert_eq!(short.badge(false).as_deref(), Some("打开记事本"));
        let long = PetState::Working(Some("帮我打开记事本并写一段话".into()));
        assert_eq!(long.badge(false).as_deref(), Some("帮我打开记事本…"));
        let empty = PetState::Working(Some(String::new()));
        assert_eq!(empty.badge(false).as_deref(), Some("执行中…"));
    }

    #[test]
    fn brain_labels_map_to_states_and_unknown_ones_do_not() {
        assert_eq!(PetState::from_label("Listening"), Some(PetState::Listening));
        assert_eq!(PetState::from_label("Working"), Some(PetState::Working(None)));
        assert_eq!(PetState::from_label("nonsense"), None);
    }

    #[test]
    fn the_brains_waiting_label_maps_to_waiting() {
        // 大脑 dispatch.py 实发的是 "Waiting for you"，不是裸 "Waiting"。
        assert_eq!(PetState::from_label("Waiting for you"), Some(PetState::Waiting));
        assert_eq!(PetState::from_label("Waiting"), Some(PetState::Waiting));
    }

    #[test]
    fn the_drag_threshold_is_four_pixels() {
        assert!(!is_drag(3.0, 0.0));
        assert!(is_drag(4.1, 0.0));
        assert!(is_drag(3.0, 3.0), "diagonal counts");
        assert!(!is_drag(0.0, 0.0));
    }

    #[test]
    fn the_pet_is_clamped_near_the_screen_with_the_mac_bleed() {
        // Work area 1920x1080 at the origin; a 124x102 pet.
        let area = (0.0, 0.0, 1920.0, 1080.0);
        let (x, y) = clamp_origin(5000.0, 5000.0, 124.0, 102.0, area);
        assert_eq!((x, y), (1920.0 - 124.0 + 10.0, 1080.0 - 102.0 + 6.0));
        let (x, y) = clamp_origin(-500.0, -500.0, 124.0, 102.0, area);
        assert_eq!((x, y), (-10.0, -6.0));
        let (x, y) = clamp_origin(700.0, 400.0, 124.0, 102.0, area);
        assert_eq!((x, y), (700.0, 400.0), "inside stays put");
    }

    #[test]
    fn the_default_spot_is_the_bottom_right_corner() {
        let area = (0.0, 0.0, 1920.0, 1040.0);
        let (x, y) = default_origin(124.0, 102.0, area);
        assert_eq!((x, y), (1920.0 - 124.0 - 20.0, 1040.0 - 102.0 - 24.0));
    }

    #[test]
    fn audio_is_downmixed_and_resampled_to_24k_mono() {
        // Stereo alternating loud/quiet downmixes to the average.
        let stereo = [1000i16, -1000, 2000, 0];
        assert_eq!(to_mono(&stereo, 2), [0, 1000]);
        assert_eq!(to_mono(&[7, 8], 1), [7, 8], "mono passes through");
        // 48k -> 24k halves the length; a constant stays constant.
        let flat: Vec<i16> = (0..480).map(|_| 1234).collect();
        let out = prepare_audio(&flat, 1, 48000);
        assert_eq!(out.len(), 240);
        assert!(out.iter().all(|&s| s == 1234));
        // An unknown rate passes through unchanged.
        assert_eq!(resample(&[1, 2, 3], 24000, 24000), [1, 2, 3]);
    }

    #[test]
    fn the_menu_is_in_the_macos_order() {
        let idle: Vec<_> = menu_items(false).iter().map(|(_, t)| *t).collect();
        assert_eq!(
            idle,
            [
                "打开命令面板",
                "开始语音输入（双击桌宠）",
                "重置桌宠位置",
                "隐藏桌面宠物",
                "退出 Freefall"
            ]
        );
        let listening = menu_items(true);
        assert_eq!(listening[1].1, "停止语音输入");
    }

    #[test]
    fn blend_composites_the_alpha_channel_too() {
        // 半覆盖到透明底：alpha 必须变成半透明，而不是被强制拉满。
        let half = blend(0x0000_0000, 0xFFFF_6233, 0.5);
        let (_, _, _, a) = split(half);
        assert!((a as i32 - 128).abs() <= 1, "alpha=128, got {a}");
        let (r, g, b, _) = split(half);
        assert_eq!((r, g, b), (0xFF, 0x62, 0x33), "颜色就是前景色");
        // 完全不覆盖：前景原样。
        assert_eq!(blend(0x80FF_0000, 0xFFFF_0000, 1.0), 0xFFFF_0000);
        // 零覆盖：背景原样。
        assert_eq!(blend(0x80FF_0000, 0xFFFF_00FF, 0.0), 0x80FF_0000);
        // 半透明底上再叠半透明：alpha 是 source-over，不是恒满。
        let twice = blend(blend(0x0000_0000, 0xFFFF_0000, 0.5), 0x8000_00FF, 0.5);
        let (_, _, _, a2) = split(twice);
        assert!((190..=193).contains(&a2), "0.5+0.5·0.5=0.75→191，got {a2}");
    }

    #[test]
    fn the_disclosure_says_the_pet_never_captures() {
        let none = pet_disclosure(&[]);
        assert!(none.contains("本机的大脑"));
        assert!(none.contains("从不截屏"));
        let hosted = pet_disclosure(&["DeepSeek".to_string()]);
        assert!(hosted.contains("DeepSeek"));
    }
}

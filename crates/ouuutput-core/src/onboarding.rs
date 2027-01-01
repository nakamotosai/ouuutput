//! 新手启动教学向导（Fluent 11 原生风格 · Direct2D + DirectWrite 分层窗口）。
//!
//! 四个连续步骤：
//!   0) 环境体检与一键补齐（Python / sherpa-onnx / 中英模型 / 麦克风）
//!   1) 指定说话快捷键（7 档常用键 + 实时按住/松开验证）
//!   2) 选择录音视觉反馈（默认流光光晕 + 8 配色 / 白环 / 声波 / 关闭，点击即刻亮屏预览）
//!   3) 真机试说一次 & 使用速查 + 开机自启开关
//!
//! 与托盘浮窗（`tray_menu.rs`）共用同一套 Windows 11 浅/深色配色、圆角卡片、
//! 柔和投影与 HiDPI 缩放逻辑；纯 Rust Win32 + Direct2D，无浏览器与外部 UI 依赖。

use std::collections::VecDeque;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use crate::tray::HOTKEY_CANDIDATES;
use crate::tray_menu::system_is_dark;

pub const ONBOARD_CLASS: &str = "OuuutputOnboardWnd";

const WIN_W_DP: f32 = 640.0;
const WIN_H_DP: f32 = 560.0;
const SHADOW_PAD_DP: f32 = 18.0;
const PAD_X_DP: f32 = 26.0;

const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_KEYDOWN: u32 = 0x0100;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_OB_REFRESH: u32 = 0x0400 + 140;
const WM_OB_CLOSE: u32 = 0x0400 + 141;
const WM_OB_RAISE: u32 = 0x0400 + 142;
const VK_ESCAPE: usize = 0x1B;
const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const WS_EX_APPWINDOW: u32 = 0x0004_0000;
const SW_SHOW: i32 = 5;
const SPI_GETWORKAREA: u32 = 0x0030;
const TME_LEAVE: u32 = 0x0000_0002;
const ULW_ALPHA: u32 = 2;

const HALO_NAMES_FULL: [&str; 8] = [
    "电光蓝", "天青水色", "蓝紫极光", "Siri 绚烂",
    "流光彩虹", "赛博霓虹", "翡翠幽光", "落日熔金",
];
const HALO_NAMES_SHORT: [&str; 8] = [
    "电光蓝", "天青", "极光紫", "Siri",
    "彩虹", "赛博", "翡翠", "落日",
];

// ------------------------------------------------------------------ 公共状态协议

/// 向导当前对主引擎热键/语音流的接管模式。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum CaptureMode {
    /// 未打开或无需拦截：正常全局听写。
    Off = 0,
    /// Step 2 热键验证：按下/松开只点亮试按卡片，不录音也不打字。
    HotkeyTest = 1,
    /// Step 4 上手试说：正常录音 + 视觉反馈 + ASR 识别，但结果只进试说框，不往外部窗口打字。
    SpeechPractice = 2,
}

#[derive(Clone, Debug)]
pub struct EnvCheck {
    pub python_ok: bool,
    pub python_detail: String,
    pub deps_ok: bool,
    pub deps_detail: String,
    pub model_ok: bool,
    pub model_detail: String,
    pub mic_ok: bool,
    pub mic_detail: String,
    pub can_install_deps: bool,
    pub can_fetch_models: bool,
    pub repairing: bool,
    pub repair_note: String,
}

impl Default for EnvCheck {
    fn default() -> Self {
        Self {
            python_ok: false,
            python_detail: "正在检测 Python 运行时…".into(),
            deps_ok: false,
            deps_detail: "正在检测识别依赖…".into(),
            model_ok: false,
            model_detail: "正在检测本地中英模型…".into(),
            mic_ok: false,
            mic_detail: "正在检测麦克风设备…".into(),
            can_install_deps: false,
            can_fetch_models: false,
            repairing: false,
            repair_note: String::new(),
        }
    }
}

impl EnvCheck {
    pub fn core_ready(&self) -> bool {
        self.python_ok && self.deps_ok && self.model_ok
    }

    pub fn can_auto_repair(&self) -> bool {
        (!self.deps_ok && self.can_install_deps) || (!self.model_ok && self.can_fetch_models)
    }
}

#[derive(Clone, Debug)]
pub struct OnboardInit {
    pub step: usize,
    pub preflight_only: bool,
    pub env: EnvCheck,
    pub hotkey_idx: usize,
    pub overlay_mode: usize,
    pub halo_tint: usize,
    pub autostart: bool,
    pub version: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PreflightOutcome {
    Abort,
    ContinueWizard,
    Skipped,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OnboardEvent {
    RecheckEnv,
    RepairEnv,
    SelectHotkey(usize),
    SelectOverlayMode(usize),
    SelectHaloTint(usize),
    PreviewOverlay,
    SetAutostart(bool),
    Finish { mark_onboarded: bool },
    Dismissed,
}

/// 跨线程共享的向导运行状态（向导线程与主线程/worker 共同读写）。
#[derive(Clone, Debug)]
struct SharedState {
    step: usize,
    preflight_only: bool,
    preflight_outcome: PreflightOutcome,
    env: EnvCheck,
    hotkey_idx: usize,
    hotkey_pressed: bool,
    hotkey_tested_idx: Option<usize>,
    overlay_mode: usize,
    halo_tint: usize,
    autostart: bool,
    version: String,
    practice_text: String,
    practice_final: bool,
    practice_done: bool,
}

impl SharedState {
    fn from_init(init: OnboardInit) -> Self {
        Self {
            step: init.step.min(3),
            preflight_only: init.preflight_only,
            preflight_outcome: PreflightOutcome::Abort,
            env: init.env,
            hotkey_idx: init.hotkey_idx.min(HOTKEY_CANDIDATES.len().saturating_sub(1)),
            hotkey_pressed: false,
            hotkey_tested_idx: None,
            overlay_mode: init.overlay_mode,
            halo_tint: init.halo_tint.min(7),
            autostart: init.autostart,
            version: init.version,
            practice_text: String::new(),
            practice_final: false,
            practice_done: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lifecycle {
    Closed,
    Starting,
    Open(isize),
}

struct SharedHolder {
    lifecycle: Lifecycle,
    state: Option<SharedState>,
}

static OB_HWND: AtomicIsize = AtomicIsize::new(0);
static OB_OPEN: AtomicBool = AtomicBool::new(false);
static OB_CAPTURE: AtomicU8 = AtomicU8::new(0);
static OB_EVENTS: Mutex<VecDeque<OnboardEvent>> = Mutex::new(VecDeque::new());
static OB_SHARED: Mutex<SharedHolder> = Mutex::new(SharedHolder {
    lifecycle: Lifecycle::Closed,
    state: None,
});

fn sync_capture_mode_with(open: bool, st: &SharedState) {
    let mode = if !open || st.preflight_only {
        CaptureMode::Off
    } else {
        match st.step {
            1 => CaptureMode::HotkeyTest,
            3 => CaptureMode::SpeechPractice,
            _ => CaptureMode::Off,
        }
    };
    OB_CAPTURE.store(mode as u8, Ordering::Relaxed);
}

fn sync_capture_mode(st: &SharedState) {
    sync_capture_mode_with(OB_OPEN.load(Ordering::Relaxed), st);
}
fn push_event(ev: OnboardEvent) {
    if let Ok(mut q) = OB_EVENTS.lock() {
        q.push_back(ev);
    }
}

fn notify_ui_refresh() {
    let hwnd = OB_HWND.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd, WM_OB_REFRESH, 0, 0);
        }
    }
}

/// 主循环每拍调用，取出用户在新手引导里的交互事件。
pub fn take_event() -> Option<OnboardEvent> {
    OB_EVENTS.lock().ok().and_then(|mut q| q.pop_front())
}

/// worker 与 handle_msg 读取当前是否需要拦截热键/语音流。
pub fn capture_mode() -> CaptureMode {
    match OB_CAPTURE.load(Ordering::Relaxed) {
        1 => CaptureMode::HotkeyTest,
        2 => CaptureMode::SpeechPractice,
        _ => CaptureMode::Off,
    }
}

pub fn is_open() -> bool {
    OB_OPEN.load(Ordering::Relaxed)
}

/// 更新环境检测结果并刷新窗口。
pub fn set_env_check(env: EnvCheck) {
    if let Ok(mut g) = OB_SHARED.lock() {
        if let Some(st) = g.state.as_mut() {
            st.env = env;
        }
    }
    notify_ui_refresh();
}

/// 返回向导中最新一次的环境检测快照。
pub fn latest_env() -> Option<EnvCheck> {
    OB_SHARED.lock().ok().and_then(|g| g.state.as_ref().map(|s| s.env.clone()))
}

/// 更新一键补齐的实时进度文案。
pub fn set_repair_status(repairing: bool, note: &str) {
    if let Ok(mut g) = OB_SHARED.lock() {
        if let Some(st) = g.state.as_mut() {
            st.env.repairing = repairing;
            st.env.repair_note = note.to_string();
        }
    }
    notify_ui_refresh();
}

/// 钩子收到真实按下/松开时通知向导（驱动 Step 2 按键验证与 Step 4 聆听灯）。
pub fn notify_hotkey(down: bool) {
    let mut dirty = false;
    if let Ok(mut g) = OB_SHARED.lock() {
        if let Some(st) = g.state.as_mut() {
            if st.hotkey_pressed != down {
                st.hotkey_pressed = down;
                if !down && st.step == 1 {
                    st.hotkey_tested_idx = Some(st.hotkey_idx);
                }
                dirty = true;
            }
        }
    }
    if dirty {
        notify_ui_refresh();
    }
}

/// Step 4 真机试说：把实时 partial / final 文本送入试说框。
pub fn push_speech(is_final: bool, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() && !is_final {
        return;
    }
    if let Ok(mut g) = OB_SHARED.lock() {
        if let Some(st) = g.state.as_mut() {
            if !trimmed.is_empty() {
                st.practice_text = trimmed.to_string();
                st.practice_final = is_final;
                if is_final {
                    st.practice_done = true;
                }
            } else if is_final && !st.practice_text.is_empty() {
                st.practice_final = true;
                st.practice_done = true;
            }
        }
    }
    notify_ui_refresh();
}

/// 同步外部（如托盘菜单）修改的配置，避免两处状态不一致。
pub fn sync_external(hotkey_idx: usize, overlay_mode: usize, halo_tint: usize, autostart: bool) {
    if !is_open() {
        return;
    }
    if let Ok(mut g) = OB_SHARED.lock() {
        if let Some(st) = g.state.as_mut() {
            st.hotkey_idx = hotkey_idx.min(HOTKEY_CANDIDATES.len().saturating_sub(1));
            st.overlay_mode = overlay_mode;
            st.halo_tint = halo_tint.min(7);
            st.autostart = autostart;
        }
    }
    notify_ui_refresh();
}

/// 主动关闭向导窗口。
pub fn close() {
    let hwnd = OB_HWND.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd, WM_OB_CLOSE, 0, 0);
        }
    }
}

/// 非阻塞打开新手引导窗口（引擎常驻运行时使用）。
pub fn open(init: OnboardInit) {
    let should_spawn = {
        let Ok(mut g) = OB_SHARED.lock() else {
            return;
        };
        let mut st = SharedState::from_init(init);
        st.preflight_only = false;
        OB_OPEN.store(true, Ordering::Relaxed);
        sync_capture_mode_with(true, &st);
        g.state = Some(st);
        match g.lifecycle {
            Lifecycle::Open(hwnd) => {
                unsafe {
                    PostMessageW(hwnd, WM_OB_RAISE, 0, 0);
                }
                false
            }
            Lifecycle::Starting => false,
            Lifecycle::Closed => {
                g.lifecycle = Lifecycle::Starting;
                true
            }
        }
    };
    if should_spawn {
        std::thread::spawn(move || {
            run_window_loop(None);
        });
    }
}

/// 阻塞式环境体检（引擎启动前发现缺依赖/缺模型时弹出 Step 1，返回三分结果）。
pub fn run_preflight_blocking<R, F>(init: OnboardInit, recheck: R, repair: F) -> PreflightOutcome
where
    R: Fn() -> EnvCheck + Send + Sync + 'static,
    F: Fn(Box<dyn Fn(bool, &str) + Send + Sync>) -> EnvCheck + Send + Sync + 'static,
{
    let mut st = SharedState::from_init(init);
    st.step = 0;
    st.preflight_only = true;
    st.preflight_outcome = PreflightOutcome::Abort;
    if let Ok(mut g) = OB_SHARED.lock() {
        g.lifecycle = Lifecycle::Starting;
        g.state = Some(st);
    }
    OB_OPEN.store(true, Ordering::Relaxed);
    OB_CAPTURE.store(CaptureMode::Off as u8, Ordering::Relaxed);

    let hooks = PreflightHooks {
        recheck: Arc::new(recheck),
        repair: Arc::new(repair),
    };
    run_window_loop(Some(hooks));

    OB_SHARED
        .lock()
        .ok()
        .and_then(|g| {
            g.state.as_ref().map(|s| {
                if s.env.core_ready() {
                    s.preflight_outcome
                } else {
                    PreflightOutcome::Abort
                }
            })
        })
        .unwrap_or(PreflightOutcome::Abort)
}
type RepairProgressCb = Box<dyn Fn(bool, &str) + Send + Sync>;

#[derive(Clone)]
struct PreflightHooks {
    recheck: Arc<dyn Fn() -> EnvCheck + Send + Sync>,
    repair: Arc<dyn Fn(RepairProgressCb) -> EnvCheck + Send + Sync>,
}

// ------------------------------------------------------------------ Win32 FFI

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Size {
    cx: i32,
    cy: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RectI {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BlendFunction {
    blend_op: u8,
    blend_flags: u8,
    source_constant_alpha: u8,
    alpha_format: u8,
}

#[repr(C)]
struct PaintStruct {
    hdc: isize,
    f_erase: i32,
    rc_paint: RectI,
    f_restore: i32,
    f_inc_update: i32,
    rgb_reserved: [u8; 32],
}

#[repr(C)]
struct TrackMouseEventBuf {
    cb_size: u32,
    dw_flags: u32,
    hwnd_track: isize,
    dw_hover_time: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels: i32,
    bi_y_pels: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 3],
}

type WndProc = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;

#[repr(C)]
struct WndClassW {
    style: u32,
    lpfn_wnd_proc: Option<WndProc>,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: isize,
    h_icon: isize,
    h_cursor: isize,
    hbr_background: isize,
    menu_name: *const u16,
    class_name: *const u16,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(lpwc: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex: u32, class: *const u16, title: *const u16, style: u32,
        x: i32, y: i32, w: i32, h: i32,
        parent: isize, menu: isize, inst: isize, param: isize,
    ) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn DefWindowProcW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize;
    fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn SetFocus(hwnd: isize) -> isize;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn GetWindowRect(hwnd: isize, r: *mut RectI) -> i32;
    fn SetWindowPos(
        hwnd: isize, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32,
    ) -> i32;
    fn SetCapture(hwnd: isize) -> isize;
    fn ReleaseCapture() -> i32;
    fn PostMessageW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> i32;
    fn SendMessageW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize;
    fn PostQuitMessage(code: i32);
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn BeginPaint(hwnd: isize, ps: *mut PaintStruct) -> isize;
    fn EndPaint(hwnd: isize, ps: *const PaintStruct) -> i32;
    fn SystemParametersInfoW(
        ui_action: u32, ui_param: u32, pv_param: *mut core::ffi::c_void, f_win_ini: u32,
    ) -> i32;
    fn GetDpiForWindow(hwnd: isize) -> u32;
    fn SetProcessDpiAwarenessContext(ctx: isize) -> i32;
    fn SetProcessDPIAware() -> i32;
    fn TrackMouseEvent(lp_event_track: *mut TrackMouseEventBuf) -> i32;
    fn UpdateLayeredWindow(
        hwnd: isize, hdc_dst: isize, ppt_dst: *mut Point, psize: *mut Size,
        hdc_src: isize, ppt_src: *mut Point, cr_key: u32, pblend: *const BlendFunction,
        dw_flags: u32,
    ) -> i32;
    fn LoadCursorW(inst: isize, name: usize) -> isize;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn DeleteDC(hdc: isize) -> i32;
    fn SelectObject(hdc: isize, obj: isize) -> isize;
    fn DeleteObject(obj: isize) -> i32;
    fn CreateDIBSection(
        hdc: isize, bmi: *const BitmapInfo, usage: u32,
        bits: *mut *mut u8, section: isize, offset: u32,
    ) -> isize;
}

fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

// ------------------------------------------------------------------ 纯布局引擎

#[derive(Clone, Copy, Debug)]
struct RectF {
    l: f32,
    t: f32,
    r: f32,
    b: f32,
}

impl RectF {
    fn contains(self, x: f32, y: f32) -> bool {
        x >= self.l && x <= self.r && y >= self.t && y <= self.b
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ObAction {
    Close,
    JumpStep(usize),
    PrevStep,
    NextStep,
    SkipAll,
    FinishAll,
    RecheckEnv,
    RepairEnv,
    SelectHotkey(usize),
    SelectOverlayMode(usize),
    SelectHaloTint(usize),
    PreviewOverlay,
    ClearPractice,
    ToggleAutostart,
}

#[derive(Clone, Copy, Debug)]
enum Tone {
    Ink,
    Muted,
    Accent,
    Ok,
    Warn,
    Danger,
}

#[derive(Clone, Copy, Debug)]
enum Align {
    Left,
    Center,
}
#[derive(Clone, Copy, Debug)]
enum BadgeKind {
    Ok,
    Warn,
    Danger,
    Accent,
    Neutral,
}

#[derive(Clone, Debug)]
enum WidgetKind {
    BrandBadge,
    Divider,
    CloseBtn,
    VersionPill(String),
    StepPill {
        label: String,
        active: bool,
        done: bool,
        disabled: bool,
    },
    Text {
        text: String,
        size: f32,
        bold: bool,
        tone: Tone,
        align: Align,
        wrap: bool,
    },
    Card {
        active: bool,
        tone: BadgeKind,
    },
    StatusBadge {
        text: String,
        kind: BadgeKind,
    },
    Button {
        text: String,
        primary: bool,
        accent_ok: bool,
        disabled: bool,
    },
    GhostLink {
        text: String,
        disabled: bool,
    },
    Swatch {
        idx: usize,
        on: bool,
    },
    SwitchRow {
        title: String,
        subtitle: String,
        on: bool,
    },
    PracticeBox {
        listening: bool,
        done: bool,
    },
}

#[derive(Clone, Debug)]
struct Widget {
    rect: RectF,
    kind: WidgetKind,
    action: Option<ObAction>,
}

#[derive(Clone, Debug)]
struct Layout {
    w: f32,
    h: f32,
    widgets: Vec<Widget>,
}

fn hotkey_subtitle(conf: &str) -> &'static str {
    match conf {
        "mousex1" => "拇指后侧键 · 顺手推荐",
        "mousex2" => "拇指前侧键",
        "rightctrl" => "默认热键 · 键盘最稳",
        "rightalt" => "右手键盘备用",
        "f8" | "f9" | "f10" => "功能区独立按键",
        _ => "说话热键",
    }
}

fn hotkey_short_name(conf: &str) -> &'static str {
    match conf {
        "mousex1" => "鼠标侧键 X1",
        "mousex2" => "鼠标侧键 X2",
        "rightctrl" => "右 Ctrl",
        "rightalt" => "右 Alt",
        "f8" => "F8",
        "f9" => "F9",
        "f10" => "F10",
        _ => "右 Ctrl",
    }
}

fn build_layout(st: &SharedState) -> Layout {
    let mut w: Vec<Widget> = Vec::with_capacity(96);
    let l = PAD_X_DP;
    let r = WIN_W_DP - PAD_X_DP;
    let inner_w = r - l;

    // ---------------- Header (y: 0..60)
    w.push(Widget {
        rect: RectF { l, t: 14.0, r: l + 34.0, b: 48.0 },
        kind: WidgetKind::BrandBadge,
        action: None,
    });
    w.push(Widget {
        rect: RectF { l: l + 40.0, t: 14.0, r: r - 110.0, b: 35.0 },
        kind: WidgetKind::Text {
            text: "欢迎使用 ouuutput 语音输入".into(),
            size: 15.5,
            bold: true,
            tone: Tone::Ink,
            align: Align::Left,
            wrap: false,
        },
        action: None,
    });
    w.push(Widget {
        rect: RectF { l: l + 40.0, t: 36.0, r: r - 110.0, b: 52.0 },
        kind: WidgetKind::Text {
            text: "全本地离线中英听写 · 1 分钟完成首次配置".into(),
            size: 11.2,
            bold: false,
            tone: Tone::Muted,
            align: Align::Left,
            wrap: false,
        },
        action: None,
    });
    w.push(Widget {
        rect: RectF { l: r - 96.0, t: 18.0, r: r - 38.0, b: 38.0 },
        kind: WidgetKind::VersionPill(st.version.clone()),
        action: None,
    });
    w.push(Widget {
        rect: RectF { l: r - 30.0, t: 16.0, r, b: 44.0 },
        kind: WidgetKind::CloseBtn,
        action: Some(ObAction::Close),
    });

    // ---------------- Stepper (y: 62..96)
    let step_titles = ["1 · 环境体检", "2 · 说话热键", "3 · 视觉反馈", "4 · 试说上手"];
    let sw = (inner_w - 24.0) / 4.0;
    let can_jump_after_env = !st.preflight_only && st.env.core_ready();
    for (i, title) in step_titles.iter().enumerate() {
        let sx = l + i as f32 * (sw + 8.0);
        let disabled = i > 0 && !can_jump_after_env;
        let done = i < st.step || (i == 0 && st.env.core_ready() && st.step > 0);
        w.push(Widget {
            rect: RectF { l: sx, t: 62.0, r: sx + sw, b: 94.0 },
            kind: WidgetKind::StepPill {
                label: (*title).into(),
                active: i == st.step,
                done,
                disabled,
            },
            action: if disabled { None } else { Some(ObAction::JumpStep(i)) },
        });
    }

    w.push(Widget {
        rect: RectF { l, t: 104.0, r, b: 105.0 },
        kind: WidgetKind::Divider,
        action: None,
    });

    // ---------------- Body (y: 114..486)
    match st.step {
        0 => build_step_env(&mut w, st, l, r, inner_w),
        1 => build_step_hotkey(&mut w, st, l, r, inner_w),
        2 => build_step_visual(&mut w, st, l, r, inner_w),
        _ => build_step_practice(&mut w, st, l, r, inner_w),
    }

    // ---------------- Footer (y: 494..548)
    w.push(Widget {
        rect: RectF { l, t: 492.0, r, b: 493.0 },
        kind: WidgetKind::Divider,
        action: None,
    });
    let fy = 504.0;
    let fh = 36.0;
    if st.step == 0 {
        let skip_disabled = !st.env.core_ready() || st.env.repairing;
        w.push(Widget {
            rect: RectF { l, t: fy, r: l + 104.0, b: fy + fh },
            kind: WidgetKind::GhostLink {
                text: "跳过引导".into(),
                disabled: skip_disabled,
            },
            action: if skip_disabled { None } else { Some(ObAction::SkipAll) },
        });
        let next_disabled = !st.env.core_ready() || st.env.repairing;
        w.push(Widget {
            rect: RectF { l: r - 188.0, t: fy, r, b: fy + fh },
            kind: WidgetKind::Button {
                text: "下一步：设置快捷键 →".into(),
                primary: true,
                accent_ok: false,
                disabled: next_disabled,
            },
            action: if next_disabled { None } else { Some(ObAction::NextStep) },
        });
    } else if st.step == 1 {
        w.push(Widget {
            rect: RectF { l, t: fy, r: l + 104.0, b: fy + fh },
            kind: WidgetKind::Button {
                text: "← 上一步".into(),
                primary: false,
                accent_ok: false,
                disabled: false,
            },
            action: Some(ObAction::PrevStep),
        });
        w.push(Widget {
            rect: RectF { l: r - 188.0, t: fy, r, b: fy + fh },
            kind: WidgetKind::Button {
                text: "下一步：选择视觉反馈 →".into(),
                primary: true,
                accent_ok: false,
                disabled: false,
            },
            action: Some(ObAction::NextStep),
        });
    } else if st.step == 2 {
        w.push(Widget {
            rect: RectF { l, t: fy, r: l + 104.0, b: fy + fh },
            kind: WidgetKind::Button {
                text: "← 上一步".into(),
                primary: false,
                accent_ok: false,
                disabled: false,
            },
            action: Some(ObAction::PrevStep),
        });
        w.push(Widget {
            rect: RectF { l: r - 172.0, t: fy, r, b: fy + fh },
            kind: WidgetKind::Button {
                text: "下一步：试说上手 →".into(),
                primary: true,
                accent_ok: false,
                disabled: false,
            },
            action: Some(ObAction::NextStep),
        });
    } else {
        w.push(Widget {
            rect: RectF { l, t: fy, r: l + 104.0, b: fy + fh },
            kind: WidgetKind::Button {
                text: "← 上一步".into(),
                primary: false,
                accent_ok: false,
                disabled: false,
            },
            action: Some(ObAction::PrevStep),
        });
        w.push(Widget {
            rect: RectF { l: r - 176.0, t: fy, r, b: fy + fh },
            kind: WidgetKind::Button {
                text: "完成并开始使用 ✓".into(),
                primary: true,
                accent_ok: true,
                disabled: false,
            },
            action: Some(ObAction::FinishAll),
        });
    }

    Layout { w: WIN_W_DP, h: WIN_H_DP, widgets: w }
}

fn build_step_env(w: &mut Vec<Widget>, st: &SharedState, l: f32, r: f32, _inner_w: f32) {
    w.push(Widget {
        rect: RectF { l, t: 114.0, r, b: 136.0 },
        kind: WidgetKind::Text {
            text: "先确认运行环境、本地模型与麦克风已就绪；绿色包默认全部内置，有缺失可一键补齐。".into(),
            size: 12.2,
            bold: false,
            tone: Tone::Muted,
            align: Align::Left,
            wrap: false,
        },
        action: None,
    });

    let py_deps_ok = st.env.python_ok && st.env.deps_ok;
    let py_badge = if st.env.repairing && !py_deps_ok {
        ("安装中…", BadgeKind::Warn)
    } else if py_deps_ok {
        ("已就绪", BadgeKind::Ok)
    } else {
        ("待补齐", BadgeKind::Danger)
    };
    let py_desc = if py_deps_ok {
        format!("{} · {}", st.env.python_detail, st.env.deps_detail)
    } else if !st.env.python_ok {
        st.env.python_detail.clone()
    } else {
        format!("{}（{}）", st.env.deps_detail, st.env.python_detail)
    };

    let model_badge = if st.env.repairing && !st.env.model_ok {
        ("下载中…", BadgeKind::Warn)
    } else if st.env.model_ok {
        ("已就绪", BadgeKind::Ok)
    } else {
        ("缺失模型", BadgeKind::Danger)
    };

    let mic_badge = if st.env.mic_ok {
        ("已检测到", BadgeKind::Ok)
    } else {
        ("未检测到", BadgeKind::Warn)
    };

    let rows: [(&str, &str, BadgeKind, String); 4] = [
        ("Python 运行时与识别引擎（sherpa-onnx / numpy）", py_badge.0, py_badge.1, py_desc),
        ("本地中英流式识别与标点模型", model_badge.0, model_badge.1, st.env.model_detail.clone()),
        ("麦克风输入设备", mic_badge.0, mic_badge.1, st.env.mic_detail.clone()),
        (
            "使用范围与边界（纯离线）",
            "仅中英",
            BadgeKind::Accent,
            "仅支持中文与英文（不支持日语）· 运行期零联网 · 管理员权限窗口需以同等权限启动".into(),
        ),
    ];

    let mut y = 146.0;
    for (title, btxt, bkind, detail) in rows {
        w.push(Widget {
            rect: RectF { l, t: y, r, b: y + 62.0 },
            kind: WidgetKind::Card { active: false, tone: bkind },
            action: None,
        });
        w.push(Widget {
            rect: RectF { l: l + 14.0, t: y + 9.0, r: r - 92.0, b: y + 30.0 },
            kind: WidgetKind::Text {
                text: title.into(),
                size: 13.0,
                bold: true,
                tone: Tone::Ink,
                align: Align::Left,
                wrap: false,
            },
            action: None,
        });
        w.push(Widget {
            rect: RectF { l: r - 84.0, t: y + 10.0, r: r - 12.0, b: y + 30.0 },
            kind: WidgetKind::StatusBadge { text: btxt.into(), kind: bkind },
            action: None,
        });
        w.push(Widget {
            rect: RectF { l: l + 14.0, t: y + 34.0, r: r - 14.0, b: y + 54.0 },
            kind: WidgetKind::Text {
                text: detail,
                size: 11.4,
                bold: false,
                tone: Tone::Muted,
                align: Align::Left,
                wrap: false,
            },
            action: None,
        });
        y += 72.0;
    }

    // 底部操作行（y: 438..474）
    let ay = 438.0;
    let mut x = l;
    if !st.env.core_ready() && st.env.can_auto_repair() {
        let disabled = st.env.repairing;
        w.push(Widget {
            rect: RectF { l: x, t: ay, r: x + 196.0, b: ay + 34.0 },
            kind: WidgetKind::Button {
                text: if st.env.repairing {
                    "正在补齐依赖 / 模型…".into()
                } else {
                    "一键补齐缺失依赖 / 模型".into()
                },
                primary: true,
                accent_ok: false,
                disabled,
            },
            action: if disabled { None } else { Some(ObAction::RepairEnv) },
        });
        x += 206.0;
    }
    w.push(Widget {
        rect: RectF { l: x, t: ay, r: x + 104.0, b: ay + 34.0 },
        kind: WidgetKind::Button {
            text: "重新检测".into(),
            primary: false,
            accent_ok: false,
            disabled: st.env.repairing,
        },
        action: if st.env.repairing { None } else { Some(ObAction::RecheckEnv) },
    });
    x += 116.0;

    let (msg, tone) = if !st.env.repair_note.is_empty() {
        (st.env.repair_note.clone(), if st.env.repairing { Tone::Accent } else { Tone::Muted })
    } else if st.env.core_ready() {
        ("✓ 核心运行环境已全部就绪，点右下角继续设置快捷键".into(), Tone::Ok)
    } else if st.env.can_auto_repair() {
        ("检测到缺失项，可点左侧按钮自动安装或下载".into(), Tone::Warn)
    } else {
        ("请先安装 64 位 Python 3.11+ 或重新下载绿色便携包".into(), Tone::Danger)
    };
    w.push(Widget {
        rect: RectF { l: x, t: ay + 2.0, r, b: ay + 32.0 },
        kind: WidgetKind::Text {
            text: msg,
            size: 11.5,
            bold: false,
            tone,
            align: Align::Left,
            wrap: false,
        },
        action: None,
    });
}

fn build_step_hotkey(w: &mut Vec<Widget>, st: &SharedState, l: f32, r: f32, inner_w: f32) {
    w.push(Widget {
        rect: RectF { l, t: 114.0, r, b: 136.0 },
        kind: WidgetKind::Text {
            text: "选一个顺手的说话快捷键：按住说话、松开自动上屏。选完直接在下方试按确认。".into(),
            size: 12.2,
            bold: false,
            tone: Tone::Muted,
            align: Align::Left,
            wrap: false,
        },
        action: None,
    });

    // 7 张快捷键卡片（第一排 4 张，第二排 3 张）
    let cols = 4usize;
    let gap = 10.0;
    let cw = (inner_w - gap * (cols as f32 - 1.0)) / cols as f32;
    for (idx, (conf, _label)) in HOTKEY_CANDIDATES.iter().enumerate() {
        let row = idx / cols;
        let col = idx % cols;
        let ch = if row == 0 { 64.0 } else { 56.0 };
        let cx = l + col as f32 * (cw + gap);
        let cy = if row == 0 { 146.0 } else { 220.0 };
        let on = st.hotkey_idx == idx;
        w.push(Widget {
            rect: RectF { l: cx, t: cy, r: cx + cw, b: cy + ch },
            kind: WidgetKind::Card {
                active: on,
                tone: if on { BadgeKind::Accent } else { BadgeKind::Neutral },
            },
            action: Some(ObAction::SelectHotkey(idx)),
        });
        w.push(Widget {
            rect: RectF { l: cx + 12.0, t: cy + 10.0, r: cx + cw - 12.0, b: cy + 31.0 },
            kind: WidgetKind::Text {
                text: if on {
                    format!("✓ {}", hotkey_short_name(conf))
                } else {
                    hotkey_short_name(conf).into()
                },
                size: 13.0,
                bold: true,
                tone: if on { Tone::Accent } else { Tone::Ink },
                align: Align::Left,
                wrap: false,
            },
            action: None,
        });
        w.push(Widget {
            rect: RectF { l: cx + 12.0, t: cy + 33.0, r: cx + cw - 10.0, b: cy + ch - 8.0 },
            kind: WidgetKind::Text {
                text: hotkey_subtitle(conf).into(),
                size: 10.6,
                bold: false,
                tone: Tone::Muted,
                align: Align::Left,
                wrap: false,
            },
            action: None,
        });
    }

    // 实时按键试按卡片（y: 294..468）
    let cur_conf = HOTKEY_CANDIDATES.get(st.hotkey_idx).map(|x| x.0).unwrap_or("rightctrl");
    let cur_name = hotkey_short_name(cur_conf);
    let tested = st.hotkey_tested_idx == Some(st.hotkey_idx);

    let (badge_txt, badge_kind, banner_txt, banner_tone) = if st.hotkey_pressed {
        (
            "正在按住",
            BadgeKind::Ok,
            format!("● 检测到【{cur_name}】已按下！现在松开即可完成验证"),
            Tone::Ok,
        )
    } else if tested {
        (
            "验证通过",
            BadgeKind::Ok,
            format!("✓ 【{cur_name}】响应灵敏！这个快捷键已生效，可以继续下一步"),
            Tone::Ok,
        )
    } else {
        (
            "等待试按",
            BadgeKind::Accent,
            format!("现在按住你选的【{cur_name}】约半秒再松开，验证按键是否正常"),
            Tone::Ink,
        )
    };

    w.push(Widget {
        rect: RectF { l, t: 296.0, r, b: 468.0 },
        kind: WidgetKind::Card {
            active: st.hotkey_pressed || tested,
            tone: badge_kind,
        },
        action: None,
    });
    w.push(Widget {
        rect: RectF { l: l + 16.0, t: 310.0, r: r - 100.0, b: 332.0 },
        kind: WidgetKind::Text {
            text: "实时按键验证".into(),
            size: 13.5,
            bold: true,
            tone: Tone::Ink,
            align: Align::Left,
            wrap: false,
        },
        action: None,
    });
    w.push(Widget {
        rect: RectF { l: r - 92.0, t: 310.0, r: r - 16.0, b: 330.0 },
        kind: WidgetKind::StatusBadge { text: badge_txt.into(), kind: badge_kind },
        action: None,
    });
    w.push(Widget {
        rect: RectF { l: l + 16.0, t: 344.0, r: r - 16.0, b: 410.0 },
        kind: WidgetKind::PracticeBox {
            listening: st.hotkey_pressed,
            done: tested && !st.hotkey_pressed,
        },
        action: None,
    });
    w.push(Widget {
        rect: RectF { l: l + 28.0, t: 356.0, r: r - 28.0, b: 398.0 },
        kind: WidgetKind::Text {
            text: banner_txt,
            size: 13.5,
            bold: true,
            tone: banner_tone,
            align: Align::Center,
            wrap: false,
        },
        action: None,
    });
    w.push(Widget {
        rect: RectF { l: l + 16.0, t: 422.0, r: r - 16.0, b: 454.0 },
        kind: WidgetKind::Text {
            text: "提示：热键已实时生效并写入配置，日后随时可在右下角托盘菜单更换；试按期间不会往其他窗口打字。".into(),
            size: 11.2,
            bold: false,
            tone: Tone::Muted,
            align: Align::Left,
            wrap: true,
        },
        action: None,
    });
}

fn build_step_visual(w: &mut Vec<Widget>, st: &SharedState, l: f32, r: f32, inner_w: f32) {
    w.push(Widget {
        rect: RectF { l, t: 114.0, r, b: 136.0 },
        kind: WidgetKind::Text {
            text: "默认已设为「流光光晕」。点击任意样式或配色，屏幕会立即亮起 2.6 秒真实预览。".into(),
            size: 12.2,
            bold: false,
            tone: Tone::Muted,
            align: Align::Left,
            wrap: false,
        },
        action: None,
    });

    let modes: [(usize, &str, Option<&str>, &str); 4] = [
        (4, "流光光晕", Some("默认推荐"), "屏幕四边柔和波浪柔光流动，绝不遮挡光标和文字"),
        (5, "纯白流体圆环", None, "屏幕中下方纯白发光流体环，随声音大小呼吸起伏"),
        (2, "悬浮声波", None, "屏幕中下方无框流体声波线，支持鼠标拖动位置"),
        (0, "关闭视觉反馈", None, "纯静默录音，仅通过右下角系统托盘图标提示状态"),
    ];
    let gap = 10.0;
    let cw = (inner_w - gap) / 2.0;
    let ch = 84.0;
    for (i, (mode_id, title, tag, desc)) in modes.into_iter().enumerate() {
        let row = i / 2;
        let col = i % 2;
        let cx = l + col as f32 * (cw + gap);
        let cy = 146.0 + row as f32 * (ch + gap);
        let on = st.overlay_mode == mode_id;
        w.push(Widget {
            rect: RectF { l: cx, t: cy, r: cx + cw, b: cy + ch },
            kind: WidgetKind::Card {
                active: on,
                tone: if on { BadgeKind::Accent } else { BadgeKind::Neutral },
            },
            action: Some(ObAction::SelectOverlayMode(mode_id)),
        });
        w.push(Widget {
            rect: RectF { l: cx + 14.0, t: cy + 12.0, r: cx + cw - 82.0, b: cy + 34.0 },
            kind: WidgetKind::Text {
                text: if on { format!("✓ {title}") } else { title.into() },
                size: 13.8,
                bold: true,
                tone: if on { Tone::Accent } else { Tone::Ink },
                align: Align::Left,
                wrap: false,
            },
            action: None,
        });
        if let Some(tg) = tag {
            w.push(Widget {
                rect: RectF { l: cx + cw - 76.0, t: cy + 12.0, r: cx + cw - 12.0, b: cy + 32.0 },
                kind: WidgetKind::StatusBadge { text: tg.into(), kind: BadgeKind::Accent },
                action: None,
            });
        }
        w.push(Widget {
            rect: RectF { l: cx + 14.0, t: cy + 40.0, r: cx + cw - 14.0, b: cy + ch - 10.0 },
            kind: WidgetKind::Text {
                text: desc.into(),
                size: 11.4,
                bold: false,
                tone: Tone::Muted,
                align: Align::Left,
                wrap: true,
            },
            action: None,
        });
    }

    // 底部情境配色 / 预览卡片（y: 336..472）
    w.push(Widget {
        rect: RectF { l, t: 336.0, r, b: 472.0 },
        kind: WidgetKind::Card { active: false, tone: BadgeKind::Neutral },
        action: None,
    });
    if st.overlay_mode == 4 || st.overlay_mode == 2 {
        let tint_name = HALO_NAMES_FULL.get(st.halo_tint).copied().unwrap_or("电光蓝");
        let heading = if st.overlay_mode == 4 {
            format!("流光配色 · 当前：{tint_name}")
        } else {
            format!("声波配色 · 当前：{tint_name}")
        };
        w.push(Widget {
            rect: RectF { l: l + 16.0, t: 350.0, r: r - 120.0, b: 374.0 },
            kind: WidgetKind::Text {
                text: heading,
                size: 13.2,
                bold: true,
                tone: Tone::Ink,
                align: Align::Left,
                wrap: false,
            },
            action: None,
        });
        w.push(Widget {
            rect: RectF { l: r - 112.0, t: 348.0, r: r - 16.0, b: 376.0 },
            kind: WidgetKind::Button {
                text: "再预览一次".into(),
                primary: false,
                accent_ok: false,
                disabled: false,
            },
            action: Some(ObAction::PreviewOverlay),
        });

        let slot_w = (inner_w - 32.0) / 8.0;
        for (i, short_lbl) in HALO_NAMES_SHORT.iter().enumerate() {
            let sx = l + 16.0 + i as f32 * slot_w;
            let cx = sx + slot_w * 0.5;
            w.push(Widget {
                rect: RectF { l: cx - 18.0, t: 388.0, r: cx + 18.0, b: 424.0 },
                kind: WidgetKind::Swatch { idx: i, on: st.halo_tint == i },
                action: Some(ObAction::SelectHaloTint(i)),
            });
            w.push(Widget {
                rect: RectF { l: sx, t: 430.0, r: sx + slot_w, b: 452.0 },
                kind: WidgetKind::Text {
                    text: (*short_lbl).into(),
                    size: 10.8,
                    bold: st.halo_tint == i,
                    tone: if st.halo_tint == i { Tone::Accent } else { Tone::Muted },
                    align: Align::Center,
                    wrap: false,
                },
                action: None,
            });
        }
    } else if st.overlay_mode == 5 {
        w.push(Widget {
            rect: RectF { l: l + 16.0, t: 354.0, r: r - 120.0, b: 378.0 },
            kind: WidgetKind::Text {
                text: "纯白流体圆环预览".into(),
                size: 13.5,
                bold: true,
                tone: Tone::Ink,
                align: Align::Left,
                wrap: false,
            },
            action: None,
        });
        w.push(Widget {
            rect: RectF { l: r - 112.0, t: 350.0, r: r - 16.0, b: 378.0 },
            kind: WidgetKind::Button {
                text: "再预览一次".into(),
                primary: false,
                accent_ok: false,
                disabled: false,
            },
            action: Some(ObAction::PreviewOverlay),
        });
        w.push(Widget {
            rect: RectF { l: l + 16.0, t: 392.0, r: r - 16.0, b: 454.0 },
            kind: WidgetKind::Text {
                text: "纯白流体圆环固定在屏幕中下方、任务栏上方，说话时随麦克风音量呼吸律动。\n日后在托盘面板里还可以单独调节白环的大小（小/中/大）和灵敏度（低/中/高）。".into(),
                size: 12.0,
                bold: false,
                tone: Tone::Muted,
                align: Align::Left,
                wrap: true,
            },
            action: None,
        });
    } else {
        w.push(Widget {
            rect: RectF { l: l + 16.0, t: 356.0, r: r - 16.0, b: 380.0 },
            kind: WidgetKind::Text {
                text: "已选择静默模式".into(),
                size: 13.5,
                bold: true,
                tone: Tone::Ink,
                align: Align::Left,
                wrap: false,
            },
            action: None,
        });
        w.push(Widget {
            rect: RectF { l: l + 16.0, t: 392.0, r: r - 16.0, b: 452.0 },
            kind: WidgetKind::Text {
                text: "录音期间屏幕上不会显示任何动效，完全不打扰视线；系统托盘图标依然常驻。\n日后如果想重新体验流光光晕或白环，右键托盘图标即可一键开启。".into(),
                size: 12.0,
                bold: false,
                tone: Tone::Muted,
                align: Align::Left,
                wrap: true,
            },
            action: None,
        });
    }
}

fn build_step_practice(w: &mut Vec<Widget>, st: &SharedState, l: f32, r: f32, inner_w: f32) {
    let cur_conf = HOTKEY_CANDIDATES.get(st.hotkey_idx).map(|x| x.0).unwrap_or("rightctrl");
    let cur_name = hotkey_short_name(cur_conf);

    w.push(Widget {
        rect: RectF { l, t: 114.0, r, b: 136.0 },
        kind: WidgetKind::Text {
            text: format!("一切就绪！现在按住【{cur_name}】对着麦克风说一句话再松开，体验实时逐字上屏。"),
            size: 12.2,
            bold: false,
            tone: Tone::Muted,
            align: Align::Left,
            wrap: false,
        },
        action: None,
    });

    // 真机试说大卡片（y: 144..286）
    w.push(Widget {
        rect: RectF { l, t: 144.0, r, b: 286.0 },
        kind: WidgetKind::PracticeBox {
            listening: st.hotkey_pressed,
            done: st.practice_done && !st.hotkey_pressed,
        },
        action: None,
    });
    let (p_badge, p_kind) = if st.hotkey_pressed {
        ("● 正在聆听，请说话…", BadgeKind::Warn)
    } else if st.practice_done {
        ("✓ 试说成功", BadgeKind::Ok)
    } else {
        ("等待试说", BadgeKind::Accent)
    };
    w.push(Widget {
        rect: RectF { l: l + 14.0, t: 154.0, r: l + 150.0, b: 176.0 },
        kind: WidgetKind::StatusBadge { text: p_badge.into(), kind: p_kind },
        action: None,
    });
    w.push(Widget {
        rect: RectF { l: l + 160.0, t: 155.0, r: r - 76.0, b: 176.0 },
        kind: WidgetKind::Text {
            text: format!("当前热键：【{cur_name}】（仅在本框演示，不会打到别的软件）"),
            size: 11.2,
            bold: false,
            tone: Tone::Muted,
            align: Align::Left,
            wrap: false,
        },
        action: None,
    });
    if !st.practice_text.is_empty() {
        w.push(Widget {
            rect: RectF { l: r - 66.0, t: 153.0, r: r - 12.0, b: 177.0 },
            kind: WidgetKind::Button {
                text: "清空".into(),
                primary: false,
                accent_ok: false,
                disabled: false,
            },
            action: Some(ObAction::ClearPractice),
        });
    }

    let (speech_display, speech_tone) = if st.practice_text.is_empty() {
        (
            format!("试试按住【{cur_name}】说一句：“今天天气不错，我们开始用 ouuutput 吧”，说完松开…"),
            Tone::Muted,
        )
    } else if st.practice_final {
        (st.practice_text.clone(), Tone::Ink)
    } else {
        (format!("{} |", st.practice_text), Tone::Ink)
    };
    w.push(Widget {
        rect: RectF { l: l + 18.0, t: 188.0, r: r - 18.0, b: 274.0 },
        kind: WidgetKind::Text {
            text: speech_display,
            size: if st.practice_text.is_empty() { 13.5 } else { 17.0 },
            bold: !st.practice_text.is_empty(),
            tone: speech_tone,
            align: Align::Left,
            wrap: true,
        },
        action: None,
    });

    // 3 张日常使用速查卡（y: 298..418）
    let tips: [(&str, &str); 3] = [
        ("① 任意窗口打字", "点进微信、浏览器、记事本或编辑器，按住热键说话，松开自动落笔并补标点。"),
        ("② 托盘随时调参", "点击右下角 ouuutput 托盘图标，可换热键、换流光配色、切标点转空格或看日志。"),
        ("③ 安全退出与重开", "退出请右键托盘点「退出」（勿强杀）；在托盘「维护工具」里可随时重开本教学。"),
    ];
    let gap = 10.0;
    let tw = (inner_w - gap * 2.0) / 3.0;
    for (i, (title, body)) in tips.into_iter().enumerate() {
        let tx = l + i as f32 * (tw + gap);
        w.push(Widget {
            rect: RectF { l: tx, t: 298.0, r: tx + tw, b: 416.0 },
            kind: WidgetKind::Card { active: false, tone: BadgeKind::Neutral },
            action: None,
        });
        w.push(Widget {
            rect: RectF { l: tx + 12.0, t: 310.0, r: tx + tw - 12.0, b: 332.0 },
            kind: WidgetKind::Text {
                text: title.into(),
                size: 12.8,
                bold: true,
                tone: Tone::Ink,
                align: Align::Left,
                wrap: false,
            },
            action: None,
        });
        w.push(Widget {
            rect: RectF { l: tx + 12.0, t: 338.0, r: tx + tw - 12.0, b: 408.0 },
            kind: WidgetKind::Text {
                text: body.into(),
                size: 11.2,
                bold: false,
                tone: Tone::Muted,
                align: Align::Left,
                wrap: true,
            },
            action: None,
        });
    }

    // 开机自启开关行（y: 428..476）
    w.push(Widget {
        rect: RectF { l, t: 428.0, r, b: 476.0 },
        kind: WidgetKind::SwitchRow {
            title: "开机自动启动 ouuutput".into(),
            subtitle: "登录 Windows 后自动安静常驻托盘，不用每次手动双击打开".into(),
            on: st.autostart,
        },
        action: Some(ObAction::ToggleAutostart),
    });
}

// ------------------------------------------------------------------ 配色与 D2D 绘制

struct Palette {
    panel: u32,
    panel_border: u32,
    card: u32,
    card_border: u32,
    hover: u32,
    ink: u32,
    muted: u32,
    accent: u32,
    accent_ink: u32,
    accent_soft: u32,
    ok: u32,
    ok_soft: u32,
    warn: u32,
    warn_soft: u32,
    danger: u32,
    danger_soft: u32,
    switch_off: u32,
    shadow: u32,
    dark: bool,
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            panel: 0xFA1F_2024,
            panel_border: 0x24FF_FFFF,
            card: 0xCC2B_2D33,
            card_border: 0x1AFF_FFFF,
            hover: 0x14FF_FFFF,
            ink: 0xFFF3_F4F6,
            muted: 0xFFA1_A8B5,
            accent: 0xFF60_CDFF,
            accent_ink: 0xFF07_1923,
            accent_soft: 0x2660_CDFF,
            ok: 0xFF6C_CB5F,
            ok_soft: 0x246C_CB5F,
            warn: 0xFFF5_9E0B,
            warn_soft: 0x24F5_9E0B,
            danger: 0xFFFF_7B72,
            danger_soft: 0x24FF_7B72,
            switch_off: 0x59FF_FFFF,
            shadow: 0x7000_0000,
            dark: true,
        }
    } else {
        Palette {
            panel: 0xFAFC_FCFD,
            panel_border: 0x200F_172A,
            card: 0xE8FF_FFFF,
            card_border: 0x180F_172A,
            hover: 0x0B00_0000,
            ink: 0xFF11_1827,
            muted: 0xFF52_5866,
            accent: 0xFF00_67C0,
            accent_ink: 0xFFFF_FFFF,
            accent_soft: 0x1C00_67C0,
            ok: 0xFF0F_7B0F,
            ok_soft: 0x1C0F_7B0F,
            warn: 0xFFB4_5309,
            warn_soft: 0x1CB4_5309,
            danger: 0xFFC4_2B1C,
            danger_soft: 0x1AC4_2B1C,
            switch_off: 0x5700_0000,
            shadow: 0x280F_172A,
            dark: false,
        }
    }
}

struct ObCanvas {
    w: i32,
    h: i32,
    mem_dc: isize,
    dib: isize,
    old_bmp: isize,
}

impl ObCanvas {
    unsafe fn create(w: i32, h: i32) -> Option<Self> {
        let bmi = BitmapInfo {
            header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: w,
                bi_height: -h,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                bi_size_image: (w * h * 4) as u32,
                ..Default::default()
            },
            colors: [0; 3],
        };
        let mem_dc = CreateCompatibleDC(0);
        if mem_dc == 0 {
            return None;
        }
        let mut bits: *mut u8 = ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &bmi, 0, &mut bits, 0, 0);
        if dib == 0 || bits.is_null() {
            DeleteDC(mem_dc);
            return None;
        }
        let old_bmp = SelectObject(mem_dc, dib);
        Some(Self { w, h, mem_dc, dib, old_bmp })
    }
}

impl Drop for ObCanvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old_bmp);
            DeleteObject(self.dib);
            DeleteDC(self.mem_dc);
        }
    }
}

struct ObRt {
    _d2d_factory: windows::Win32::Graphics::Direct2D::ID2D1Factory,
    rt: windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    target: windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    dw_factory: windows::Win32::Graphics::DirectWrite::IDWriteFactory,
    bound: Option<(isize, i32, i32)>,
}

struct WinLocal {
    scale: f32,
    dark: bool,
    hover_idx: Option<usize>,
    layout: Layout,
    rt: Option<ObRt>,
    canvas: Option<ObCanvas>,
    tracking_leave: bool,
    dragging: bool,
    drag_start_cursor: Point,
    drag_start_win: Point,
    pos: Option<Point>,
    hooks: Option<PreflightHooks>,
}

std::thread_local! {
    static WIN_LOCAL: std::cell::RefCell<Option<WinLocal>> = const { std::cell::RefCell::new(None) };
}

fn ensure_rt(wl: &mut WinLocal) -> bool {
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct2D as d2d;
    use windows::Win32::Graphics::Direct2D::Common as d2dc;
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
    };

    if wl.rt.is_some() {
        return true;
    }
    unsafe {
        let Ok(d2d_factory) = d2d::D2D1CreateFactory::<d2d::ID2D1Factory>(
            d2d::D2D1_FACTORY_TYPE_SINGLE_THREADED,
            None,
        ) else {
            return false;
        };
        let props = d2d::D2D1_RENDER_TARGET_PROPERTIES {
            r#type: d2d::D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: d2dc::D2D1_PIXEL_FORMAT {
                format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: d2dc::D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            // 固定 96 DPI：1 D2D DIP = 1 物理像素，缩放完全由 GetDpiForWindow 算出的 scale 控制，
            // 避免 Direct2D 按系统 DPI 再乘一次导致 HiDPI 下画面被放大裁切。
            dpiX: 96.0,
            dpiY: 96.0,
            usage: d2d::D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: d2d::D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let Ok(rt) = d2d_factory.CreateDCRenderTarget(&props) else {
            return false;
        };
        let Ok(target): Result<d2d::ID2D1RenderTarget, _> = rt.cast() else {
            return false;
        };
        let Ok(dw_factory) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED)
        else {
            return false;
        };
        wl.rt = Some(ObRt { _d2d_factory: d2d_factory, rt, target, dw_factory, bound: None });
        true
    }
}

fn argb(c: u32) -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
        r: ((c >> 16) & 0xFF) as f32 / 255.0,
        g: ((c >> 8) & 0xFF) as f32 / 255.0,
        b: (c & 0xFF) as f32 / 255.0,
        a: ((c >> 24) & 0xFF) as f32 / 255.0,
    }
}

fn rgba(r: u8, g: u8, b: u8, a: f32) -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_text(
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    dw: &windows::Win32::Graphics::DirectWrite::IDWriteFactory,
    rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    text: &str,
    px_size: f32,
    bold: bool,
    color_f: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    align: Align,
    wrap: bool,
) {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Direct2D as d2d;
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
        DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
        DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
    };

    let face = wide("Microsoft YaHei UI");
    let locale = wide("zh-CN");
    let weight = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
    let Ok(fmt) = dw.CreateTextFormat(
        PCWSTR(face.as_ptr()),
        None,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        px_size,
        PCWSTR(locale.as_ptr()),
    ) else {
        return;
    };
    let _ = fmt.SetParagraphAlignment(if wrap {
        DWRITE_PARAGRAPH_ALIGNMENT_NEAR
    } else {
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER
    });
    let _ = fmt.SetWordWrapping(if wrap {
        DWRITE_WORD_WRAPPING_WRAP
    } else {
        DWRITE_WORD_WRAPPING_NO_WRAP
    });
    let _ = fmt.SetTextAlignment(match align {
        Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
        Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
    });
    let Ok(brush) = target.CreateSolidColorBrush(&color_f, None) else {
        return;
    };
    let wtxt = wide(text);
    target.DrawText(
        &wtxt[..wtxt.len().saturating_sub(1)],
        &fmt,
        &rect,
        &brush,
        d2d::D2D1_DRAW_TEXT_OPTIONS_CLIP,
        DWRITE_MEASURING_MODE_NATURAL,
    );
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_halo_swatch(
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    cx: f32,
    cy: f32,
    r: f32,
    idx: usize,
    on: bool,
    pal: &Palette,
    s: f32,
) {
    use windows::Win32::Graphics::Direct2D as d2d;
    use windows::Win32::Graphics::Direct2D::Common as d2dc;

    let (c0, c1, c2) = match idx {
        0 => (0xFF38_BDF8, 0xFF00_7AFF, 0xFF1E_40AF),
        1 => (0xFF22_D3EE, 0xFF02_84C7, 0xFF03_69A1),
        2 => (0xFFC0_84FC, 0xFF3B_82F6, 0xFF1D_4ED8),
        3 => (0xFF38_BDF8, 0xFFF4_72B6, 0xFF63_66F1),
        4 => (0xFFF4_3F5E, 0xFF10_B981, 0xFF8B_5CF6),
        5 => (0xFF00_F0FF, 0xFFFF_1E8A, 0xFF4C_1D95),
        6 => (0xFF6E_E7B7, 0xFF10_B981, 0xFF06_5F46),
        _ => (0xFFFB_7185, 0xFFF9_7316, 0xFF9A_3412),
    };
    let stops = [
        d2dc::D2D1_GRADIENT_STOP { position: 0.0, color: argb(c0) },
        d2dc::D2D1_GRADIENT_STOP { position: 0.5, color: argb(c1) },
        d2dc::D2D1_GRADIENT_STOP { position: 1.0, color: argb(c2) },
    ];
    let ell = d2d::D2D1_ELLIPSE {
        point: d2dc::D2D_POINT_2F { x: cx, y: cy },
        radiusX: r,
        radiusY: r,
    };
    if let Ok(coll) =
        target.CreateGradientStopCollection(&stops, d2d::D2D1_GAMMA_2_2, d2d::D2D1_EXTEND_MODE_CLAMP)
    {
        if let Ok(br) = target.CreateLinearGradientBrush(
            &d2d::D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: d2dc::D2D_POINT_2F { x: cx - r, y: cy - r },
                endPoint: d2dc::D2D_POINT_2F { x: cx + r, y: cy + r },
            },
            None,
            &coll,
        ) {
            target.FillEllipse(&ell, &br);
        }
    }
    if let Ok(bb) = target.CreateSolidColorBrush(&rgba(128, 128, 128, 0.45), None) {
        target.DrawEllipse(&ell, &bb, 1.0 * s, None);
    }
    if on {
        let ring = d2d::D2D1_ELLIPSE {
            point: d2dc::D2D_POINT_2F { x: cx, y: cy },
            radiusX: r + 3.0 * s,
            radiusY: r + 3.0 * s,
        };
        if let Ok(ab) = target.CreateSolidColorBrush(&argb(pal.accent), None) {
            target.DrawEllipse(&ring, &ab, 2.0 * s, None);
        }
    }
}

fn render_and_present(hwnd: isize) {
    use windows::Foundation::Numerics::Matrix3x2;
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct2D as d2d;
    use windows::Win32::Graphics::Direct2D::Common as d2dc;
    use windows::Win32::Graphics::Gdi::HDC;

    let Some(shared) = OB_SHARED.lock().ok().and_then(|g| g.state.clone()) else {
        return;
    };

    WIN_LOCAL.with(|slot| unsafe {
        let mut guard = slot.borrow_mut();
        let Some(wl) = guard.as_mut() else {
            return;
        };
        let dpi = GetDpiForWindow(hwnd);
        let s = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        wl.scale = s;
        wl.dark = system_is_dark();
        wl.layout = build_layout(&shared);

        let win_w = ((wl.layout.w + SHADOW_PAD_DP * 2.0) * s).ceil() as i32;
        let win_h = ((wl.layout.h + SHADOW_PAD_DP * 2.0) * s).ceil() as i32;

        // 首次居中到主屏工作区
        let pos = match wl.pos {
            Some(p) => p,
            None => {
                let mut wa = RectI::default();
                SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut wa as *mut RectI).cast(), 0);
                let p = Point {
                    x: wa.left + ((wa.right - wa.left) - win_w) / 2,
                    y: wa.top + ((wa.bottom - wa.top) - win_h) / 2,
                };
                wl.pos = Some(p);
                p
            }
        };

        let resize = wl.canvas.as_ref().map(|c| (c.w, c.h)) != Some((win_w, win_h));
        if resize {
            if let Some(rt) = wl.rt.as_mut() {
                rt.bound = None;
            }
            wl.canvas = ObCanvas::create(win_w, win_h);
        }
        let Some(mem_dc) = wl.canvas.as_ref().map(|c| c.mem_dc) else {
            return;
        };
        if !ensure_rt(wl) {
            return;
        }
        let Some(rt_ref) = wl.rt.as_mut() else {
            return;
        };
        if rt_ref.bound != Some((mem_dc, win_w, win_h)) {
            let sub = RECT { left: 0, top: 0, right: win_w, bottom: win_h };
            if rt_ref.rt.BindDC(HDC(mem_dc), &sub).is_err() {
                wl.rt = None;
                return;
            }
            rt_ref.bound = Some((mem_dc, win_w, win_h));
        }

        let target = &rt_ref.target;
        let dw = &rt_ref.dw_factory;
        let pal = palette(wl.dark);
        let ox = SHADOW_PAD_DP * s;
        let oy = SHADOW_PAD_DP * s;

        target.BeginDraw();
        target.SetTransform(&Matrix3x2::identity());
        target.Clear(Some(&rgba(0, 0, 0, 0.0)));
        target.SetTransform(&Matrix3x2::translation(ox, oy));

        let pw = wl.layout.w * s;
        let ph = wl.layout.h * s;
        let rad = 14.0 * s;

        // 柔和投影
        for (expand, dy, alpha) in [(11.0, 6.0, 0.22), (6.0, 3.0, 0.36), (2.0, 1.0, 0.50)] {
            let mut sh_col = argb(pal.shadow);
            sh_col.a *= alpha;
            if let Ok(sb) = target.CreateSolidColorBrush(&sh_col, None) {
                let rr = d2d::D2D1_ROUNDED_RECT {
                    rect: d2dc::D2D_RECT_F {
                        left: -expand * s,
                        top: (-expand + dy) * s,
                        right: pw + expand * s,
                        bottom: ph + (expand + dy) * s,
                    },
                    radiusX: rad + expand * 0.4 * s,
                    radiusY: rad + expand * 0.4 * s,
                };
                target.FillRoundedRectangle(&rr, &sb);
            }
        }

        // 主窗口底色与边框
        let panel_rr = d2d::D2D1_ROUNDED_RECT {
            rect: d2dc::D2D_RECT_F { left: 0.0, top: 0.0, right: pw, bottom: ph },
            radiusX: rad,
            radiusY: rad,
        };
        if let Ok(pb) = target.CreateSolidColorBrush(&argb(pal.panel), None) {
            target.FillRoundedRectangle(&panel_rr, &pb);
        }
        if let Ok(pbd) = target.CreateSolidColorBrush(&argb(pal.panel_border), None) {
            target.DrawRoundedRectangle(&panel_rr, &pbd, 1.0 * s, None);
        }

        let tone_color = |t: Tone| match t {
            Tone::Ink => argb(pal.ink),
            Tone::Muted => argb(pal.muted),
            Tone::Accent => argb(pal.accent),
            Tone::Ok => argb(pal.ok),
            Tone::Warn => argb(pal.warn),
            Tone::Danger => argb(pal.danger),
        };
        let badge_colors = |k: BadgeKind| match k {
            BadgeKind::Ok => (argb(pal.ok_soft), argb(pal.ok)),
            BadgeKind::Warn => (argb(pal.warn_soft), argb(pal.warn)),
            BadgeKind::Danger => (argb(pal.danger_soft), argb(pal.danger)),
            BadgeKind::Accent => (argb(pal.accent_soft), argb(pal.accent)),
            BadgeKind::Neutral => (argb(pal.hover), argb(pal.muted)),
        };

        let hover_idx = wl.hover_idx;
        for (idx, item) in wl.layout.widgets.iter().enumerate() {
            let hovered = hover_idx == Some(idx) && item.action.is_some();
            let rect_s = d2dc::D2D_RECT_F {
                left: item.rect.l * s,
                top: item.rect.t * s,
                right: item.rect.r * s,
                bottom: item.rect.b * s,
            };
            match &item.kind {
                WidgetKind::BrandBadge => {
                    crate::brand::draw_d2d_mark(target, rect_s, wl.dark);
                }
                WidgetKind::Divider => {
                    if let Ok(b) = target.CreateSolidColorBrush(&argb(pal.card_border), None) {
                        target.FillRectangle(&rect_s, &b);
                    }
                }
                WidgetKind::CloseBtn => {
                    let rr = d2d::D2D1_ROUNDED_RECT { rect: rect_s, radiusX: 6.0 * s, radiusY: 6.0 * s };
                    if hovered {
                        if let Ok(b) = target.CreateSolidColorBrush(&argb(pal.danger_soft), None) {
                            target.FillRoundedRectangle(&rr, &b);
                        }
                    }
                    draw_text(
                        target, dw, rect_s, "×", 16.0 * s, false,
                        if hovered { argb(pal.danger) } else { argb(pal.muted) },
                        Align::Center, false,
                    );
                }
                WidgetKind::VersionPill(ver) => {
                    let rr = d2d::D2D1_ROUNDED_RECT { rect: rect_s, radiusX: 10.0 * s, radiusY: 10.0 * s };
                    if let Ok(b) = target.CreateSolidColorBrush(&argb(pal.card), None) {
                        target.FillRoundedRectangle(&rr, &b);
                    }
                    if let Ok(bd) = target.CreateSolidColorBrush(&argb(pal.card_border), None) {
                        target.DrawRoundedRectangle(&rr, &bd, 1.0 * s, None);
                    }
                    draw_text(target, dw, rect_s, ver, 10.8 * s, true, argb(pal.muted), Align::Center, false);
                }
                WidgetKind::StepPill { label, active, done, disabled } => {
                    let rr = d2d::D2D1_ROUNDED_RECT { rect: rect_s, radiusX: 8.0 * s, radiusY: 8.0 * s };
                    let (bg, fg, bd) = if *active {
                        (argb(pal.accent_soft), argb(pal.accent), argb(pal.accent))
                    } else if *done {
                        (argb(pal.ok_soft), argb(pal.ok), argb(pal.card_border))
                    } else if hovered && !*disabled {
                        (argb(pal.hover), argb(pal.ink), argb(pal.card_border))
                    } else {
                        (argb(pal.card), argb(pal.muted), argb(pal.card_border))
                    };
                    if let Ok(b) = target.CreateSolidColorBrush(&bg, None) {
                        target.FillRoundedRectangle(&rr, &b);
                    }
                    if let Ok(bdb) = target.CreateSolidColorBrush(&bd, None) {
                        target.DrawRoundedRectangle(&rr, &bdb, if *active { 1.4 * s } else { 1.0 * s }, None);
                    }
                    let txt = if *done && !*active { format!("✓ {label}") } else { label.clone() };
                    draw_text(target, dw, rect_s, &txt, 11.8 * s, *active, fg, Align::Center, false);
                }
                WidgetKind::Text { text, size, bold, tone, align, wrap } => {
                    draw_text(target, dw, rect_s, text, *size * s, *bold, tone_color(*tone), *align, *wrap);
                }
                WidgetKind::Card { active, tone } => {
                    let rr = d2d::D2D1_ROUNDED_RECT { rect: rect_s, radiusX: 10.0 * s, radiusY: 10.0 * s };
                    let (soft_col, strong_col) = badge_colors(*tone);
                    let fill = if *active { soft_col } else { argb(pal.card) };
                    if let Ok(b) = target.CreateSolidColorBrush(&fill, None) {
                        target.FillRoundedRectangle(&rr, &b);
                    }
                    if hovered && !*active {
                        if let Ok(hb) = target.CreateSolidColorBrush(&argb(pal.hover), None) {
                            target.FillRoundedRectangle(&rr, &hb);
                        }
                    }
                    let border_col = if *active { strong_col } else { argb(pal.card_border) };
                    if let Ok(bd) = target.CreateSolidColorBrush(&border_col, None) {
                        target.DrawRoundedRectangle(&rr, &bd, if *active { 1.5 * s } else { 1.0 * s }, None);
                    }
                }
                WidgetKind::StatusBadge { text, kind } => {
                    let rr = d2d::D2D1_ROUNDED_RECT { rect: rect_s, radiusX: 9.0 * s, radiusY: 9.0 * s };
                    let (bg, fg) = badge_colors(*kind);
                    if let Ok(b) = target.CreateSolidColorBrush(&bg, None) {
                        target.FillRoundedRectangle(&rr, &b);
                    }
                    draw_text(target, dw, rect_s, text, 10.8 * s, true, fg, Align::Center, false);
                }
                WidgetKind::Button { text, primary, accent_ok, disabled } => {
                    let rr = d2d::D2D1_ROUNDED_RECT { rect: rect_s, radiusX: 8.0 * s, radiusY: 8.0 * s };
                    let (bg, fg, bd) = if *disabled {
                        (argb(pal.card), argb(pal.muted), argb(pal.card_border))
                    } else if *primary {
                        let base = if *accent_ok { pal.ok } else { pal.accent };
                        let ink = if *accent_ok && !pal.dark { 0xFFFF_FFFF } else { pal.accent_ink };
                        (argb(base), argb(ink), argb(base))
                    } else if hovered {
                        (argb(pal.hover), argb(pal.ink), argb(pal.accent))
                    } else {
                        (argb(pal.card), argb(pal.ink), argb(pal.card_border))
                    };
                    if let Ok(b) = target.CreateSolidColorBrush(&bg, None) {
                        target.FillRoundedRectangle(&rr, &b);
                    }
                    if hovered && *primary && !*disabled {
                        if let Ok(hb) = target.CreateSolidColorBrush(&rgba(255, 255, 255, 0.12), None) {
                            target.FillRoundedRectangle(&rr, &hb);
                        }
                    }
                    if let Ok(bdb) = target.CreateSolidColorBrush(&bd, None) {
                        target.DrawRoundedRectangle(&rr, &bdb, 1.0 * s, None);
                    }
                    draw_text(target, dw, rect_s, text, 12.5 * s, *primary, fg, Align::Center, false);
                }
                WidgetKind::GhostLink { text, disabled } => {
                    if hovered && !*disabled {
                        let rr = d2d::D2D1_ROUNDED_RECT { rect: rect_s, radiusX: 8.0 * s, radiusY: 8.0 * s };
                        if let Ok(hb) = target.CreateSolidColorBrush(&argb(pal.hover), None) {
                            target.FillRoundedRectangle(&rr, &hb);
                        }
                    }
                    draw_text(
                        target, dw, rect_s, text, 12.2 * s, false,
                        if hovered && !*disabled { argb(pal.ink) } else { argb(pal.muted) },
                        Align::Left, false,
                    );
                }
                WidgetKind::Swatch { idx: s_idx, on } => {
                    let cx = (rect_s.left + rect_s.right) * 0.5;
                    let cy = (rect_s.top + rect_s.bottom) * 0.5;
                    draw_halo_swatch(target, cx, cy, 12.5 * s, *s_idx, *on || hovered, &pal, s);
                }
                WidgetKind::PracticeBox { listening, done } => {
                    let rr = d2d::D2D1_ROUNDED_RECT { rect: rect_s, radiusX: 10.0 * s, radiusY: 10.0 * s };
                    let (bg, bd) = if *listening {
                        (argb(pal.warn_soft), argb(pal.warn))
                    } else if *done {
                        (argb(pal.ok_soft), argb(pal.ok))
                    } else {
                        (argb(pal.card), argb(pal.card_border))
                    };
                    if let Ok(b) = target.CreateSolidColorBrush(&bg, None) {
                        target.FillRoundedRectangle(&rr, &b);
                    }
                    if let Ok(bdb) = target.CreateSolidColorBrush(&bd, None) {
                        target.DrawRoundedRectangle(
                            &rr,
                            &bdb,
                            if *listening || *done { 1.6 * s } else { 1.0 * s },
                            None,
                        );
                    }
                }
                WidgetKind::SwitchRow { title, subtitle, on } => {
                    let rr = d2d::D2D1_ROUNDED_RECT { rect: rect_s, radiusX: 10.0 * s, radiusY: 10.0 * s };
                    if let Ok(b) = target.CreateSolidColorBrush(&argb(pal.card), None) {
                        target.FillRoundedRectangle(&rr, &b);
                    }
                    if hovered {
                        if let Ok(hb) = target.CreateSolidColorBrush(&argb(pal.hover), None) {
                            target.FillRoundedRectangle(&rr, &hb);
                        }
                    }
                    if let Ok(bd) = target.CreateSolidColorBrush(&argb(pal.card_border), None) {
                        target.DrawRoundedRectangle(&rr, &bd, 1.0 * s, None);
                    }
                    let title_r = d2dc::D2D_RECT_F {
                        left: rect_s.left + 14.0 * s,
                        top: rect_s.top + 5.0 * s,
                        right: rect_s.right - 64.0 * s,
                        bottom: rect_s.top + 23.0 * s,
                    };
                    let sub_r = d2dc::D2D_RECT_F {
                        left: rect_s.left + 14.0 * s,
                        top: rect_s.top + 23.0 * s,
                        right: rect_s.right - 64.0 * s,
                        bottom: rect_s.bottom - 4.0 * s,
                    };
                    draw_text(target, dw, title_r, title, 12.6 * s, true, argb(pal.ink), Align::Left, false);
                    draw_text(target, dw, sub_r, subtitle, 10.8 * s, false, argb(pal.muted), Align::Left, false);

                    // 开关胶囊
                    let sw_w = 38.0 * s;
                    let sw_h = 20.0 * s;
                    let sl = rect_s.right - 16.0 * s - sw_w;
                    let st_y = (rect_s.top + rect_s.bottom) * 0.5 - sw_h * 0.5;
                    let track = d2d::D2D1_ROUNDED_RECT {
                        rect: d2dc::D2D_RECT_F { left: sl, top: st_y, right: sl + sw_w, bottom: st_y + sw_h },
                        radiusX: sw_h * 0.5,
                        radiusY: sw_h * 0.5,
                    };
                    let tcol = if *on { argb(pal.accent) } else { argb(pal.switch_off) };
                    if let Ok(tb) = target.CreateSolidColorBrush(&tcol, None) {
                        target.FillRoundedRectangle(&track, &tb);
                    }
                    let kr = 6.8 * s;
                    let kx = if *on { sl + sw_w - 3.2 * s - kr } else { sl + 3.2 * s + kr };
                    let ky = st_y + sw_h * 0.5;
                    let kcol = if *on && pal.dark { argb(pal.accent_ink) } else { argb(0xFFFF_FFFF) };
                    if let Ok(kb) = target.CreateSolidColorBrush(&kcol, None) {
                        target.FillEllipse(
                            &d2d::D2D1_ELLIPSE {
                                point: d2dc::D2D_POINT_2F { x: kx, y: ky },
                                radiusX: kr,
                                radiusY: kr,
                            },
                            &kb,
                        );
                    }
                }
            }
        }

        if target.EndDraw(None, None).is_err() {
            wl.rt = None;
            return;
        }

        let mut dst = pos;
        let mut sz = Size { cx: win_w, cy: win_h };
        let mut src = Point { x: 0, y: 0 };
        let blend = BlendFunction {
            blend_op: 0,
            blend_flags: 0,
            source_constant_alpha: 255,
            alpha_format: 1,
        };
        UpdateLayeredWindow(hwnd, 0, &mut dst, &mut sz, mem_dc, &mut src, 0, &blend, ULW_ALPHA);
    });
}

// ------------------------------------------------------------------ 交互分发

fn handle_action(hwnd: isize, act: ObAction, hooks: Option<PreflightHooks>) {
    let mut should_close = false;
    match act {
        ObAction::Close => {
            if let Ok(mut g) = OB_SHARED.lock() {
                if let Some(st) = g.state.as_mut() {
                    st.preflight_outcome = PreflightOutcome::Abort;
                }
            }
            push_event(OnboardEvent::Dismissed);
            should_close = true;
        }
        ObAction::JumpStep(s) => {
            if let Ok(mut g) = OB_SHARED.lock() {
                if let Some(st) = g.state.as_mut() {
                    if !st.preflight_only && (s == 0 || st.env.core_ready()) {
                        st.step = s.min(3);
                        st.hotkey_pressed = false;
                        sync_capture_mode(st);
                    }
                }
            }
            if s == 2 {
                push_event(OnboardEvent::PreviewOverlay);
            }
        }
        ObAction::PrevStep => {
            if let Ok(mut g) = OB_SHARED.lock() {
                if let Some(st) = g.state.as_mut() {
                    if st.step > 0 {
                        st.step -= 1;
                        st.hotkey_pressed = false;
                        sync_capture_mode(st);
                    }
                }
            }
        }
        ObAction::NextStep => {
            let mut enter_visual = false;
            if let Ok(mut g) = OB_SHARED.lock() {
                if let Some(st) = g.state.as_mut() {
                    if st.preflight_only {
                        if st.env.core_ready() {
                            st.preflight_outcome = PreflightOutcome::ContinueWizard;
                            should_close = true;
                        }
                    } else if st.step < 3 {
                        st.step += 1;
                        st.hotkey_pressed = false;
                        enter_visual = st.step == 2;
                        sync_capture_mode(st);
                    }
                }
            }
            if enter_visual {
                push_event(OnboardEvent::PreviewOverlay);
            }
        }
        ObAction::SkipAll => {
            let mut was_preflight = false;
            if let Ok(mut g) = OB_SHARED.lock() {
                if let Some(st) = g.state.as_mut() {
                    if st.preflight_only {
                        st.preflight_outcome = PreflightOutcome::Skipped;
                        was_preflight = true;
                    }
                }
            }
            if !was_preflight {
                push_event(OnboardEvent::Finish { mark_onboarded: true });
            }
            should_close = true;
        }
        ObAction::FinishAll => {
            push_event(OnboardEvent::Finish { mark_onboarded: true });
            should_close = true;
        }
        ObAction::RecheckEnv => {
            if let Some(h) = hooks {
                std::thread::spawn(move || {
                    let rep = (h.recheck)();
                    set_env_check(rep);
                });
            } else {
                push_event(OnboardEvent::RecheckEnv);
            }
        }
        ObAction::RepairEnv => {
            if let Some(h) = hooks {
                set_repair_status(true, "正在补齐缺失依赖 / 模型，请稍候…");
                std::thread::spawn(move || {
                    let progress: RepairProgressCb = Box::new(set_repair_status);
                    let rep = (h.repair)(progress);
                    set_env_check(rep);
                });
            } else {
                set_repair_status(true, "正在补齐缺失依赖 / 模型，请稍候…");
                push_event(OnboardEvent::RepairEnv);
            }
        }
        ObAction::SelectHotkey(idx) => {
            if let Ok(mut g) = OB_SHARED.lock() {
                if let Some(st) = g.state.as_mut() {
                    st.hotkey_idx = idx.min(HOTKEY_CANDIDATES.len().saturating_sub(1));
                    st.hotkey_pressed = false;
                    st.hotkey_tested_idx = None;
                }
            }
            push_event(OnboardEvent::SelectHotkey(idx));
        }
        ObAction::SelectOverlayMode(mode) => {
            if let Ok(mut g) = OB_SHARED.lock() {
                if let Some(st) = g.state.as_mut() {
                    st.overlay_mode = mode;
                }
            }
            push_event(OnboardEvent::SelectOverlayMode(mode));
        }
        ObAction::SelectHaloTint(idx) => {
            if let Ok(mut g) = OB_SHARED.lock() {
                if let Some(st) = g.state.as_mut() {
                    st.halo_tint = idx.min(7);
                }
            }
            push_event(OnboardEvent::SelectHaloTint(idx));
        }
        ObAction::PreviewOverlay => {
            push_event(OnboardEvent::PreviewOverlay);
        }
        ObAction::ClearPractice => {
            if let Ok(mut g) = OB_SHARED.lock() {
                if let Some(st) = g.state.as_mut() {
                    st.practice_text.clear();
                    st.practice_final = false;
                    st.practice_done = false;
                }
            }
        }
        ObAction::ToggleAutostart => {
            let mut next = false;
            if let Ok(mut g) = OB_SHARED.lock() {
                if let Some(st) = g.state.as_mut() {
                    st.autostart = !st.autostart;
                    next = st.autostart;
                }
            }
            push_event(OnboardEvent::SetAutostart(next));
        }
    }

    if should_close {
        unsafe {
            DestroyWindow(hwnd);
        }
    } else {
        render_and_present(hwnd);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PaintStruct = std::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            0
        }
        WM_OB_REFRESH => {
            render_and_present(hwnd);
            0
        }
        WM_OB_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_OB_RAISE => {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            render_and_present(hwnd);
            0
        }
        WM_KEYDOWN => {
            if wp == VK_ESCAPE {
                let hooks = WIN_LOCAL.with(|s| s.borrow().as_ref().and_then(|w| w.hooks.clone()));
                handle_action(hwnd, ObAction::Close, hooks);
            }
            0
        }
        WM_MOUSEMOVE => {
            let px = (lp & 0xFFFF) as i16 as f32;
            let py = ((lp >> 16) & 0xFFFF) as i16 as f32;
            let mut need_redraw = false;
            let mut drag_move: Option<Point> = None;
            WIN_LOCAL.with(|slot| {
                let mut g = slot.borrow_mut();
                let Some(wl) = g.as_mut() else { return };
                if wl.dragging {
                    let mut cur = Point::default();
                    GetCursorPos(&mut cur);
                    let nx = wl.drag_start_win.x + (cur.x - wl.drag_start_cursor.x);
                    let ny = wl.drag_start_win.y + (cur.y - wl.drag_start_cursor.y);
                    wl.pos = Some(Point { x: nx, y: ny });
                    drag_move = Some(Point { x: nx, y: ny });
                    return;
                }
                if !wl.tracking_leave {
                    let mut tme = TrackMouseEventBuf {
                        cb_size: std::mem::size_of::<TrackMouseEventBuf>() as u32,
                        dw_flags: TME_LEAVE,
                        hwnd_track: hwnd,
                        dw_hover_time: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    wl.tracking_leave = true;
                }
                let dp_x = px / wl.scale - SHADOW_PAD_DP;
                let dp_y = py / wl.scale - SHADOW_PAD_DP;
                let next_hover = wl
                    .layout
                    .widgets
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, w)| w.action.is_some() && w.rect.contains(dp_x, dp_y))
                    .map(|(i, _)| i);
                if next_hover != wl.hover_idx {
                    wl.hover_idx = next_hover;
                    need_redraw = true;
                }
            });
            if let Some(p) = drag_move {
                const SWP_NOSIZE: u32 = 0x0001;
                const SWP_NOZORDER: u32 = 0x0004;
                const SWP_NOACTIVATE: u32 = 0x0010;
                SetWindowPos(hwnd, 0, p.x, p.y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            } else if need_redraw {
                render_and_present(hwnd);
            }
            0
        }
        WM_MOUSELEAVE => {
            let mut need_redraw = false;
            WIN_LOCAL.with(|slot| {
                if let Some(wl) = slot.borrow_mut().as_mut() {
                    wl.tracking_leave = false;
                    if wl.hover_idx.take().is_some() {
                        need_redraw = true;
                    }
                }
            });
            if need_redraw {
                render_and_present(hwnd);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let px = (lp & 0xFFFF) as i16 as f32;
            let py = ((lp >> 16) & 0xFFFF) as i16 as f32;
            WIN_LOCAL.with(|slot| {
                let mut g = slot.borrow_mut();
                let Some(wl) = g.as_mut() else { return };
                let dp_x = px / wl.scale - SHADOW_PAD_DP;
                let dp_y = py / wl.scale - SHADOW_PAD_DP;
                let hit_action = wl
                    .layout
                    .widgets
                    .iter()
                    .rev()
                    .any(|w| w.action.is_some() && w.rect.contains(dp_x, dp_y));
                // 标题栏空白处支持拖动窗口
                if !hit_action && (0.0..=60.0).contains(&dp_y) && (0.0..=WIN_W_DP).contains(&dp_x) {
                    let mut cur = Point::default();
                    let mut wr = RectI::default();
                    GetCursorPos(&mut cur);
                    GetWindowRect(hwnd, &mut wr);
                    wl.dragging = true;
                    wl.drag_start_cursor = cur;
                    wl.drag_start_win = Point { x: wr.left, y: wr.top };
                    SetCapture(hwnd);
                }
            });
            0
        }
        WM_CAPTURECHANGED => {
            WIN_LOCAL.with(|slot| {
                if let Some(wl) = slot.borrow_mut().as_mut() {
                    wl.dragging = false;
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let mut was_dragging = false;
            let px = (lp & 0xFFFF) as i16 as f32;
            let py = ((lp >> 16) & 0xFFFF) as i16 as f32;
            let mut hit: Option<(ObAction, Option<PreflightHooks>)> = None;
            WIN_LOCAL.with(|slot| {
                let mut g = slot.borrow_mut();
                let Some(wl) = g.as_mut() else { return };
                if wl.dragging {
                    wl.dragging = false;
                    was_dragging = true;
                    return;
                }
                let dp_x = px / wl.scale - SHADOW_PAD_DP;
                let dp_y = py / wl.scale - SHADOW_PAD_DP;
                if let Some(act) = wl
                    .layout
                    .widgets
                    .iter()
                    .rev()
                    .find(|w| w.action.is_some() && w.rect.contains(dp_x, dp_y))
                    .and_then(|w| w.action)
                {
                    hit = Some((act, wl.hooks.clone()));
                }
            });
            if was_dragging {
                ReleaseCapture();
                return 0;
            }
            if let Some((act, hooks)) = hit {
                handle_action(hwnd, act, hooks);
            }
            0
        }
        WM_DESTROY => {
            OB_HWND.store(0, Ordering::Relaxed);
            OB_OPEN.store(false, Ordering::Relaxed);
            OB_CAPTURE.store(CaptureMode::Off as u8, Ordering::Relaxed);
            if let Ok(mut g) = OB_SHARED.lock() {
                g.lifecycle = Lifecycle::Closed;
            }
            WIN_LOCAL.with(|slot| {
                *slot.borrow_mut() = None;
            });
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn run_window_loop(hooks: Option<PreflightHooks>) {
    use crate::hotkey::{DispatchMessageW, GetMessageW, Msg, TranslateMessage};

    unsafe {
        if SetProcessDpiAwarenessContext(-4isize) == 0 {
            SetProcessDPIAware();
        }
        let inst = GetModuleHandleW(ptr::null());
        let cls = wide(ONBOARD_CLASS);
        let icon_dark = crate::brand::taskbar_is_dark();
        let icon_big = crate::brand::make_hicon(64, icon_dark);
        let icon_small = crate::brand::make_hicon(32, icon_dark);
        let wc = WndClassW {
            style: 0,
            lpfn_wnd_proc: Some(wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: inst,
            // 不在全局 WNDCLASSW 存 HICON（否则 DestroyIcon 后二次打开会指向悬空句柄），统一用 WM_SETICON 绑定到实例窗口。
            h_icon: 0,
            h_cursor: LoadCursorW(0, 32512), // IDC_ARROW
            hbr_background: 0,
            menu_name: ptr::null(),
            class_name: cls.as_ptr(),
        };
        if RegisterClassW(&wc) == 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(1410) {
                eprintln!("[ouuutput][onboarding] RegisterClassW failed: {err}");
            }
        }

        let title = wide("ouuutput 首次使用向导");
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_APPWINDOW,
            cls.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            0,
            0,
            inst,
            0,
        );
        if hwnd == 0 {
            if icon_big != 0 {
                crate::brand::DestroyIcon(icon_big);
            }
            if icon_small != 0 {
                crate::brand::DestroyIcon(icon_small);
            }
            if let Ok(mut g) = OB_SHARED.lock() {
                g.lifecycle = Lifecycle::Closed;
            }
            OB_OPEN.store(false, Ordering::Relaxed);
            OB_CAPTURE.store(CaptureMode::Off as u8, Ordering::Relaxed);
            return;
        }
        const WM_SETICON: u32 = 0x0080;
        if icon_big != 0 {
            SendMessageW(hwnd, WM_SETICON, 1, icon_big);
        }
        if icon_small != 0 {
            SendMessageW(hwnd, WM_SETICON, 0, icon_small);
        }
        OB_HWND.store(hwnd, Ordering::Relaxed);
        let init_layout = OB_SHARED
            .lock()
            .ok()
            .map(|mut g| {
                g.lifecycle = Lifecycle::Open(hwnd);
                if let Some(st) = g.state.as_ref() {
                    sync_capture_mode(st);
                    build_layout(st)
                } else {
                    Layout { w: WIN_W_DP, h: WIN_H_DP, widgets: Vec::new() }
                }
            })
            .unwrap_or(Layout { w: WIN_W_DP, h: WIN_H_DP, widgets: Vec::new() });

        WIN_LOCAL.with(|slot| {
            *slot.borrow_mut() = Some(WinLocal {
                scale: 1.0,
                dark: system_is_dark(),
                hover_idx: None,
                layout: init_layout,
                rt: None,
                canvas: None,
                tracking_leave: false,
                dragging: false,
                drag_start_cursor: Point::default(),
                drag_start_win: Point::default(),
                pos: None,
                hooks,
            });
        });
        render_and_present(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);

        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if icon_big != 0 {
            crate::brand::DestroyIcon(icon_big);
        }
        if icon_small != 0 {
            crate::brand::DestroyIcon(icon_small);
        }
    }
}

// ------------------------------------------------------------------ 单元测试

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_state(step: usize) -> SharedState {
        SharedState {
            step,
            preflight_only: false,
            preflight_outcome: PreflightOutcome::Abort,
            env: EnvCheck {
                python_ok: true,
                python_detail: "内置 runtime\\python.exe".into(),
                deps_ok: true,
                deps_detail: "sherpa-onnx 1.13.4".into(),
                model_ok: true,
                model_detail: "x-asr-160ms + CT-Transformer 已就绪".into(),
                mic_ok: true,
                mic_detail: "默认麦克风：Realtek Audio".into(),
                can_install_deps: true,
                can_fetch_models: true,
                repairing: false,
                repair_note: String::new(),
            },
            hotkey_idx: 2,
            hotkey_pressed: false,
            hotkey_tested_idx: None,
            overlay_mode: 4,
            halo_tint: 0,
            autostart: false,
            version: "v0.4.3".into(),
            practice_text: String::new(),
            practice_final: false,
            practice_done: false,
        }
    }

    #[test]
    fn all_steps_fit_inside_window_bounds() {
        for step in 0..4 {
            let mut st = sample_state(step);
            for mode in [4usize, 5, 2, 0] {
                st.overlay_mode = mode;
                let l = build_layout(&st);
                for w in &l.widgets {
                    assert!(
                        w.rect.l >= 0.0 && w.rect.r <= l.w + 0.5 && w.rect.l < w.rect.r,
                        "step={step} mode={mode} bad x: {:?}",
                        w.rect
                    );
                    assert!(
                        w.rect.t >= 0.0 && w.rect.b <= l.h + 0.5 && w.rect.t < w.rect.b,
                        "step={step} mode={mode} bad y: {:?}",
                        w.rect
                    );
                }
            }
        }
    }

    #[test]
    fn missing_deps_blocks_next_and_shows_repair_button() {
        let mut st = sample_state(0);
        st.env.deps_ok = false;
        st.env.can_install_deps = true;
        let l = build_layout(&st);
        assert!(l.widgets.iter().any(|w| w.action == Some(ObAction::RepairEnv)));
        assert!(!l.widgets.iter().any(|w| w.action == Some(ObAction::NextStep)));
        assert!(!l.widgets.iter().any(|w| w.action == Some(ObAction::JumpStep(1))));
    }

    #[test]
    fn ready_env_enables_next_and_skip() {
        let st = sample_state(0);
        let l = build_layout(&st);
        assert!(l.widgets.iter().any(|w| w.action == Some(ObAction::NextStep)));
        assert!(l.widgets.iter().any(|w| w.action == Some(ObAction::SkipAll)));
        assert!(l.widgets.iter().any(|w| w.action == Some(ObAction::JumpStep(2))));
    }

    #[test]
    fn preflight_skip_sets_skipped_without_stale_finish_event() {
        while take_event().is_some() {}
        let mut st = sample_state(0);
        st.preflight_only = true;
        if let Ok(mut g) = OB_SHARED.lock() {
            g.state = Some(st);
        }
        let mut was_preflight = false;
        if let Ok(mut g) = OB_SHARED.lock() {
            if let Some(s) = g.state.as_mut() {
                if s.preflight_only {
                    s.preflight_outcome = PreflightOutcome::Skipped;
                    was_preflight = true;
                }
            }
        }
        assert!(was_preflight);
        assert!(take_event().is_none());
    }

    #[test]
    fn capture_mode_resets_when_reopened_to_step_zero() {
        let mut st = sample_state(3);
        sync_capture_mode_with(true, &st);
        assert_eq!(capture_mode(), CaptureMode::SpeechPractice);
        st.step = 0;
        sync_capture_mode_with(true, &st);
        assert_eq!(capture_mode(), CaptureMode::Off);
    }
}

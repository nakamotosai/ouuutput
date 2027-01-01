//! 系统托盘图标 —— 让 ouuutput 有「看得见的存在感」。
//!
//! 为什么需要它：ouuutput 本体是个控制台程序，用户双击 start.bat 之后只有一个黑窗口，
//! 关掉就没了、也看不出它到底在不在跑。托盘图标解决三件事：
//!   1) 一眼看到「它在运行」；
//!   2) 右键能退出（不用去黑窗口按 Ctrl+C）；
//!   3) 启动时弹一个气泡告诉用户怎么用。
//!
//! 图标是自己按像素画的（3x3 超采样成 32x32 带 alpha 的麦克风），不依赖任何外部资源。
//! 线程模型与 overlay 一致：独立线程持隐藏窗口 + 消息循环，主线程只读它的请求。

use std::collections::VecDeque;
use std::ptr;
use std::sync::mpsc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::time::Duration;
use crate::hotkey::{DispatchMessageW, GetMessageW, Msg, TranslateMessage};

pub const TRAY_CLASS: &str = "OuuutputTrayWnd";

const WM_TRAY: u32 = 0x0400 + 100; // WM_APP + 100
const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_CONTEXTMENU: u32 = 0x007B;
const WM_COMMAND: u32 = 0x0111;
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;

const NIF_MESSAGE: u32 = 0x01;
const NIF_ICON: u32 = 0x02;
const NIF_TIP: u32 = 0x04;
const NIF_INFO: u32 = 0x10;

pub(crate) const ID_EXIT: usize = 2;
pub(crate) const ID_PUNCT_SPACE: usize = 10;
pub(crate) const ID_MERGE_TERMS: usize = 11;
pub(crate) const ID_CTX_BIAS: usize = 12;
pub(crate) const ID_CTX_VERBOSE: usize = 13;
pub(crate) const ID_LEADING_SPACE: usize = 14;
pub(crate) const ID_FIX_CASE: usize = 15;
/// 句尾补一个空格(和 ID_LEADING_SPACE 成对:一个管前面、一个管后面)
pub(crate) const ID_TRAILING_SPACE: usize = 16;
/// 静音断句子菜单的基址（5/10/15/30/不断句）
pub(crate) const ID_SILENCE_BASE: usize = 200;
pub(crate) const SILENCE_CHOICES: [u32; 5] = [5, 10, 15, 30, 0];
/// 查看运行日志（隐藏控制台后改为 ShellExecuteW 打开当天日志文件）
pub(crate) const ID_SHOW_CONSOLE: usize = 17;
/// 开机自启开关（写 HKCU\...\Run）
pub(crate) const ID_AUTOSTART: usize = 18;
/// 悬浮显示方式：关 / 悬浮声波 / 纯白流体圆环 / 流光光晕（细条 1 与 边缘光 3 已停用注释）
pub(crate) const ID_OVERLAY_BASE: usize = 300;
pub(crate) const ID_EDGE_TINT_BASE: usize = 320;
/// 边缘光**带宽**基址(细/中/宽)
pub(crate) const ID_EDGE_SPREAD_BASE: usize = 340;
/// 边缘光**亮度**基址(淡/中/亮)
pub(crate) const ID_EDGE_PEAK_BASE: usize = 350;
/// 边缘光**速度**基址(慢/中/快)
pub(crate) const ID_EDGE_SPEED_BASE: usize = 360;
/// 边缘光**重绘帧率**基址(60fps / 30fps 省电)
pub(crate) const ID_EDGE_FPS_BASE: usize = 370;
/// 流光光晕颜色基址（blue/cyan/violet/siri/rainbow/cyberpunk/emerald/sunset，共 8 项）
pub(crate) const ID_HALO_TINT_BASE: usize = 380;
/// 流光光晕**范围**基址（紧凑/标准/宽广）
pub(crate) const ID_HALO_SPREAD_BASE: usize = 390;
/// 流光光晕**流速**基址（缓/中/快）
pub(crate) const ID_HALO_SPEED_BASE: usize = 395;
/// 流光光晕**浓淡**基址（轻/中/浓）
pub(crate) const ID_HALO_OPACITY_BASE: usize = 400;
/// 悬浮声波 / 白环归位按钮
pub(crate) const ID_ORB_RESET: usize = 415;
/// 悬浮声波大小预设基址（0=小, 1=中, 2=大）
pub(crate) const ID_ORB_SIZE_BASE: usize = 420;
/// 纯白流体圆环大小预设基址（0=小, 1=中, 2=大）
pub(crate) const ID_RING_SIZE_BASE: usize = 430;
pub const INDICATOR_SIZE_NAMES: [&str; 3] = ["小", "中", "大"];
pub const INDICATOR_SIZE_CONF: [&str; 3] = ["small", "medium", "large"];
/// 纯白流体圆环灵敏度预设基址（0=低, 1=中, 2=高）
pub(crate) const ID_RING_SENS_BASE: usize = 440;
pub const RING_SENS_NAMES: [&str; 3] = ["低", "中", "高"];
pub const RING_SENS_CONF: [&str; 3] = ["low", "medium", "high"];
pub(crate) const ID_ENGINE_BASE: usize = 460;
pub const ASR_ENGINE_CONF: [&str; 2] = ["xasr", "tinyasr"];
pub const ASR_ENGINE_NAMES: [&str; 2] = ["X-ASR 160ms", "TinyASR 35MB"];
pub(crate) const ID_REWRITE_BASE: usize = 470;
pub const REWRITE_MODE_CONF: [&str; 3] = ["off", "local", "cloud"];
pub const REWRITE_MODE_NAMES: [&str; 3] = ["关闭", "本地小模型", "云端快模型"];
pub(crate) const ID_POST_REWRITE_BASE: usize = 480;
pub const POST_REWRITE_CONF: [&str; 3] = ["auto", "hud", "off"];
pub const POST_REWRITE_NAMES: [&str; 3] = ["自动", "仅HUD", "关闭"];
pub(crate) const ID_AUTO_LEARN: usize = 485;
///
/// 为什么给三档而不是让用户填数字:托盘里没有输入框,而这三档覆盖了
/// "几乎看不见 / 刚好 / 很显眼"的实际需求;真要精确值就走配置项。
pub const EDGE_SPREAD_CHOICES: [i32; 3] = [40, 56, 76];
pub const EDGE_SPREAD_NAMES: [&str; 3] = ["细(40px)", "中(56px)", "宽(76px)"];
pub const EDGE_PEAK_CHOICES: [f32; 3] = [0.28, 0.42, 0.62];
pub const EDGE_PEAK_NAMES: [&str; 3] = ["淡", "中", "亮"];
pub const EDGE_SPEED_CHOICES: [f32; 3] = [0.6, 1.0, 1.8];
pub const EDGE_SPEED_NAMES: [&str; 3] = ["慢", "中", "快"];
/// 写回 `ouuutput.conf` 时用的字面量(必须是 `&'static str`:托盘那条路只吃静态串)。
pub const EDGE_SPREAD_CONF: [&str; 3] = ["40", "56", "76"];
pub const EDGE_PEAK_CONF: [&str; 3] = ["0.28", "0.42", "0.62"];
pub const EDGE_SPEED_CONF: [&str; 3] = ["0.6", "1.0", "1.8"];
/// 边缘光/流光重绘帧率(两档;实测 60fps 自身吃 0.578 核、30fps 吃 0.255 核 —— 省 56%)。
pub const EDGE_FPS_CHOICES: [u32; 2] = [60, 30];
pub const EDGE_FPS_NAMES: [&str; 2] = ["60fps(默认,最滑)", "30fps(省电,省一半绘制)"];
pub const EDGE_FPS_CONF: [&str; 2] = ["60", "30"];
/// 流光光晕范围/流速/浓淡三档预置：(blur_radius, peak_thickness, valley_thickness)。
pub const HALO_SPREAD_CHOICES: [(f32, f32, f32); 3] = [
    (28.0, 20.0, 8.0),
    (52.0, 33.0, 12.0),
    (86.0, 54.0, 20.0),
];
pub const HALO_SPREAD_SHORT: [&str; 3] = ["紧凑", "标准", "宽广"];
pub const HALO_BLUR_CONF: [&str; 3] = ["28", "52", "86"];
pub const HALO_PEAK_CONF: [&str; 3] = ["20", "33", "54"];
pub const HALO_VALLEY_CONF: [&str; 3] = ["8", "12", "20"];
pub const HALO_SPEED_CHOICES: [f32; 3] = [0.28, 0.50, 0.95];
pub const HALO_SPEED_NAMES: [&str; 3] = ["缓", "中", "快"];
pub const HALO_SPEED_CONF: [&str; 3] = ["0.28", "0.5", "0.95"];
pub const HALO_OPACITY_CHOICES: [f32; 3] = [0.52, 0.80, 0.98];
pub const HALO_OPACITY_NAMES: [&str; 3] = ["轻", "中", "浓"];
pub const HALO_OPACITY_CONF: [&str; 3] = ["0.52", "0.8", "0.98"];
pub(crate) const ID_RELEASE_KEYS: usize = 19;
pub(crate) const ID_UNDO_LAST: usize = 20;
pub(crate) const ID_COPY_RECOVERED: usize = 23;
pub(crate) const ID_PERSONAL_WORDS: usize = 24;
pub(crate) const ID_REVERT_REWRITE: usize = 25;
pub(crate) const ID_RESTART: usize = 21;
pub(crate) const ID_ONBOARD: usize = 22;
pub(crate) const ID_HOTKEY_BASE: usize = 100;

/// 托盘菜单里可以点的开关。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayToggle {
    /// 中文标点转空格（问号保留）
    PunctToSpace,
    /// 英文拆字合并（"R E A" -> "REA"）
    MergeTerms,
    /// 上下文偏置
    CtxBias,
    /// 偏置生效时在控制台打提示
    CtxVerbose,
    /// 光标前有字时在前面补一个空格
    LeadingSpace,
    /// 句尾补一个空格(下一句接上来不会粘在一起)
    TrailingSpace,
    /// 英文大小写修复（模型吐不出小写）
    FixCase,
    /// 静音多少秒算一句说完
    SetSilence(u32),
    /// 换热键（换成候选表里第 n 个）
    SetHotkey(usize),
    /// 把控制台窗口叫出来
    ShowConsole,
    /// 把**上一句**从上屏过的那个窗口里收回去(T5.2)。焦点不在那儿就拒绝(见 worker)。
    UndoLast,
    CopyRecovered,
    PersonalWords,
    /// 开机自启开关
    AutoStart,
    /// 悬浮显示方式：0=关 2=悬浮声波 4=流光光晕 5=纯白流体圆环（1=细条 与 3=边缘光 已注释停用）
    SetOverlayMode(usize),
    /// 悬浮声波大小（0=小 1=中 2=大）
    SetOrbSize(usize),
    /// 纯白流体圆环大小（0=小 1=中 2=大）
    SetRingSize(usize),
    /// 纯白流体圆环灵敏度（0=低 1=中 2=高）
    SetRingSens(usize),
    /// 流光光晕配色：0..7（电光蓝/天青水色/蓝紫极光/Siri/彩虹/赛博霓虹/翡翠幽光/落日熔金）
    SetHaloTint(usize),
    SetHaloSpread(usize),
    SetHaloSpeed(usize),
    SetHaloOpacity(usize),
    /// 边缘光颜色：0=白 1=彩虹 2=暖橙 3=青蓝 4=极光
    SetEdgeTint(usize),
    /// 边缘光带宽/亮度/速度:各三档(下标见 `EDGE_*_CHOICES`)
    SetEdgeSpread(usize),
    SetEdgePeak(usize),
    SetEdgeSpeed(usize),
    /// 边缘光重绘帧率:两档(下标见 `EDGE_FPS_CHOICES`)
    SetEdgeFps(usize),
    /// 释放卡住的修饰键（键盘失灵时自救）
    ReleaseKeys,
    /// 重置悬浮声波位置到默认任务栏上方居中
    ResetOrbPos,
    /// 重新打开新手启动教学引导窗口
    OpenOnboard,
    /// 切换识别模型（0=X-ASR 160ms, 1=TinyASR 35MB）
    SetAsrEngine(usize),
    /// 切换流式语义纠错模式（0=关闭, 1=本地小模型, 2=云端快模型）
    SetRewriteMode(usize),
    /// 切换贴后云端改写模式（0=auto, 1=hud, 2=off）
    SetPostRewrite(usize),
    /// 开关纠错词自动学习
    AutoLearn,
    /// 一键还原上一句 AI 改写到改写前原文
    RevertRewrite,
}

/// 热键候选表 —— 托盘「换热键」子菜单就照这个列。
///
/// 为什么是"选"而不是"录入"：让用户录一次按键要抓键、要处理冲突、要弹窗，
/// 是一整个小功能；先给一份**覆盖绝大多数人**的候选，用起来最直接。
pub const HOTKEY_CANDIDATES: &[(&str, &str)] = &[
    ("mousex1", "鼠标侧键 X1（后侧）"),
    ("mousex2", "鼠标侧键 X2（前侧）"),
    ("rightctrl", "右 Ctrl"),
    ("rightalt", "右 Alt"),
    ("f8", "F8"),
    ("f9", "F9"),
    ("f10", "F10"),
];

/// 主循环每拍读一次：托盘点击排队队列（VecDeque 防快速连击丢事件）。
static PENDING: std::sync::Mutex<VecDeque<TrayToggle>> = std::sync::Mutex::new(VecDeque::new());
/// 托盘图标的数据块 —— 必须留着：Explorer 重启后要拿同一份数据重新 NIM_ADD。
static TRAY_NID: std::sync::Mutex<Option<NotifyIconDataW>> = std::sync::Mutex::new(None);
/// Explorer 重启时广播的消息 id（RegisterWindowMessageW 的返回值；0 = 没注册成功）。
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
/// 当前开关状态（由主循环推给托盘，用来画勾）。
static FLAGS: std::sync::Mutex<TrayFlags> = std::sync::Mutex::new(TrayFlags {
    punct_to_space: false,
    merge_terms: true,
    ctx_bias: true,
    ctx_verbose: false,
    leading_space: true,
    trailing_space: true,
    fix_case: true,
    silence_sec: 15,
    overlay_mode: 4,
    halo_tint: 0,
    orb_size_idx: 1,
    ring_size_idx: 1,
    ring_sens_idx: 1,
    halo_spread_idx: 1,
    halo_speed_idx: 1,
    halo_opacity_idx: 1,
    edge_tint: 0,
    edge_spread_idx: 1,
    edge_peak_idx: 1,
    edge_speed_idx: 1,
    edge_fps_idx: 0,
    hotkey: "rightctrl",
    autostart: false,
    asr_engine_idx: 0,
    rewrite_mode_idx: 0,
    post_rewrite_idx: 0,
    auto_learn: true,
    can_revert_rewrite: false,
});
/// 托盘要显示的开关状态。
#[derive(Clone, Copy)]
pub struct TrayFlags {
    pub punct_to_space: bool,
    pub merge_terms: bool,
    pub ctx_bias: bool,
    pub ctx_verbose: bool,
    /// 光标前有字时补一个前置空格。
    pub leading_space: bool,
    /// 句尾补一个空格(只补一个)。
    pub trailing_space: bool,
    /// 英文大小写修复。
    pub fix_case: bool,
    /// 当前静音断句门槛（秒；0 = 不断句）。
    pub silence_sec: u32,
    /// 悬浮显示方式：0=关 2=悬浮声波 4=流光光晕 5=纯白流体圆环（1=细条 与 3=边缘光 已注释停用）
    pub overlay_mode: usize,
    /// 流光光晕配色：0..7
    pub halo_tint: usize,
    /// 悬浮声波大小档位(0=小 1=中 2=大)
    pub orb_size_idx: usize,
    /// 纯白流体圆环大小档位(0=小 1=中 2=大)
    pub ring_size_idx: usize,
    /// 纯白流体圆环灵敏度档位(0=低 1=中 2=高)
    pub ring_sens_idx: usize,
    /// 流光光晕范围/流速/浓淡当前档位(0..2)
    pub halo_spread_idx: usize,
    pub halo_speed_idx: usize,
    pub halo_opacity_idx: usize,
    pub edge_tint: usize,
    /// 边缘光带宽/亮度/速度当前档位(0..2),用来在子菜单里打勾。
    pub edge_spread_idx: usize,
    pub edge_peak_idx: usize,
    pub edge_speed_idx: usize,
    /// 边缘光帧率档位下标(见 `EDGE_FPS_CHOICES`)
    pub edge_fps_idx: usize,
    /// 当前热键的配置写法（用来在子菜单里打勾），例如 "mousex1"。
    pub hotkey: &'static str,
    /// 是否已设置开机自启。
    pub autostart: bool,
    /// 识别引擎（0=X-ASR 160ms, 1=TinyASR 35MB）
    pub asr_engine_idx: usize,
    /// 流式语义纠错模式（0=关闭, 1=本地小模型, 2=云端快模型）
    pub rewrite_mode_idx: usize,
    /// 贴后云端改写策略（0=自动替换, 1=仅HUD, 2=关闭）
    pub post_rewrite_idx: usize,
    /// 自动学习纠错词开关
    pub auto_learn: bool,
    /// 当前是否可一键还原上一句 AI 改写
    pub can_revert_rewrite: bool,
}

/// 主循环把当前生效状态推给托盘（决定菜单里哪几项打勾）。
/// 托盘**图标**注册成功了吗(窗口本身与它无关 —— 见 `Tray::start` 里的说明)。
///
/// 为什么单独一个标志:没有 shell 的桌面(自动化用的私有桌面)上注册必然失败,
/// 但托盘窗口照样要跑起来 —— 它是菜单的宿主、也是 `WM_COMMAND` 的去处。
static ICON_OK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_flags(f: TrayFlags) {
    if let Ok(mut g) = FLAGS.lock() {
        *g = f;
    }
    crate::tray_menu::notify_refresh();
}

pub fn set_can_revert_rewrite(can: bool) {
    let mut changed = false;
    if let Ok(mut g) = FLAGS.lock() {
        if g.can_revert_rewrite != can {
            g.can_revert_rewrite = can;
            changed = true;
        }
    }
    if changed {
        crate::tray_menu::notify_refresh();
    }
}

static REVERT_TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn set_revert_target_hwnd(hwnd: isize) {
    REVERT_TARGET_HWND.store(hwnd, Ordering::Relaxed);
}

pub fn revert_target_hwnd() -> isize {
    REVERT_TARGET_HWND.load(Ordering::Relaxed)
}

pub fn is_tray_hwnd(hwnd: isize) -> bool {
    hwnd != 0 && TRAY_HWND.load(Ordering::Relaxed) == hwnd
}

pub fn can_revert_rewrite() -> bool {
    FLAGS.lock().map(|g| g.can_revert_rewrite).unwrap_or(false)
}

pub(crate) fn snapshot_flags() -> TrayFlags {
    FLAGS.lock().map(|g| *g).unwrap_or(TrayFlags {
        punct_to_space: false,
        merge_terms: true,
        ctx_bias: true,
        ctx_verbose: false,
        leading_space: true,
        trailing_space: true,
        fix_case: true,
        silence_sec: 15,
        overlay_mode: 4,
        edge_tint: 0,
        halo_tint: 0,
        orb_size_idx: 1,
        ring_size_idx: 1,
        ring_sens_idx: 1,
        halo_spread_idx: 1,
        halo_speed_idx: 1,
        halo_opacity_idx: 1,
        edge_spread_idx: 1,
        edge_peak_idx: 1,
        edge_speed_idx: 1,
        edge_fps_idx: 0,
        hotkey: "rightctrl",
        autostart: false,
        asr_engine_idx: 0,
        rewrite_mode_idx: 0,
        post_rewrite_idx: 0,
        auto_learn: true,
        can_revert_rewrite: false,
    })
}

/// 设置托盘的悬停提示（带版本号与当前热键）。
pub fn set_title(t: &str) {
    if let Ok(mut g) = TRAY_NID.lock() {
        if let Some(nid) = g.as_mut() {
            set_fixed(&mut nid.sz_tip, t);
            if ICON_OK.load(Ordering::Relaxed) {
                nid.u_flags = NIF_TIP;
                unsafe { Shell_NotifyIconW(NIM_MODIFY, nid); }
            }
        }
    }
}

/// 把热键配置写法翻成人话（托盘菜单标题用）。
/// 只认托盘候选表里的那几种 + 常见键；认不出就原样显示，不假装认识。
pub fn key_label_of(conf: &str) -> &'static str {
    match conf {
        "mousex1" => "鼠标侧键 X1",
        "mousex2" => "鼠标侧键 X2",
        "mousemiddle" => "鼠标中键",
        "rightctrl" => "右 Ctrl",
        "leftctrl" => "左 Ctrl",
        "rightalt" => "右 Alt",
        "leftalt" => "左 Alt",
        "rightshift" => "右 Shift",
        "leftshift" => "左 Shift",
        "capslock" => "CapsLock",
        "f8" => "F8",
        "f9" => "F9",
        "f10" => "F10",
        "backquote" => "`",
        _ => "?",
    }
}

/// 取走一次托盘开关点击（主循环用；没有就返回 None）。
pub fn take_toggle() -> Option<TrayToggle> {
    PENDING.lock().ok().and_then(|mut g| g.pop_front())
}
/// 托盘窗口回调里记录「用户点了退出」。
static EXIT_REQUESTED: AtomicBool = AtomicBool::new(false);
/// 需要在退出时唤醒的主线程（热键消息循环所在线程）。
static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy)]
struct NotifyIconDataW {
    cb_size: u32,
    hwnd: isize,
    u_id: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: isize,
    sz_tip: [u16; 128],
    dw_state: u32,
    dw_state_mask: u32,
    sz_info: [u16; 256],
    u_timeout_or_version: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: [u8; 16],
    h_balloon_icon: isize,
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

#[link(name = "shell32")]
extern "system" {
    fn Shell_NotifyIconW(message: u32, data: *mut NotifyIconDataW) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(lpwc: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: isize,
        menu: isize,
        inst: isize,
        param: isize,
    ) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn DefWindowProcW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize;
    fn PostMessageW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> i32;
    fn PostQuitMessage(code: i32);
    fn PostThreadMessageW(thread: u32, msg: u32, wp: usize, lp: isize) -> i32;
    fn GetCurrentThreadId() -> u32;
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn EnumWindows(cb: Option<unsafe extern "system" fn(isize, isize) -> i32>, lp: isize) -> i32;
    fn GetClassNameW(hwnd: isize, buf: *mut u16, max: i32) -> i32;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
}

#[link(name = "user32")]
extern "system" {
    fn SetWindowTextW(hwnd: isize, text: *const u16) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn FreeConsole() -> i32;
    fn SetStdHandle(which: u32, handle: isize) -> i32;
    fn CreateFileW(
        name: *const u16, access: u32, share: u32, sec: *const u8,
        disposition: u32, flags: u32, template: isize,
    ) -> isize;
    fn GetConsoleWindow() -> isize;
    fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
}


fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

fn set_fixed<const N: usize>(dst: &mut [u16; N], s: &str) {
    let w = wide(s);
    let n = w.len().min(N);
    dst[..n].copy_from_slice(&w[..n]);
    if n < N {
        dst[n] = 0;
    }
}

/// 托盘句柄。起不来时是 None（调用方按「没有也不影响录音」处理）。
#[derive(Clone)]
pub struct Tray {
    enabled: bool,
}

impl Tray {
    /// 记录主线程 id，退出时用它唤醒热键消息循环。
    /// 托盘图标注册成功了吗。`false` = 这个桌面上没有 shell(私有桌面/自动化),
    /// 窗口仍然在、菜单仍然能点,只是看不到图标。
    pub fn icon_ok() -> bool {
        ICON_OK.load(Ordering::Relaxed)
    }

    pub fn note_main_thread() {
        MAIN_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
    }

    pub fn start(tooltip: &str) -> Option<Tray> {
        let tip = tooltip.to_string();
        let (tx, rx) = mpsc::channel::<bool>();
        std::thread::Builder::new()
            .name("ouuutput-tray".into())
            .spawn(move || unsafe {
                // Explorer 重启会广播这条消息。名字注册一次，id 全进程有效。
                TASKBAR_CREATED.store(
                    RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                    Ordering::Relaxed,
                );
                let hwnd = create_window();
                if hwnd == 0 {
                    let _ = tx.send(false);
                    return;
                }
                TRAY_HWND.store(hwnd, Ordering::Relaxed);
                let icon = crate::brand::make_hicon(32, crate::brand::taskbar_is_dark());
                let mut nid = new_nid(hwnd);
                nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                nid.u_callback_message = WM_TRAY;
                nid.h_icon = icon;
                set_fixed(&mut nid.sz_tip, &tip);
                // 图标注册失败**不代表托盘窗口没用**:窗口是右键菜单的宿主,
                // 也是 `WM_COMMAND` 的去处(测试/诊断就靠它)。没有 shell 的桌面上
                // (例如自动化用的私有桌面)注册必然失败,以前这里直接 return 把整条
                // 都关掉了 —— 于是"点菜单"这件事实测不了。现在照样把窗口跑起来,
                // 只把"图标没注册"如实报出去。
                let icon_ok = Shell_NotifyIconW(NIM_ADD, &mut nid) != 0;
                ICON_OK.store(icon_ok, Ordering::Relaxed);
                if icon_ok {
                    if let Ok(mut g) = TRAY_NID.lock() {
                        *g = Some(nid);
                    }
                }
                let _ = tx.send(true);
                let mut msg: Msg = std::mem::zeroed();
                while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if ICON_OK.load(Ordering::Relaxed) {
                    Shell_NotifyIconW(NIM_DELETE, &mut nid);
                }
                TRAY_HWND.store(0, Ordering::Relaxed);
                if icon != 0 {
                    crate::brand::DestroyIcon(icon);
                }
            })
            .ok()?;
        match rx.recv_timeout(Duration::from_millis(2500)) {
            Ok(true) => Some(Tray { enabled: true }),
            _ => None,
        }
    }

    /// 弹一个气泡通知（启动提示、状态变化）。
    pub fn balloon(&self, title: &str, text: &str) {
        if !self.enabled {
            return;
        }
        let hwnd = match HWND.get() {
            Some(h) => *h,
            None => return,
        };
        unsafe {
            balloon_now(hwnd, title, text);
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }
}

/// 给控制台窗口起个能认出来的标题（默认是那串 exe 路径，用户看不出是什么）。
pub fn set_console_title(title: &str) {
    unsafe {
        let c = GetConsoleWindow();
        if c == 0 {
            return;
        }
        let t = wide(title);
        SetWindowTextW(c, t.as_ptr());
    }
}

/// 隐藏控制台。
///
/// **不是** `ShowWindow(SW_HIDE)` —— 那个在 Windows Terminal 承载下无效
/// （可见窗口属于 WindowsTerminal.exe，不属于本进程，`GetConsoleWindow()`
/// 拿到的是另一个隐藏句柄）。
///
/// 真正有效的是 `FreeConsole()`：把进程从控制台分离。
/// 分离后标准输出失效，所以先把 stdout/stderr/stdin 指向 NUL，
/// 避免后续 println! 触发写错误。
pub fn set_console_visible(v: bool) {
    unsafe {
        if v {
            // 「显示」在 FreeConsole 之后没法真的恢复控制台（不可逆）。
            // 用 SW_SHOW 尽力而为 —— 如果进程还在控制台上就有用。
            let c = GetConsoleWindow();
            if c != 0 {
                ShowWindow(c, 5); // SW_SHOW
            }
            return;
        }

        // 把三个标准句柄指向 NUL，避免 FreeConsole 之后写管道出错。
        let nul = wide("NUL");
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const GENERIC_READ: u32 = 0x8000_0000;
        const OPEN_EXISTING: u32 = 3;
        // STD_INPUT=-10 / STD_OUTPUT=-11 / STD_ERROR=-12
        let h_out = CreateFileW(
            nul.as_ptr(), GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, 0, 0,
        );
        if h_out != -1isize {
            SetStdHandle(0xFFFF_FFF5, h_out); // -11 as u32
            SetStdHandle(0xFFFF_FFF4, h_out); // -12 as u32
        }
        let h_in = CreateFileW(
            nul.as_ptr(), GENERIC_READ, 0, std::ptr::null(), OPEN_EXISTING, 0, 0,
        );
        if h_in != -1isize {
            SetStdHandle(0xFFFF_FFF6, h_in); // -10 as u32
        }

        FreeConsole();
    }
}

/// 让指定进程走「托盘退出」路径：它的主循环收尾、sidecar 由 Drop 结束。
///
/// 找不到它的托盘窗口（旧版没起托盘 / 托盘线程已死）时返回 false，
/// 交给调用方硬杀。跨进程 PostMessage 不需要命名管道 —— 类名固定，找得到就能发。
pub fn request_exit_of(pid: u32) -> bool {
    struct Ctx {
        pid: u32,
        sent: bool,
    }

    unsafe extern "system" fn find_and_exit(hwnd: isize, lp: isize) -> i32 {
        let ctx = &mut *(lp as *mut Ctx);
        let mut wpid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut wpid);
        if wpid != ctx.pid {
            return 1;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, buf.as_mut_ptr(), 64);
        if n <= 0 || String::from_utf16_lossy(&buf[..n as usize]) != TRAY_CLASS {
            return 1;
        }
        PostMessageW(hwnd, WM_COMMAND, ID_EXIT, 0);
        ctx.sent = true;
        0
    }

    let mut ctx = Ctx { pid, sent: false };
    unsafe {
        EnumWindows(Some(find_and_exit), &mut ctx as *mut Ctx as isize);
    }
    ctx.sent
}

static HWND: std::sync::OnceLock<isize> = std::sync::OnceLock::new();

fn new_nid(hwnd: isize) -> NotifyIconDataW {
    NotifyIconDataW {
        cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
        hwnd,
        u_id: 1,
        u_flags: 0,
        u_callback_message: 0,
        h_icon: 0,
        sz_tip: [0; 128],
        dw_state: 0,
        dw_state_mask: 0,
        sz_info: [0; 256],
        u_timeout_or_version: 0,
        sz_info_title: [0; 64],
        dw_info_flags: 0,
        guid_item: [0; 16],
        h_balloon_icon: 0,
    }
}

unsafe fn create_window() -> isize {
    let inst = GetModuleHandleW(ptr::null());
    let cls = wide(TRAY_CLASS);
    let wc = WndClassW {
        style: 0,
        lpfn_wnd_proc: Some(wnd_proc),
        cb_cls_extra: 0,
        cb_wnd_extra: 0,
        h_instance: inst,
        h_icon: 0,
        h_cursor: 0,
        hbr_background: 0,
        menu_name: ptr::null(),
        class_name: cls.as_ptr(),
    };
    if RegisterClassW(&wc) == 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(1410) {
            return 0;
        }
    }
    let title = wide("ouuutput 输入法");
    let hwnd = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), 0, 0, 0, 0, 0, 0, 0, inst, 0);
    if hwnd != 0 {
        let _ = HWND.set(hwnd);
    }
    hwnd
}

/// Explorer 重启会把通知区域整个重建，托盘图标随之消失。
/// 拿启动时存下的 nid 重新 ADD 一次 —— 不重新 ADD，进程还在但用户永远看不到图标。
/// 图标本来就在时 ADD 会失败（同一 hwnd+uID 重复注册），这不是错误，走 MODIFY 更新即可。
unsafe fn restore_icon() {
    if let Ok(mut g) = TRAY_NID.lock() {
        if let Some(nid) = g.as_mut() {
            nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            if Shell_NotifyIconW(NIM_ADD, nid) == 0 {
                Shell_NotifyIconW(NIM_MODIFY, nid);
            }
        }
    }
}

unsafe fn balloon_now(hwnd: isize, title: &str, text: &str) {
    let mut nid = new_nid(hwnd);
    nid.u_flags = NIF_INFO;
    set_fixed(&mut nid.sz_info_title, title);
    set_fixed(&mut nid.sz_info, text);
    nid.dw_info_flags = 1; // NIIF_INFO
    Shell_NotifyIconW(NIM_MODIFY, &mut nid);
}

unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize {
    // Explorer 崩溃/更新/重启后广播 TaskbarCreated。收到就重新挂图标，
    // 否则图标永久消失：ouuutput 照常工作，用户却以为它没开。
    let tc = TASKBAR_CREATED.load(Ordering::Relaxed);
    if tc != 0 && msg == tc {
        restore_icon();
        return 0;
    }
    match msg {
        WM_TRAY => {
            // 传统版本的托盘回调：lParam 就是鼠标消息
            let m = lp as u32 & 0xFFFF;
            if m == WM_RBUTTONUP || m == WM_CONTEXTMENU || m == WM_LBUTTONUP {
                crate::tray_menu::toggle_or_show();
            }
            0
        }
        WM_COMMAND => {
            let id = wp & 0xFFFF;
            trigger_action(id);
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            crate::tray_menu::destroy();
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub(crate) fn trigger_action(id: usize) {
    if id == ID_EXIT {
        unsafe { request_exit(); }
    } else {
        queue_toggle(id);
    }
}
/// 把菜单 id 翻成开关并排队（主循环取走）。
///
/// 特例:「重启输入法」是**当场执行**的动作,不排队。原因:
///   1. 用户点了就是要"现在读最新版",等下一拍 tick 没有意义;
///   2. 新实例的接管逻辑会给**本进程**发托盘退出命令(`request_exit_of`,
///      PostMessage WM_COMMAND/ID_EXIT),而处理那条命令要求托盘线程的消息循环
///      还在跑 —— 所以这里只 spawn 新进程、不碰自己的状态,让后续的
///      WM_COMMAND(ID_EXIT) 走原来的收尾路径(主循环退出 → Sidecar Drop → 子进程不孤儿)。
///
/// 新进程:拿 takeover 锁 → 请旧的正常退出 → 旧的退完再真正跑起来。
/// 用户看到的等价于"把 start.bat 再双击一遍",但他不需要知道 exe 在哪。
fn queue_toggle(id: usize) {
    if id == ID_RESTART {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // 别给用户弹第二个黑窗口(和 spawn guard 时同一个理由)。
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            if let Ok(exe) = std::env::current_exe() {
                // `run --hide-console` = start.bat 的那条命令。
                // 不设 cwd:sidecar 的路径由 exe 位置往上找(find_root),与 cwd 无关。
                if let Err(e) = std::process::Command::new(exe)
                    .args(["run", "--hide-console"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                {
                    // 起不来也不能静默:用户点了菜单什么都没发生是最糟的体验。
                    // 托盘气泡是隐藏控制台后唯一的提示通道(和 sidecar 看门狗同一招)。
                    let hwnd = HWND.get().copied().unwrap_or(0);
                    if hwnd != 0 {
                        unsafe {
                            balloon_now(hwnd, "ouuutput", &format!("重启失败:{e}"));
                        }
                    }
                }
            }
        }
        // 不排队:主循环无事可做 —— 新实例的接管会把自己请下线。
        return;
    }
    // 热键候选是连续 id：ID_HOTKEY_BASE + 序号
    // 热键与静音断句候选均复用 module-level SILENCE_CHOICES
    if (ID_SILENCE_BASE..ID_SILENCE_BASE + SILENCE_CHOICES.len()).contains(&id) {
        if let Ok(mut g) = PENDING.lock() {
            g.push_back(TrayToggle::SetSilence(SILENCE_CHOICES[id - ID_SILENCE_BASE]));
        }
        return;
    }
    if (ID_HOTKEY_BASE..ID_HOTKEY_BASE + HOTKEY_CANDIDATES.len()).contains(&id) {
        if let Ok(mut g) = PENDING.lock() {
            g.push_back(TrayToggle::SetHotkey(id - ID_HOTKEY_BASE));
        }
        return;
    }
    let t = match id {
        ID_PUNCT_SPACE => Some(TrayToggle::PunctToSpace),
        ID_MERGE_TERMS => Some(TrayToggle::MergeTerms),
        ID_CTX_BIAS => Some(TrayToggle::CtxBias),
        ID_CTX_VERBOSE => Some(TrayToggle::CtxVerbose),
        ID_LEADING_SPACE => Some(TrayToggle::LeadingSpace),
        ID_TRAILING_SPACE => Some(TrayToggle::TrailingSpace),
        ID_FIX_CASE => Some(TrayToggle::FixCase),
        ID_SHOW_CONSOLE => Some(TrayToggle::ShowConsole),
        ID_AUTOSTART => Some(TrayToggle::AutoStart),
        ID_RELEASE_KEYS => Some(TrayToggle::ReleaseKeys),
        ID_UNDO_LAST => Some(TrayToggle::UndoLast),
        ID_PERSONAL_WORDS => Some(TrayToggle::PersonalWords),
        ID_COPY_RECOVERED => Some(TrayToggle::CopyRecovered),
        ID_REVERT_REWRITE => Some(TrayToggle::RevertRewrite),
        ID_AUTO_LEARN => Some(TrayToggle::AutoLearn),
        ID_ORB_RESET => Some(TrayToggle::ResetOrbPos),
        ID_ONBOARD => Some(TrayToggle::OpenOnboard),
        _ if (ID_OVERLAY_BASE..=ID_OVERLAY_BASE + 5).contains(&id) => {
            Some(TrayToggle::SetOverlayMode(id - ID_OVERLAY_BASE))
        }
        _ if (ID_ORB_SIZE_BASE..ID_ORB_SIZE_BASE + 3).contains(&id) => {
            Some(TrayToggle::SetOrbSize(id - ID_ORB_SIZE_BASE))
        }
        _ if (ID_RING_SIZE_BASE..ID_RING_SIZE_BASE + 3).contains(&id) => {
            Some(TrayToggle::SetRingSize(id - ID_RING_SIZE_BASE))
        }
        _ if (ID_RING_SENS_BASE..ID_RING_SENS_BASE + 3).contains(&id) => {
            Some(TrayToggle::SetRingSens(id - ID_RING_SENS_BASE))
        }
        _ if (ID_HALO_TINT_BASE..ID_HALO_TINT_BASE + 8).contains(&id) => {
            Some(TrayToggle::SetHaloTint(id - ID_HALO_TINT_BASE))
        }
        _ if (ID_HALO_SPREAD_BASE..ID_HALO_SPREAD_BASE + 3).contains(&id) => {
            Some(TrayToggle::SetHaloSpread(id - ID_HALO_SPREAD_BASE))
        }
        _ if (ID_HALO_SPEED_BASE..ID_HALO_SPEED_BASE + 3).contains(&id) => {
            Some(TrayToggle::SetHaloSpeed(id - ID_HALO_SPEED_BASE))
        }
        _ if (ID_HALO_OPACITY_BASE..ID_HALO_OPACITY_BASE + 3).contains(&id) => {
            Some(TrayToggle::SetHaloOpacity(id - ID_HALO_OPACITY_BASE))
        }
        _ if (ID_EDGE_TINT_BASE..ID_EDGE_TINT_BASE + 5).contains(&id) => {
            Some(TrayToggle::SetEdgeTint(id - ID_EDGE_TINT_BASE))
        }
        _ if (ID_EDGE_SPREAD_BASE..ID_EDGE_SPREAD_BASE + 3).contains(&id) => {
            Some(TrayToggle::SetEdgeSpread(id - ID_EDGE_SPREAD_BASE))
        }
        _ if (ID_EDGE_PEAK_BASE..ID_EDGE_PEAK_BASE + 3).contains(&id) => {
            Some(TrayToggle::SetEdgePeak(id - ID_EDGE_PEAK_BASE))
        }
        _ if (ID_EDGE_SPEED_BASE..ID_EDGE_SPEED_BASE + 3).contains(&id) => {
            Some(TrayToggle::SetEdgeSpeed(id - ID_EDGE_SPEED_BASE))
        }
        _ if (ID_EDGE_FPS_BASE..ID_EDGE_FPS_BASE + 2).contains(&id) => {
            Some(TrayToggle::SetEdgeFps(id - ID_EDGE_FPS_BASE))
        }
        _ if (ID_ENGINE_BASE..ID_ENGINE_BASE + ASR_ENGINE_CONF.len()).contains(&id) => {
            Some(TrayToggle::SetAsrEngine(id - ID_ENGINE_BASE))
        }
        _ if (ID_REWRITE_BASE..ID_REWRITE_BASE + REWRITE_MODE_CONF.len()).contains(&id) => {
            Some(TrayToggle::SetRewriteMode(id - ID_REWRITE_BASE))
        }
        _ if (ID_POST_REWRITE_BASE..ID_POST_REWRITE_BASE + POST_REWRITE_CONF.len()).contains(&id) => {
            Some(TrayToggle::SetPostRewrite(id - ID_POST_REWRITE_BASE))
        }
        _ => None,
    };
    if let Some(t) = t {
        if let Ok(mut g) = PENDING.lock() {
            g.push_back(t);
        }
    }
}

/// 退出：先把控制台还原（用户可能还要看日志），再让主线程的消息循环结束，
/// 这样 Sidecar 的 Drop 才会跑、子进程不会变成孤儿。
unsafe fn request_exit() {
    if EXIT_REQUESTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let c = GetConsoleWindow();
    if c != 0 {
        ShowWindow(c, 5); // SW_SHOW
    }
    let tid = MAIN_THREAD.load(Ordering::Relaxed);
    if tid != 0 {
        PostThreadMessageW(tid, 0x0012, 0, 0); // WM_QUIT
    }
}
/// Try a brief busy period, but never overwrite a newer clipboard generation.
/// Only acquisition is retried. An uncertain write MUST NOT be replayed.
fn acquire_clipboard(
    sequence: impl Fn() -> u32,
    mut open: impl FnMut() -> bool,
    close: impl FnOnce(),
    mut wait: impl FnMut(u64),
) -> anyhow::Result<()> {
    let initial = sequence();
    for delay in [0,2,4,8,16,24] {
        if delay > 0 { wait(delay); }
        anyhow::ensure!(sequence()==initial,"剪贴板已被其他程序更新");
        if open() {
            if sequence()==initial { return Ok(()); }
            close();
            anyhow::bail!("剪贴板已被其他程序更新");
        }
    }
    anyhow::bail!("剪贴板正被其他程序使用")
}

/// Explicit tray action or one user-requested terminal transcript. Never
/// borrow the clipboard to type or inspect/restore its previous contents.
pub fn copy_recovered(text: &str) -> anyhow::Result<()> {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE, HWND as Handle},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,GetClipboardSequenceNumber},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        },
    };
    let hwnd = *HWND
        .get()
        .filter(|h| **h != 0)
        .ok_or_else(|| anyhow::anyhow!("托盘不可用"))?;
    anyhow::ensure!(
        !text.is_empty() && !text.contains('\0') && text.encode_utf16().count() <= 262144,
        "没有可恢复文本"
    );
    let utf16 = text.encode_utf16().chain([0]).collect::<Vec<_>>();
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, utf16.len() * 2)?;
        let mut transferred = false;
        let result = (|| -> anyhow::Result<()> {
            let dst = GlobalLock(h) as *mut u16;
            anyhow::ensure!(!dst.is_null(), "剪贴板缓冲区不可用");
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
            let _ = GlobalUnlock(h);
            acquire_clipboard(
                || GetClipboardSequenceNumber(),
                || OpenClipboard(Handle(hwnd)).is_ok(),
                || { let _ = CloseClipboard(); },
                |ms| std::thread::sleep(std::time::Duration::from_millis(ms)),
            )?;
            let copied = EmptyClipboard().and_then(|_| SetClipboardData(13, HANDLE(h.0 as isize)));
            let closed = CloseClipboard();
            copied?;
            // SetClipboardData succeeded. Windows owns the allocation now,
            // even if CloseClipboard failed, so the caller must not free it.
            transferred = true;
            closed?;
            Ok(())
        })();
        if !transferred {
            let _ = GlobalFree(h);
        }
        result
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::acquire_clipboard;
    use std::cell::Cell;

    #[test]
    fn busy_then_free_and_permanent_busy() {
        let mut attempts = 0;
        acquire_clipboard(|| 7, || { attempts+=1; attempts==3 },||panic!(),|_|()).unwrap();
        assert_eq!(attempts,3);
        assert!(acquire_clipboard(|| 7, || false,||panic!(),|_|()).is_err());
    }

    #[test]
    fn neither_racing_writer_nor_new_copy_during_lock_is_replaced() {
        for locked in [false,true] {
            let seq=Cell::new(1u32);
            let closed=Cell::new(false);
            assert!(acquire_clipboard(
                ||seq.get(),
                || {seq.set(2);locked},
                || closed.set(true), |_|()
            ).is_err());
            assert_eq!(closed.get(),locked);
        }
    }
}

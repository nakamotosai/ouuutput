//! 上屏：默认在临时 HUD 内流式实时修订，松手后直接一次性投递到目标窗口（无需 UIA 核验）。
//!
//! 手写 Win32 绑定而不是用 windows crate —— 这几个结构体的 ABI 十几年没变，
//! 手工声明比跟 crate 版本较劲更可靠。

use anyhow::Result;

const TEXT_LIMIT: usize = 8192;

/// 过滤控制字符（禁止注入回车/换行/Tab 等导致聊天框误发）与超长异常文本。
pub fn valid_text(s: &str) -> bool {
    !s.chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        && s.encode_utf16().count() <= TEXT_LIMIT
}

/// 两个 UTF-8 字符串按字符对齐的公共前缀字节长度。
pub fn common_prefix(a: &str, b: &str) -> usize {
    a.chars()
        .zip(b.chars())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum()
}
const INPUT_KEYBOARD: u32 = 1;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_UNICODE: u32 = 0x0004;
const VK_BACK: u16 = 0x08;

use crate::win32_ffi::{Input, InputUnion, KeybdInput as KEYBDINPUT, SendInput};

fn unicode_event(unit: u16, keyup: bool) -> Input {
    Input {
        type_: INPUT_KEYBOARD,
        u: InputUnion {
            ki: KEYBDINPUT {
                w_vk: 0,
                w_scan: unit,
                dw_flags: KEYEVENTF_UNICODE | if keyup { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dw_extra_info: 0,
            },
        },
    }
}

fn vk_event(vk: u16, keyup: bool) -> Input {
    Input {
        type_: INPUT_KEYBOARD,
        u: InputUnion {
            ki: KEYBDINPUT {
                w_vk: vk,
                w_scan: 0,
                dw_flags: if keyup { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dw_extra_info: 0,
            },
        },
    }
}

fn send(inputs: &[Input]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    let n = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<Input>() as i32) };
    if n as usize != inputs.len() {
        anyhow::bail!("SendInput 只接受了 {n}/{} 个事件（目标窗口可能拒绝注入）", inputs.len());
    }
    Ok(())
}

/// 用 KEYEVENTF_UNICODE 打一段文本（支持中文）。
pub fn type_text(s: &str) -> Result<()> {
    let mut v: Vec<Input> = Vec::with_capacity(s.len() * 2);
    for u in s.encode_utf16() {
        v.push(unicode_event(u, false));
        v.push(unicode_event(u, true));
    }
    send(&v)
}

/// 退格 n 次。
pub fn backspace(n: usize) -> Result<()> {
    let mut v: Vec<Input> = Vec::with_capacity(n * 2);
    for _ in 0..n {
        v.push(vk_event(VK_BACK, false));
        v.push(vk_event(VK_BACK, true));
    }
    send(&v)
}

// ------------------------------------------------------------------ 上屏方式
//
// 为什么需要第二条路(2026-10-28 实测):目标窗口所在线程挂着中文/日文输入法时,
// **注入的字母会被输入法当成它自己的输入** —— 落进它的组字串,弹出候选面板,
// 程序一个字都收不到;中文汉字反倒不受影响(输入法不吃非字母)。
// 于是「说英文它就被吃掉 / 全删掉」。这不是模型的问题:同一段音频,识别原文是完整的。
//
// 输入法的状态读不到也改不了:跨进程 `ImmGetContext(目标窗口)` 返回 NULL;
// 用 `WM_INPUTLANGCHANGEREQUEST` 把窗口切到别的键盘布局、或者改 IMM32 的
// open/conversion 状态,输入法照样把字母收走。所以对这类窗口改走窗口消息通道
// (`WM_CHAR` + 退格):消息不经过键盘那条链,输入法看不到,
// 实测在经典文本控件上「无焦点也能完整落字 + 退格照常」。
// (2027-01-02 起由 `PostMessageW` 改用 `SendMessageTimeoutW`,彻底消除异步队列重排。)
//
// 2026-10-30 补:Qt 窗口是同一类现场(`class_needs_message_channel` 的 `qt*`),
// 微信 4.x = `Weixin.exe` / `Qt51514QWindowIcon` 实测:
//   SendInput 的 `helloTOKENabc` → 输入框**一个字符都没有**(字母全进了水杉输入法的
//   候选面板,用户截图里就是「O'K → 哦*/欧*/噢*」);剪贴板读回是空的。
//   同一窗口同步投递 `WM_CHAR` → 逐字落地 `helloTOKENabc`;
//   `WM_KEYDOWN/UP VK_BACK` ×3 → `helloTOKEN`(退格认);中文混英文也一字不差。
//
// 2026-11-01 改:`auto` 从此**只看「目标线程挂不挂输入法」**,不再要求窗口类名落在
// 白名单里(`class_needs_message_channel` 降级为诊断参考)。用户实测:在一个**不在白名单**的
// 窗口里,说出的英文词(`bug`)被该窗口线程挂着的输入法当成它自己的输入吃掉 —— 用户看到
// "输入法跳到候选面板",后半句直接没了。这正是白名单策略的老毛病:**漏一个程序就丢一次字,
// 而丢字是静默的**(用户看不到报错,只看到字没了)。相比之下"换通道在个别窗口可能不适用"
// 是次要风险,而且有逃生门(`off:<exe>` / `keys`)兜。每句开始时选定一次通道,
// **句中途不换**(混发两条通道会乱序,见 `type_text_with`)。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyMode {
    /// SendInput + KEYEVENTF_UNICODE(默认路径,绝大多数窗口都对)
    Keys,
    /// 走窗口消息、**照常流式**:字符用 `SendMessageTimeout(WM_CHAR)` 同步投递,退格用
    /// `SendMessageTimeout(WM_KEYDOWN/UP, VK_BACK)`(经典 `Edit` 用 `WM_CHAR(0x08)`),逐条等窗口过程处理完再发下一条,避免 Chromium/Electron 对 `PostMessage` 重排。
    WmChar(isize),
    /// 走窗口消息、**整句一次投递**(不流式):给「连消息里的退格都不认」的程序兜底。
    /// 代价是松手才出字,但没有退格就不存在「记账 vs 屏幕」的偏差。
    WmCharFinal(isize),
    /// **Pebrel 控制面**:一个按键都不发。整句塞进它自己的组合态缓冲层
    /// (`pane.compose` 的 preedit,可无限次整体替换),定稿时才作为一次写入提交给
    /// PTY。见 `crate::pebrel`。
    Pebrel,
    /// **TSF 组合态**:一个按键都不发。文本走命名管道交给目标进程里的 TSF 薄壳
    /// (`crates/ouuutput-tsf`),由它写进那个应用的编辑上下文。见 `crate::tsf`。
    /// 它和 `Pebrel` 是同一个形状(**整体替换 + 一次提交**),只是传输层不同。
    Tsf,
}

impl KeyMode {
    /// 走窗口消息(不管流不流式)
    pub fn is_wmchar(self) -> bool {
        matches!(self, KeyMode::WmChar(_) | KeyMode::WmCharFinal(_))
    }
    /// 只允许定稿时整句投递
    pub fn is_final_only(self) -> bool {
        matches!(self, KeyMode::WmCharFinal(_))
    }
    /// 走组合态(不产生按键):Pebrel 控制面,或 TSF 薄壳。
    pub fn is_compose(self) -> bool {
        matches!(self, KeyMode::Pebrel | KeyMode::Tsf)
    }
}

/// 日志用:当前方式打在哪个窗口上。
pub fn describe_target(mode: KeyMode) -> String {
    match mode {
        KeyMode::Keys => "键盘注入".to_string(),
        KeyMode::WmChar(h) => format!("消息通道 {}", target::describe(h)),
        KeyMode::WmCharFinal(h) => format!("消息通道(整句一次){}", target::describe(h)),
        KeyMode::Pebrel => "Pebrel 控制面(组合态缓冲层)".to_string(),
        KeyMode::Tsf => "TSF 组合态(写进应用的编辑上下文)".to_string(),
    }
}

/// 该给这个窗口用哪种上屏方式。纯函数,好测。
///
/// `policy` 是配置里的 `ime_wmchar`,写法:
///   `off` / `keys`            —— 永远走键盘注入(老行为)
///   `on`  / `wmchar`          —— 永远走 WM_CHAR(拿不到窗口句柄时退回键盘)
///   `on:pebrel.exe,zed.exe`   —— **只对这几个程序**走消息通道(流式)
///   `off:some.exe`            —— 这几个程序永远走键盘注入
///   `nostream[:<exe>,...]`    —— 走消息通道但**整句一次投递**(连消息退格都不认的程序用)
///   `pebrel[:<exe>,...]`      —— 走 Pebrel 控制面的**组合态缓冲层**(一个按键都不发)。
///                               端点在本机只有一份,所以不写名单时只对 Pebrel 自己的
///                               程序名(pebrel.exe / nebula.exe)生效。
///   `auto`(默认,等于没写)   —— **只要目标窗口所在线程挂着输入法(IME)** 就走 WM_CHAR。
///
/// `auto` 为什么不再看窗口类名(2026-11-01 改,现场见 §上屏方式那段的注释):
/// 字母被输入法吃掉是**静默丢字** —— 用户看到的是"输入法跳到候选面板"、后半句直接没了,
/// 而不是一次可见的报错;比"换通道可能在个别窗口不适用"严重得多。窗口类名白名单
/// (`class_needs_message_channel`)是事后补的坑:每上一个新程序就得再踩一次同样的现场
/// (`bug` 被吃掉),而漏掉的代价是**用户看不见的丢字**。所以改成按线程挂不挂 IME 一刀切,
/// 用逃生门(`off:<exe>` / `keys`)给确实不适用的程序留后路,而不是靠"猜哪些窗口要换"。
///
/// **名单是「覆盖」而不是「开关」**:名单形式只改名单里那几个程序怎么走,
/// 名单外的窗口一律按 `auto` 判 —— 把兜底一起关掉是最隐形的坑
/// (2026-10-30:配置写成 `ime_wmchar = pebrel` 之后,微信里的英文又被输入法吃掉,
/// 根因就是这个「名单外走键盘」把 auto 兜底顺手关了)。
///
/// `exe` 是目标进程的可执行文件名(小写,含 `.exe`),用来匹配名单。
pub fn decide_key_mode(
    policy: &str,
    hwnd: isize,
    thread_has_ime: bool,
    exe: &str,
    // 焦点窗口所在进程里**我们的 TSF 薄壳是不是活的**(端点能不能等到)。
    // 这一条本身就是"该不该走 TSF"的判据:薄壳只在 TSF 把我们激活时才有端点。
    tsf_available: bool,
) -> KeyMode {
    let exe = exe.to_ascii_lowercase();
    let (head, list) = match policy.split_once(':') {
        Some((h, l)) => (h.trim(), l.trim()),
        None => (policy.trim(), ""),
    };
    let listed = |list: &str| -> bool {
        list.split(',')
            .map(|x| x.trim().to_ascii_lowercase())
            .any(|x| !x.is_empty() && x == exe)
    };
    let only_listed = !list.is_empty();
    let wmchar = |yes: bool| {
        if yes && hwnd != 0 {
            KeyMode::WmChar(hwnd)
        } else {
            KeyMode::Keys
        }
    };
    let wmchar_final = |yes: bool| {
        if yes && hwnd != 0 {
            KeyMode::WmCharFinal(hwnd)
        } else {
            KeyMode::Keys
        }
    };
    // `auto` 的判据:**只看目标线程挂不挂输入法**。名单外的窗口按它判。
    // 窗口类名白名单(`class_needs_message_channel`)已**不再是判据** —— 见上面 `auto`
    // 那条 doc:白名单漏一个程序就是一次静默丢字,而"换通道在个别窗口不适用"要轻得多。
    let auto_mode = || wmchar(thread_has_ime);
    match head {
        "nostream" | "final" => {
            if !only_listed || listed(list) {
                wmchar_final(true)
            } else {
                auto_mode()
            }
        }
        "pebrel" | "compose" => {
            // 组合态那条路走的是 Pebrel 的控制面(发现文件只有一份),所以「不写名单」
            // = 只对 Pebrel 自己的程序名生效,而不是「对所有窗口生效」。
            // 名单外**不换控制面**(静默把别的程序的文本塞进它的缓冲层是最难查的错误),
            // 但也**不再一律走键盘** —— 按 auto 判,否则就是「配了 pebrel 之后
            // 微信里的英文又被输入法吃掉」。
            const PEBREL_EXES: [&str; 2] = ["pebrel.exe", "nebula.exe"];
            let want = if only_listed { listed(list) } else { PEBREL_EXES.contains(&exe.as_str()) };
            if want {
                KeyMode::Pebrel
            } else {
                auto_mode()
            }
        }
        "off" | "keys" | "input" => {
            // `off:foo.exe`:名单里的程序永远走键盘;名单外的按 auto,免得把兜底关掉
            if only_listed && !listed(list) {
                auto_mode()
            } else {
                KeyMode::Keys
            }
        }
        "tsf" => {
            // 名单外**不换**(和 pebrel 同一个道理:静默把别的程序的文本塞进它的编辑上下文
            // 是最难查的错误)。不写名单时靠 `tsf_available` 自己收窄 ——
            // 只有"我们真的被那个进程激活了"才会走这条。
            let want = if only_listed { listed(list) } else { true };
            if want && tsf_available {
                KeyMode::Tsf
            } else {
                auto_mode()
            }
        }
        "on" | "wmchar" => {
            if !only_listed || listed(list) {
                wmchar(true)
            } else {
                auto_mode()
            }
        }
        _ => {
            // auto(以及任何写错的值):输入法 + 那类文本面才换;
            // 带名单时**只有名单里的程序**吃这条规则(写 `auto:foo.exe` 就是在收紧它)
            let allow = !only_listed || listed(list);
            if allow {
                auto_mode()
            } else {
                KeyMode::Keys
            }
        }
    }
}

/// 窗口类名 → 「输入法会吃掉注入字母、要走 WM_CHAR」的那类文本面。纯函数,好测。
///
/// ⚠️ **仅供探针/诊断参考,已不再是 `auto` 的判据**(2026-11-01 起 `auto` 只看
/// 目标线程挂不挂输入法 —— 理由见 `decide_key_mode` 的 `auto` 那条 doc)。
/// 保留它是因为"哪些类在真机上确实吃过字母"仍是有用的现场记录,探针/日志要按它分类。
///
/// 记过的两类(都是**在真机上实测过**字母被吃掉 + WM_CHAR 能落字的):
///   - `*edit*`:经典文本控件(Edit / RichEdit / RichEdit20W...);
///   - `qt*`    :Qt 窗口(Qt5/Qt6 的 `QWindow`,微信 4.x 就是 `Qt51514QWindowIcon`)。
///
/// 想对某个具体程序强开/强关,用配置里的名单形式(如 `ime_wmchar = off:foo.exe`)。
pub fn class_needs_message_channel(class: &str) -> bool {
    let c = class.to_ascii_lowercase();
    c.contains("edit") || c.starts_with("qt")
}

#[cfg(windows)]
mod target {
    use super::KeyMode;

    use crate::win32_ffi::{GetGUIThreadInfo, GuiThreadInfo};

    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetClassNameW(hwnd: isize, buf: *mut u16, max: i32) -> i32;
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn IsWindowEnabled(hwnd: isize) -> i32;
        fn IsWindowUnicode(hwnd: isize) -> i32;
        fn GetAsyncKeyState(vkey: i32) -> i16;
        fn GetAncestor(hwnd: isize, ga_flags: u32) -> isize;
    }

    pub fn root_ancestor(hwnd: isize) -> isize {
        if hwnd == 0 {
            return 0;
        }
        let r = unsafe { GetAncestor(hwnd, 2) }; // GA_ROOT
        if r != 0 { r } else { hwnd }
    }

    #[link(name = "imm32")]
    extern "system" {
        fn ImmIsIME(hkl: isize) -> i32;
    }

    /// 目标窗口所在线程挂的是不是输入法(IME)。
    fn thread_uses_ime(hwnd: isize) -> bool {
        if hwnd == 0 {
            return false;
        }
        let tid = unsafe { GetWindowThreadProcessId(hwnd, std::ptr::null_mut()) };
        if tid == 0 {
            return false;
        }
        let hkl = unsafe { GetKeyboardLayout(tid as u32) };
        hkl != 0 && unsafe { ImmIsIME(hkl) } != 0
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetKeyboardLayout(id_thread: u32) -> isize;
    }

    /// 目标窗口所属进程的可执行文件名(小写,含 `.exe`);拿不到就空串。
    pub fn exe_name(hwnd: isize) -> String {
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
            fn QueryFullProcessImageNameW(h: isize, flags: u32, buf: *mut u16, size: *mut u32) -> i32;
            fn CloseHandle(h: isize) -> i32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        if hwnd == 0 {
            return String::new();
        }
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == 0 {
            return String::new();
        }
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h == 0 {
            return String::new();
        }
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size) };
        unsafe { CloseHandle(h) };
        if ok == 0 {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        path.rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
    }

    pub fn pid_of_window(hwnd: isize) -> u32 {
        if hwnd == 0 {
            return 0;
        }
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        pid
    }

    pub fn is_window_enabled_and_unicode(hwnd: isize) -> (bool, bool) {
        if hwnd == 0 || unsafe { super::IsWindow(hwnd) } == 0 {
            return (false, false);
        }
        let enabled = unsafe { IsWindowEnabled(hwnd) } != 0;
        let unicode = unsafe { IsWindowUnicode(hwnd) } != 0;
        (enabled, unicode)
    }

    pub fn control_style(hwnd: isize) -> i32 {
        if hwnd == 0 || unsafe { super::IsWindow(hwnd) } == 0 {
            return 0;
        }
        unsafe { GetWindowLongW(hwnd, -16) }
    }

    pub fn modifiers_down() -> bool {
        const VKS: [i32; 5] = [0x10, 0x11, 0x12, 0x5B, 0x5C]; // Shift, Ctrl, Alt, LWin, RWin
        VKS.iter()
            .any(|&vk| (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0)
    }

    /// 前台窗口所属进程 pid(拿不到就 0)。
    pub fn focused_pid() -> u32 {
        let hwnd = focused_hwnd();
        if hwnd == 0 {
            return 0;
        }
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        pid
    }

    /// 焦点控件(拿不到就退回前台窗口)。
    pub fn focused_hwnd() -> isize {
        // 【回归/诊断专用】`OUUUTPUT_DIAG_TARGET_HWND=0x…` 直接指定目标窗口。
        //
        // 为什么需要:私有桌面(自动化测试用的那种)上**谁都抢不到前台** ——
        // `SetForegroundWindow` 返回 0,于是 `GetForegroundWindow()` 也是 0,
        // 上屏方式按"没有目标"退化成 SendInput,而 SendInput 在非交互桌面上
        // 事件全被丢(实测 0/6)。要给"worker + 上屏算术"整条链路做无人值守回归,
        // 只能把目标窗口显式给出来。
        if let Some(h) = std::env::var("OUUUTPUT_DIAG_TARGET_HWND").ok().and_then(|v| {
            let v = v.trim().to_string();
            match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
                Some(hex) => isize::from_str_radix(hex, 16).ok(),
                None => v.parse::<isize>().ok(),
            }
        }) {
            if h != 0 {
                return h;
            }
        }
        let mut info: GuiThreadInfo = unsafe { std::mem::zeroed() };
        info.cb_size = std::mem::size_of::<GuiThreadInfo>() as u32;
        if unsafe { GetGUIThreadInfo(0, &mut info) } != 0 && info.hwnd_focus != 0 {
            return info.hwnd_focus;
        }
        if info.hwnd_active != 0 {
            return info.hwnd_active;
        }
        unsafe { GetForegroundWindow() }
    }

    pub fn class_name(hwnd: isize) -> String {
        if hwnd == 0 {
            return String::new();
        }
        let mut buf = [0u16; 128];
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        }
    }

    pub fn key_mode_for(policy: &str, hwnd: isize) -> KeyMode {
        // 只有策略里真写了 tsf 才去探端点 —— 别的策略下每句多一次系统调用是白花。
        let wants_tsf = policy.split(':').next().unwrap_or("").trim() == "tsf";
        let tsf_available =
            wants_tsf && crate::tsf::available(crate::tsf::pid_of_window(hwnd));
        super::decide_key_mode(
            policy,
            hwnd,
            thread_uses_ime(hwnd),
            &exe_name(hwnd),
            tsf_available,
        )
    }

    pub fn key_mode(policy: &str) -> KeyMode {
        key_mode_for(policy, focused_hwnd())
    }

    /// 只给日志用:一眼看出为什么走了 WM_CHAR。
    pub fn describe(hwnd: isize) -> String {
        if hwnd == 0 {
            return "无焦点窗口".into();
        }
        let mut buf = [0u16; 128];
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        let cls = if n > 0 { String::from_utf16_lossy(&buf[..n as usize]) } else { "?".into() };
        format!("{cls} 上有输入法,注入的字母会被它吃掉")
    }
}

#[cfg(not(windows))]
mod target {
    use super::KeyMode;
    pub fn focused_hwnd() -> isize {
        0
    }

    pub fn focused_pid() -> u32 {
        0
    }
    pub fn class_name(_hwnd: isize) -> String {
        String::new()
    }
    pub fn exe_name(_hwnd: isize) -> String {
        String::new()
    }
    pub fn key_mode_for(_policy: &str, _hwnd: isize) -> KeyMode {
        KeyMode::Keys
    }
    pub fn key_mode(_policy: &str) -> KeyMode {
        KeyMode::Keys
    }
    pub fn pid_of_window(_hwnd: isize) -> u32 {
        0
    }
    pub fn root_ancestor(hwnd: isize) -> isize {
        hwnd
    }
    pub fn is_window_enabled_and_unicode(_hwnd: isize) -> (bool, bool) {
        (false, false)
    }
    pub fn control_style(_hwnd: isize) -> i32 {
        0
    }
    pub fn modifiers_down() -> bool {
        false
    }
    pub fn describe(_hwnd: isize) -> String {
        String::new()
    }
}

pub use target::key_mode as target_key_mode;
pub use target::key_mode_for as target_key_mode_for;
/// 前台窗口所属进程 pid(拿不到就 0)。
pub fn focused_pid() -> u32 {
    target::focused_pid()
}

/// 目标窗口所属进程 pid(拿不到就 0)。
pub fn target_pid(hwnd: isize) -> u32 {
    target::pid_of_window(hwnd)
}

/// 使用已绑定的目标，不再重新定位焦点。
pub fn target_class(hwnd: isize) -> String {
    target::class_name(hwnd)
}

/// 使用已绑定的目标可执行文件名（小写含 `.exe`，拿不到返回空串）。
pub fn target_exe(hwnd: isize) -> String {
    target::exe_name(hwnd)
}

/// 返回 `(is_window_and_enabled, is_unicode)`。
pub fn is_window_enabled_and_unicode(hwnd: isize) -> (bool, bool) {
    target::is_window_enabled_and_unicode(hwnd)
}

/// 仅对经典 Win32 `Edit` / `RichEdit*` 检查 `ES_PASSWORD (0x20)`，避免非 Edit 控件低 16 位样式位误伤。
pub fn is_password_control_class_style(class: &str, style: i32) -> bool {
    crate::caretctx::supports_context(class) && (style & 0x0020) != 0
}

/// 仅对经典 Win32 `Edit` / `RichEdit*` 检查 `ES_READONLY (0x0800)`，避免非 Edit 控件低 16 位样式位误伤。
pub fn is_readonly_control_class_style(class: &str, style: i32) -> bool {
    crate::caretctx::supports_context(class) && (style & 0x0800) != 0
}

pub fn is_password_control(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let class = target_class(hwnd);
    is_password_control_class_style(&class, target::control_style(hwnd))
}

pub fn is_readonly_control(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let class = target_class(hwnd);
    is_readonly_control_class_style(&class, target::control_style(hwnd))
}

/// 检查 Ctrl / Shift / Alt / Win 修饰键当前是否被按下。
pub fn modifiers_down() -> bool {
    target::modifiers_down()
}

/// 焦点窗口(拿不到就 0)。给探针/日志用 —— 上屏方式就是按它决定的。
pub fn focused_window() -> isize {
    target::focused_hwnd()
}

/// 关闭托盘菜单后系统瞬态焦点可能短暂落在菜单自身、托盘或桌面零句柄上。
pub fn is_transient_tray_window(hwnd: isize) -> bool {
    if hwnd == 0 || crate::tray_menu::is_menu_hwnd(hwnd) || crate::tray::is_tray_hwnd(hwnd) {
        return true;
    }
    let root = target::root_ancestor(hwnd);
    let cls = target_class(root);
    matches!(
        cls.as_str(),
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlSink"
    )
}

/// 默认终端类排除名单（唯一默认归入 Tier 3 仅 HUD 建议的软件分类）。
pub const DEFAULT_TERMINAL_EXES: &[&str] = &[
    "windowsterminal.exe",
    "wt.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "conhost.exe",
    "openconsole.exe",
    "mintty.exe",
    "alacritty.exe",
    "wezterm.exe",
    "wezterm-gui.exe",
    "kitty.exe",
    "git-bash.exe",
    "bash.exe",
    "tabby.exe",
    "hyper.exe",
    "mobaxterm.exe",
    "xshell.exe",
    "putty.exe",
    "warp.exe",
    "pebrel.exe",
    "nebula.exe",
];

pub const DEFAULT_CONSOLE_CLASSES: &[&str] = &[
    "consolewindowclass",
    "cascadia_hosting_window_class",
];

/// 判断进程名（小写含 `.exe`）是否命中用户配置的进程名单（兼容手写配置漏 `.exe` 后缀）。
pub fn exe_matches_list(exe: &str, list: &[String]) -> bool {
    let e = exe.trim().to_ascii_lowercase();
    if e.is_empty() {
        return false;
    }
    let stem = e.strip_suffix(".exe").unwrap_or(&e);
    list.iter().any(|item| {
        let it = item.trim().to_ascii_lowercase();
        !it.is_empty() && (it == e || it == stem || format!("{it}.exe") == e)
    })
}

pub fn is_terminal_target(exe: &str, class: &str) -> bool {
    let e = exe.trim().to_ascii_lowercase();
    if DEFAULT_TERMINAL_EXES.iter().any(|&t| t == e) {
        return true;
    }
    let c = class.trim().to_ascii_lowercase();
    DEFAULT_CONSOLE_CLASSES.iter().any(|&tc| tc == c)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostRewriteTier {
    Tier1Verified,
    Tier2Blind,
    Tier3HudOnly,
}

#[allow(clippy::too_many_arguments)]
pub fn classify_post_rewrite_tier(
    post_rewrite_mode: &str,
    mode: KeyMode,
    hwnd: isize,
    exe: &str,
    class: &str,
    enabled: bool,
    unicode: bool,
    password: bool,
    readonly: bool,
    exclude_list: &[String],
) -> PostRewriteTier {
    if !post_rewrite_mode.eq_ignore_ascii_case("auto") {
        return PostRewriteTier::Tier3HudOnly;
    }
    if hwnd == 0 || !enabled || password || readonly {
        return PostRewriteTier::Tier3HudOnly;
    }
    let channel_ok = matches!(mode, KeyMode::Keys)
        || matches!(mode, KeyMode::WmChar(h) if h != 0 && h == hwnd);
    if !channel_ok {
        return PostRewriteTier::Tier3HudOnly;
    }
    if is_terminal_target(exe, class) || exe_matches_list(exe, exclude_list) {
        return PostRewriteTier::Tier3HudOnly;
    }
    if crate::caretctx::supports_context(class) {
        if unicode {
            return PostRewriteTier::Tier1Verified;
        }
        // ANSI Edit uses MBCS byte offsets in EM_GETSEL/EM_SETSEL; never risk corrupting CJK.
        return PostRewriteTier::Tier3HudOnly;
    }
    // Elevated / protected processes where OpenProcess fails produce empty exe name: never blind-backspace.
    if exe.trim().is_empty() {
        return PostRewriteTier::Tier3HudOnly;
    }
    PostRewriteTier::Tier2Blind
}

pub fn classify_post_rewrite_hwnd(
    post_rewrite_mode: &str,
    mode: KeyMode,
    hwnd: isize,
    exclude_list: &[String],
) -> PostRewriteTier {
    if hwnd == 0 {
        return PostRewriteTier::Tier3HudOnly;
    }
    let exe = target_exe(hwnd);
    let class = target_class(hwnd);
    let (enabled, unicode) = is_window_enabled_and_unicode(hwnd);
    let style = target::control_style(hwnd);
    let password = is_password_control_class_style(&class, style);
    let readonly = is_readonly_control_class_style(&class, style);
    classify_post_rewrite_tier(
        post_rewrite_mode,
        mode,
        hwnd,
        &exe,
        &class,
        enabled,
        unicode,
        password,
        readonly,
        exclude_list,
    )
}

/// 检查待退格后缀是否含不适合盲退格的字符（换行、非 BMP emoji、ZWJ、变体选择符、组合附加符）。
pub fn has_unsafe_backspace_char(s: &str) -> bool {
    s.chars().any(|c| {
        let u = c as u32;
        matches!(c, '\n' | '\r')
            || u > 0xFFFF
            || matches!(u, 0x200D | 0xFE00..=0xFE0F | 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
    })
}

fn char_edit_distance(a: &[char], b: &[char]) -> usize {
    let mut start = 0;
    while start < a.len() && start < b.len() && a[start] == b[start] {
        start += 1;
    }
    let mut a_end = a.len();
    let mut b_end = b.len();
    while a_end > start && b_end > start && a[a_end - 1] == b[b_end - 1] {
        a_end -= 1;
        b_end -= 1;
    }
    let s = &a[start..a_end];
    let t = &b[start..b_end];
    if s.is_empty() {
        return t.len();
    }
    if t.is_empty() {
        return s.len();
    }
    if s.len().saturating_mul(t.len()) > 16_384 {
        return s.len().max(t.len());
    }
    let (short, long) = if s.len() <= t.len() { (s, t) } else { (t, s) };
    let mut prev: Vec<usize> = (0..=short.len()).collect();
    let mut curr: Vec<usize> = vec![0; short.len() + 1];
    for &lc in long {
        curr[0] = prev[0] + 1;
        for (j, &sc) in short.iter().enumerate() {
            let cost = usize::from(lc != sc);
            curr[j + 1] = (curr[j] + 1)
                .min(prev[j + 1] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[short.len()]
}

/// 校验 Tier 2 退格预算与安全字符边界。
/// `max_bs` 约束实际盲退格总字数；`max_ratio` 约束实际改动比例（字符级编辑距离 ÷ 原句字数），
/// 避免句子超过 8 字时仅改句首一两字却因公共前缀归零而被误判为「改动 100%」。
pub fn check_tier2_budget(
    base_injected: &str,
    deleted: &str,
    inserted: &str,
    max_bs: usize,
    max_ratio: f64,
) -> std::result::Result<(), &'static str> {
    if has_unsafe_backspace_char(deleted) {
        return Err("cancelled_special_char");
    }
    let del_chars = deleted.chars().count();
    if del_chars > max_bs {
        return Err("cancelled_budget");
    }
    let base_chars = base_injected.chars().count();
    if base_chars > 8 {
        let ins_chars = inserted.chars().count();
        // Exact Levenshtein lower bound rejects wild expansions in O(1) without allocating DP buffers.
        if (del_chars.abs_diff(ins_chars) as f64 / base_chars as f64) > max_ratio {
            return Err("cancelled_budget");
        }
        let del_vec: Vec<char> = deleted.chars().collect();
        let ins_vec: Vec<char> = inserted.chars().collect();
        if (char_edit_distance(&del_vec, &ins_vec) as f64 / base_chars as f64) > max_ratio {
            return Err("cancelled_budget");
        }
    }
    Ok(())
}

/// 构造单次原子 `SendInput` 退格 + 文本替换事件数组（便于单测与生产共享）。
fn build_replace_inputs(bs: usize, insert: &str) -> Vec<Input> {
    let mut v: Vec<Input> = Vec::with_capacity(bs * 2 + insert.len() * 2);
    for _ in 0..bs {
        v.push(vk_event(VK_BACK, false));
        v.push(vk_event(VK_BACK, true));
    }
    for u in insert.encode_utf16() {
        v.push(unicode_event(u, false));
        v.push(unicode_event(u, true));
    }
    v
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostPatchOutcome {
    Patched,
    CancelledBeforeWrite,
    Uncertain,
}

/// Tier 2 `KeyMode::Keys` 原子批量替换（全部守卫在单次 `SendInput` 之前完成，绝不重试）。
pub fn send_replace_keys(
    hwnd: isize,
    user_epoch: u64,
    key_epoch: u64,
    trigger_epoch: u64,
    bs: usize,
    insert: &str,
) -> PostPatchOutcome {
    if hwnd == 0
        || focused_window() != hwnd
        || crate::hotkey::user_epoch() != user_epoch
        || crate::hotkey::key_epoch() != key_epoch
        || crate::hotkey::trigger_epoch() != trigger_epoch
        || modifiers_down()
    {
        return PostPatchOutcome::CancelledBeforeWrite;
    }
    let inputs = build_replace_inputs(bs, insert);
    match send(&inputs) {
        Ok(()) => PostPatchOutcome::Patched,
        Err(_) => PostPatchOutcome::Uncertain,
    }
}

/// Tier 2 `KeyMode::WmChar` 原地替换：全链路经 `SendMessageTimeoutW` 同步顺序投递，消除异步队列重排；仅 Qt 窗口在退格后留 15ms 沉淀。
pub fn post_replace_wmchar(
    hwnd: isize,
    user_epoch: u64,
    key_epoch: u64,
    trigger_epoch: u64,
    bs: usize,
    insert: &str,
) -> PostPatchOutcome {
    if hwnd == 0
        || focused_window() != hwnd
        || crate::hotkey::user_epoch() != user_epoch
        || crate::hotkey::key_epoch() != key_epoch
        || crate::hotkey::trigger_epoch() != trigger_epoch
        || modifiers_down()
    {
        return PostPatchOutcome::CancelledBeforeWrite;
    }
    let mut wrote_any = false;
    if bs > 0 {
        match post_backspace_checked(
            hwnd,
            bs,
            Some(user_epoch),
            Some(key_epoch),
            Some(trigger_epoch),
            true,
            &mut wrote_any,
        ) {
            Ok(()) => {}
            Err(_) if !wrote_any => return PostPatchOutcome::CancelledBeforeWrite,
            Err(_) => return PostPatchOutcome::Uncertain,
        }
    }
    if !insert.is_empty() {
        match post_chars_checked(
            hwnd,
            insert,
            user_epoch,
            Some(key_epoch),
            Some(trigger_epoch),
            true,
            &mut wrote_any,
        ) {
            Ok(()) => {}
            Err(_) if !wrote_any => return PostPatchOutcome::CancelledBeforeWrite,
            Err(_) => return PostPatchOutcome::Uncertain,
        }
    }
    PostPatchOutcome::Patched
}

/// 与 `StreamWriter::want` 同源的前后空格格式化函数，确保贴后改写 diff 基线零偏差。
pub fn format_injection(prefix: &str, trailing_space: bool, target: &str, final_tail: bool) -> String {
    if target.is_empty() {
        return String::new();
    }
    let number = is_bare_number(target);
    let mut s = if prefix.is_empty()
        || number
        || (prefix == " " && target.starts_with(char::is_whitespace))
    {
        target.to_string()
    } else {
        format!("{prefix}{target}")
    };
    if final_tail && trailing_space && !s.ends_with(char::is_whitespace) && !number {
        s.push(' ');
    }
    s
}

/// 按当前方式打一段文本。
///
/// WM_CHAR 模式下**整段都走消息**:不能一半走消息、一半走键盘。
/// 这两条通道在系统里的处理时机不一样(SendInput 要过输入子系统,窗口消息直达
/// 目标 WndProc),混着发**先后顺序不保证** —— 真机上表现为字母插到汉字中间
/// (`说到TOKEN` 变成 `说TO到 说TOKE到N`)。所以选定一条路就一条路走到底。
pub(crate) fn type_text_with(mode: KeyMode, s: &str, hwnd: isize, epoch: u64) -> Result<()> {
    match mode {
        KeyMode::Keys => {
            if hwnd != 0 {
                anyhow::ensure!(
                    crate::hotkey::user_epoch() == epoch && focused_window() == hwnd,
                    "输入状态已改变，停止发送按键"
                );
            }
            type_text(s)
        }
        // 消息通道:整段都走消息(两条通道抢顺序会把字母插到汉字中间,所以不混)
        KeyMode::WmChar(h) | KeyMode::WmCharFinal(h) => post_chars(h, s, epoch),
        // 组合态不发按键:文本走 `pane.compose`。走到这里说明模式/传输层接线错了,
        // 宁可明确报错,也不要静默退化成键盘注入(那正是这条模式要避开的失败)。
        KeyMode::Pebrel => anyhow::bail!("Pebrel 组合态不走按键通道"),
        KeyMode::Tsf => anyhow::bail!("TSF 组合态不走按键通道"),
    }
}

/// 退格通道（仅用于显式 `--stream` / `selftest` / 托盘手动「收回上一句」；默认 HUD 模式从不调用）。
fn backspace_with(mode: KeyMode, n: usize, hwnd: isize, epoch: Option<u64>) -> Result<()> {
    if n == 0 {
        return Ok(());
    }
    match mode {
        KeyMode::Keys => {
            if hwnd != 0 {
                anyhow::ensure!(focused_window() == hwnd, "焦点已改变，停止退格");
            }
            if let Some(ep) = epoch {
                anyhow::ensure!(crate::hotkey::user_epoch() == ep, "检测到手工输入，停止退格");
            }
            backspace(n)
        }
        KeyMode::WmChar(h) | KeyMode::WmCharFinal(h) => post_backspace(h, n, epoch),
        KeyMode::Pebrel | KeyMode::Tsf => anyhow::bail!("组合态不支持退格通道"),
    }
}

/// 托盘手动「收回上一句」：仅当焦点仍在原窗口时按原通道退格指定字数。
pub fn undo_chars(mode: KeyMode, n: usize, hwnd: isize) -> Result<()> {
    anyhow::ensure!(hwnd != 0 && focused_window() == hwnd, "焦点已改变");
    backspace_with(mode, n, hwnd, None)
}

/// Legacy probe & classic Edit backspace flavor check.
pub fn class_backspace_as_char(class: &str) -> bool {
    let c = class.to_ascii_lowercase();
    // RichEdit 一族自己处理按键消息(`richedit` 里也含 `edit`,必须先挡掉)。
    if c.contains("richedit") {
        return false;
    }
    c.contains("edit")
}

/// Qt 窗口（`Qt5*` / `Qt6*`）在退格后需要短沉淀，否则紧随其后的首字可能被丢掉。
pub fn class_needs_backspace_settle(class: &str) -> bool {
    class.trim().to_ascii_lowercase().starts_with("qt")
}

const VK_BACK_DOWN_LPARAM: isize = 1 | (0x0E << 16);
const VK_BACK_UP_LPARAM: isize = (1u32 | (0x0E << 16) | (1u32 << 30) | (1u32 << 31)) as isize;
#[cfg(windows)]
const WMCHAR_MSG_TIMEOUT_MS: u32 = 250;
#[cfg(windows)]
const WMCHAR_QT_BACKSPACE_SETTLE: std::time::Duration = std::time::Duration::from_millis(15);

#[cfg(windows)]
fn send_window_msg(hwnd: isize, msg: u32, wparam: usize, lparam: isize, what: &str) -> Result<()> {
    const SMTO_ABORTIFHUNG: u32 = 0x0002;
    let mut out: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            msg,
            wparam,
            lparam,
            SMTO_ABORTIFHUNG,
            WMCHAR_MSG_TIMEOUT_MS,
            &mut out,
        )
    };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        let alive = unsafe { IsWindow(hwnd) } != 0;
        anyhow::bail!(
            "SendMessageTimeout({what}) 失败:窗口句柄 {hwnd:#x} win32_err={err} 句柄有效={alive}"
        );
    }
    Ok(())
}

/// Stop dispatch if the user changes the input target mid-string.
#[cfg(windows)]
fn post_chars(hwnd: isize, s: &str, epoch: u64) -> Result<()> {
    let mut wrote = false;
    post_chars_checked(hwnd, s, epoch, None, None, false, &mut wrote)
}

#[cfg(windows)]
fn msg_guard_ok(
    hwnd: isize,
    epoch: Option<u64>,
    key_ep: Option<u64>,
    trigger_ep: Option<u64>,
    check_mods: bool,
) -> bool {
    let user_ok = epoch.is_none_or(|ep| crate::hotkey::user_epoch() == ep);
    let key_ok = key_ep.is_none_or(|ke| crate::hotkey::key_epoch() == ke);
    let trig_ok = trigger_ep.is_none_or(|te| crate::hotkey::trigger_epoch() == te);
    let mods_ok = !check_mods || !modifiers_down();
    user_ok && key_ok && trig_ok && mods_ok && focused_window() == hwnd
}

#[cfg(windows)]
fn post_chars_checked(
    hwnd: isize,
    s: &str,
    epoch: u64,
    key_ep: Option<u64>,
    trigger_ep: Option<u64>,
    check_mods: bool,
    wrote_any: &mut bool,
) -> Result<()> {
    const WM_CHAR: u32 = 0x0102;
    if hwnd == 0 {
        return Ok(());
    }
    let mut unit_buf = [0u16; 2];
    for ch in s.chars() {
        anyhow::ensure!(
            msg_guard_ok(hwnd, Some(epoch), key_ep, trigger_ep, check_mods),
            "输入状态已改变，停止发送消息"
        );
        *wrote_any = true;
        // Keep UTF-16 surrogate pairs together so a mid-string interruption never leaves an orphan high surrogate.
        for unit in ch.encode_utf16(&mut unit_buf) {
            send_window_msg(hwnd, WM_CHAR, *unit as usize, 0, "WM_CHAR")
                .map_err(|e| anyhow::anyhow!("{e} 字符={ch:?}"))?;
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn post_chars(_hwnd: isize, _s: &str, _epoch: u64) -> Result<()> {
    Ok(())
}

#[cfg(not(windows))]
fn post_chars_checked(
    _hwnd: isize,
    _s: &str,
    _epoch: u64,
    _key_ep: Option<u64>,
    _trigger_ep: Option<u64>,
    _check_mods: bool,
    _wrote_any: &mut bool,
) -> Result<()> {
    Ok(())
}

#[cfg(windows)]
fn post_backspace(hwnd: isize, n: usize, epoch: Option<u64>) -> Result<()> {
    let mut wrote = false;
    post_backspace_checked(hwnd, n, epoch, None, None, false, &mut wrote)
}

#[cfg(windows)]
fn post_backspace_checked(
    hwnd: isize,
    n: usize,
    epoch: Option<u64>,
    key_ep: Option<u64>,
    trigger_ep: Option<u64>,
    check_mods: bool,
    wrote_any: &mut bool,
) -> Result<()> {
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_KEYUP: u32 = 0x0101;
    const WM_CHAR: u32 = 0x0102;
    if hwnd == 0 || n == 0 {
        return Ok(());
    }
    let cls = target::class_name(hwnd);
    let as_char = class_backspace_as_char(&cls);
    let qt_settle = !as_char && class_needs_backspace_settle(&cls);
    for _ in 0..n {
        let msg = if epoch.is_some() {
            "输入状态已改变，停止发送退格"
        } else {
            "焦点已改变，停止发送退格"
        };
        anyhow::ensure!(
            msg_guard_ok(hwnd, epoch, key_ep, trigger_ep, check_mods),
            "{msg}"
        );
        *wrote_any = true;
        if as_char {
            send_window_msg(hwnd, WM_CHAR, VK_BACK as usize, 0, "WM_CHAR/VK_BACK")?;
        } else {
            send_window_msg(
                hwnd,
                WM_KEYDOWN,
                VK_BACK as usize,
                VK_BACK_DOWN_LPARAM,
                "WM_KEYDOWN/VK_BACK",
            )?;
            send_window_msg(
                hwnd,
                WM_KEYUP,
                VK_BACK as usize,
                VK_BACK_UP_LPARAM,
                "WM_KEYUP/VK_BACK",
            )?;
        }
    }
    if qt_settle {
        // Qt 窗口需要短沉淀，否则紧跟在退格后的第一个 WM_CHAR 会被吞掉。
        std::thread::sleep(WMCHAR_QT_BACKSPACE_SETTLE);
    }
    Ok(())
}

#[cfg(not(windows))]
fn post_backspace(_hwnd: isize, _n: usize, _epoch: Option<u64>) -> Result<()> {
    Ok(())
}

#[cfg(not(windows))]
fn post_backspace_checked(
    _hwnd: isize,
    _n: usize,
    _epoch: Option<u64>,
    _key_ep: Option<u64>,
    _trigger_ep: Option<u64>,
    _check_mods: bool,
    _wrote_any: &mut bool,
) -> Result<()> {
    Ok(())
}

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn SendMessageTimeoutW(
        hwnd: isize,
        msg: u32,
        wparam: usize,
        lparam: isize,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> isize;
    /// 报错时带上 win32 错误码 —— 只给一个句柄等于没给现场(2026-10-31 加)。
    fn IsWindow(hwnd: isize) -> i32;
}

#[cfg(not(windows))]
unsafe fn IsWindow(_h: isize) -> i32 { 0 }

#[cfg(not(windows))]
unsafe fn GetLastError() -> u32 { 0 }

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetLastError() -> u32;
}

fn is_bare_number(s: &str) -> bool {
    // Keep the sidecar's _is_bare_number contract, including decimals, IPs and prices.
    let body = s.strip_suffix('%').unwrap_or(s);
    body.split('.').all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()))
}

const BIG_RESYNC_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// 上屏写入器：默认（`enabled == false`）全程在临时 HUD 实时修订，松手定稿后一次性直投目标窗口；
/// 无需任何 UIA 控件核验，只要焦点仍在原窗口且未手工打断即可直接写入。
pub struct StreamWriter {
    injected: String,
    max_backspace: usize,
    enabled: bool,
    prefix: String,
    trailing_space: bool,
    mode: KeyMode,
    composer: Option<Box<dyn crate::pebrel::Composer>>,
    composed: String,
    pub typed_chars: usize,
    pub backspaces: usize,
    big_resync_at: Option<std::time::Instant>,
    committed: bool,
    capped: bool,
    stopped: bool,
    bound: Option<(isize, u64)>,
}

impl StreamWriter {
    pub fn new(max_backspace: usize, enabled: bool) -> Self {
        Self {
            injected: String::new(),
            max_backspace,
            enabled,
            prefix: String::new(),
            trailing_space: false,
            mode: KeyMode::Keys,
            composer: None,
            composed: String::new(),
            typed_chars: 0,
            backspaces: 0,
            big_resync_at: None,
            committed: false,
            capped: false,
            stopped: false,
            bound: None,
        }
    }
    pub fn set_prefix(&mut self, p: &str) {
        self.prefix = p.to_string();
    }
    pub fn prefix(&self) -> &str {
        &self.prefix
    }
    pub fn set_trailing_space(&mut self, on: bool) {
        self.trailing_space = on;
    }
    pub fn trailing_space(&self) -> bool {
        self.trailing_space
    }
    pub fn set_mode(&mut self, m: KeyMode) {
        self.mode = m;
    }
    pub fn mode(&self) -> KeyMode {
        self.mode
    }
    pub fn set_composer(&mut self, composer: Option<Box<dyn crate::pebrel::Composer>>) {
        self.composer = composer;
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn injected(&self) -> &str {
        &self.injected
    }
    pub fn stopped(&self) -> bool {
        self.stopped
    }
    pub fn final_only(&self) -> bool {
        !self.enabled || self.mode.is_final_only()
    }
    pub fn preview(&self) -> bool {
        self.stopped || self.final_only()
    }
    /// 记录本句按下热键时的目标窗口与物理输入代数；不做任何 UIA 控件校验。
    pub fn bind(&mut self, hwnd: isize, epoch: u64) -> Result<()> {
        anyhow::ensure!(
            self.injected.is_empty() && self.composed.is_empty() && !self.stopped,
            "上一句未收尾"
        );
        self.bound = Some((hwnd, epoch));
        let result = (|| {
            self.check_target()?;
            if let KeyMode::WmChar(h) | KeyMode::WmCharFinal(h) = self.mode {
                anyhow::ensure!(h == 0 || hwnd == h, "上屏通道指向旧目标");
            }
            Ok(())
        })();
        if result.is_err() {
            self.abandon();
        }
        result
    }
    fn check_target(&self) -> Result<()> {
        if let Some((hwnd, epoch)) = self.bound {
            anyhow::ensure!(
                hwnd != 0 && focused_window() == hwnd && crate::hotkey::user_epoch() == epoch,
                "焦点或光标已变化"
            );
        }
        Ok(())
    }
    pub fn abandon(&mut self) {
        self.stopped = true;
        self.composed.clear();
        self.composer = None;
    }
    pub fn commit_shown(&mut self) -> Result<()> {
        if self.stopped || self.committed {
            return Ok(());
        }
        if !self.mode.is_compose() {
            return Ok(());
        }
        if self.composed.is_empty() {
            return Ok(());
        }
        let shown = self.composed.clone();
        self.commit_preedit(shown)
    }
    fn commit_preedit(&mut self, want: String) -> Result<()> {
        self.committed = true;
        let result = self.check_target().and_then(|_| {
            self.composer
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("缺少组合态通道"))?
                .commit(&want)
        });
        if result.is_err() {
            self.abandon();
            return result;
        }
        self.composed.clear();
        self.typed_chars = want.chars().count();
        self.injected = want;
        Ok(())
    }
    pub fn reset(&mut self) -> Result<()> {
        let flushed = self.commit_shown();
        self.injected.clear();
        self.composed.clear();
        self.prefix.clear();
        self.trailing_space = false;
        self.big_resync_at = None;
        self.typed_chars = 0;
        self.backspaces = 0;
        self.committed = false;
        self.capped = false;
        self.stopped = false;
        self.bound = None;
        flushed
    }
    fn want(&self, target: &str, final_tail: bool) -> String {
        format_injection(&self.prefix, self.trailing_space, target, final_tail)
    }
    fn replace(&mut self, want: String, partial: bool, max_bs: usize) -> Result<()> {
        let cut = common_prefix(&self.injected, &want);
        let changed = self.injected[cut..].chars().count();
        if partial && changed > self.max_backspace {
            let now = std::time::Instant::now();
            if self
                .big_resync_at
                .is_some_and(|t| now.duration_since(t) < BIG_RESYNC_MIN_INTERVAL)
            {
                return Ok(());
            }
            self.big_resync_at = Some(now);
        }
        if !partial && changed > max_bs {
            return Ok(());
        }
        let null_sink = matches!(self.mode, KeyMode::WmChar(0) | KeyMode::WmCharFinal(0));
        if !null_sink {
            let (hwnd, epoch) = self.bound.unwrap_or((0, crate::hotkey::user_epoch()));
            if changed > 0 {
                backspace_with(self.mode, changed, hwnd, Some(epoch))?;
            }
            if cut < want.len() {
                type_text_with(self.mode, &want[cut..], hwnd, epoch)?;
            }
        }
        self.typed_chars += want[cut..].chars().count();
        self.backspaces += changed;
        self.injected = want;
        Ok(())
    }
    pub fn update(&mut self, target: &str) -> Result<()> {
        if self.committed
            || self.capped
            || self.stopped
            || self.final_only()
            || target.is_empty()
        {
            return Ok(());
        }
        let want = self.want(target, false);
        let result = (|| {
            self.check_target()?;
            anyhow::ensure!(valid_text(&want), "识别结果包含控制符或过长");
            if self.mode.is_compose() {
                if want != self.composed {
                    self.composer
                        .as_mut()
                        .ok_or_else(|| anyhow::anyhow!("缺少组合态通道"))?
                        .set(&want)?;
                    self.composed = want;
                }
            } else if want != self.injected {
                self.replace(want, true, self.max_backspace)?;
            }
            Ok(())
        })();
        if result.is_err() {
            self.abandon();
        }
        result
    }
    pub fn finalize_capped(&mut self, target: &str, max_bs: usize) -> Result<()> {
        if self.capped {
            return Ok(());
        }
        self.finish(target, max_bs, true)
    }
    pub fn finalize(&mut self, target: &str, max_bs: usize) -> Result<()> {
        self.finish(target, max_bs, false)
    }
    fn finish(&mut self, target: &str, max_bs: usize, cap: bool) -> Result<()> {
        if self.committed || self.stopped {
            return Ok(());
        }
        if target.is_empty() {
            return self.commit_shown();
        }
        let want = self.want(target, true);
        let result = (|| {
            self.check_target()?;
            anyhow::ensure!(valid_text(&want), "识别结果包含控制符或过长");
            if self.mode.is_compose() {
                return self.commit_preedit(want);
            }
            let one_shot = self.final_only();
            self.replace(want, false, max_bs)?;
            self.capped = cap;
            self.committed = !cap || one_shot;
            Ok(())
        })();
        if result.is_err() {
            self.abandon();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    fn common_prefix_chars(a: &str, b: &str) -> usize {
        a[..super::common_prefix(a, b)].chars().count()
    }
    /// 退格风味表(`backspace_with` 的那张表就是这几条量出来的结论)。
    #[test]
    fn backspace_flavor_by_class() {
        use super::class_backspace_as_char;
        // 经典控件:只认 WM_CHAR(0x08)
        assert!(class_backspace_as_char("Edit"));
        assert!(class_backspace_as_char("EDIT"));
        // RichEdit 一族:自己处理按键,且它的名字里也含 edit —— 必须先挡掉
        assert!(!class_backspace_as_char("RICHEDIT50W"));
        assert!(!class_backspace_as_char("RichEdit20W"));
        // Qt / 终端 / 浏览器那类:维持投 KEYDOWN/UP(各自真机量过或用的是别的通道)
        assert!(!class_backspace_as_char("Qt51514QWindowIcon"));
        assert!(!class_backspace_as_char("CASCADIA_HOSTING_WINDOW_CLASS"));
        assert!(!class_backspace_as_char("Chrome_WidgetWin_1"));
        assert!(!class_backspace_as_char(""));
    }

    #[test]
    fn post_rewrite_tier_classification_matches_user_scope() {
        let none: Vec<String> = Vec::new();
        // Tier 1: Unicode Edit / RichEdit (including Win11 Notepad RichEditD2DPT)
        assert_eq!(
            classify_post_rewrite_tier("auto", KeyMode::Keys, 1, "notepad.exe", "RichEditD2DPT", true, true, false, false, &none),
            PostRewriteTier::Tier1Verified
        );
        assert_eq!(
            classify_post_rewrite_tier("auto", KeyMode::WmChar(1), 1, "notepad.exe", "Edit", true, true, false, false, &none),
            PostRewriteTier::Tier1Verified
        );
        // ANSI Edit (IsWindowUnicode == 0) must drop to Tier 3.
        assert_eq!(
            classify_post_rewrite_tier("auto", KeyMode::Keys, 1, "legacy.exe", "Edit", true, false, false, false, &none),
            PostRewriteTier::Tier3HudOnly
        );
        // Tier 2: WeChat, browsers, Electron/Qt
        for (exe, cls, mode) in [
            ("weixin.exe", "Qt51514QWindowIcon", KeyMode::WmChar(7)),
            ("chrome.exe", "Chrome_WidgetWin_1", KeyMode::Keys),
            ("msedge.exe", "Chrome_WidgetWin_1", KeyMode::Keys),
            ("firefox.exe", "MozillaWindowClass", KeyMode::Keys),
            ("code.exe", "Chrome_WidgetWin_1", KeyMode::Keys),
        ] {
            assert_eq!(
                classify_post_rewrite_tier("auto", mode, 7, exe, cls, true, true, false, false, &none),
                PostRewriteTier::Tier2Blind,
                "expected Tier 2 for {exe}/{cls}"
            );
        }
        // Tier 3: terminals (including openconsole.exe and console classes), empty exe_name, non-backspacing modes, exclude list, hud mode
        for (exe, cls, mode) in [
            ("windowsterminal.exe", "CASCADIA_HOSTING_WINDOW_CLASS", KeyMode::Keys),
            ("openconsole.exe", "ConsoleWindowClass", KeyMode::Keys),
            ("custom-host.exe", "ConsoleWindowClass", KeyMode::Keys),
            ("pwsh.exe", "PseudoConsoleWindow", KeyMode::Keys),
            ("", "Chrome_WidgetWin_1", KeyMode::Keys), // elevated/unreadable process
            ("chrome.exe", "Chrome_WidgetWin_1", KeyMode::WmCharFinal(7)),
            ("chrome.exe", "Chrome_WidgetWin_1", KeyMode::Pebrel),
            ("chrome.exe", "Chrome_WidgetWin_1", KeyMode::Tsf),
        ] {
            assert_eq!(
                classify_post_rewrite_tier("auto", mode, 7, exe, cls, true, true, false, false, &none),
                PostRewriteTier::Tier3HudOnly,
                "expected Tier 3 for {exe}/{cls}/{mode:?}"
            );
        }
        // User exclude list works with or without `.exe` suffix
        let ex = vec!["msedge".to_string()];
        assert_eq!(
            classify_post_rewrite_tier("auto", KeyMode::Keys, 7, "msedge.exe", "Chrome_WidgetWin_1", true, true, false, false, &ex),
            PostRewriteTier::Tier3HudOnly
        );
        assert_eq!(
            classify_post_rewrite_tier("hud", KeyMode::Keys, 7, "chrome.exe", "Chrome_WidgetWin_1", true, true, false, false, &none),
            PostRewriteTier::Tier3HudOnly
        );
    }

    #[test]
    fn non_edit_style_bits_never_false_positive_password_or_readonly() {
        assert!(!is_password_control_class_style("Chrome_WidgetWin_1", 0x0020));
        assert!(!is_readonly_control_class_style("Qt51514QWindowIcon", 0x0800));
        assert!(is_password_control_class_style("Edit", 0x0020));
        assert!(is_readonly_control_class_style("RICHEDIT50W", 0x0800));
    }

    #[test]
    fn tier2_budget_and_unsafe_char_guards() {
        assert!(check_tier2_budget("因为我们是流逝输出。", "流逝输出。", "流式输出。", 18, 0.60).is_ok());
        // Short utterance (<= 8 chars) exempts ratio check, only subject to max_bs.
        assert!(check_tier2_budget("流逝输出测试", "流逝输出测试", "完全改写文字", 18, 0.60).is_ok());
        // Sentence-initial typo with a second small edit (>8 chars) must NOT be misclassified as 100% rewrite.
        assert!(check_tier2_budget(
            "自觉跳动，你Claude都黑呀。",
            "自觉跳动，你Claude都黑呀。",
            "字节跳动，你Claude 都黑呀。",
            18,
            0.60
        )
        .is_ok());
        // Hard backspace cap still blocks sentence-initial edits longer than max_bs.
        assert_eq!(
            check_tier2_budget(
                "自觉跳动，你Claude刚才怎么一直没响应。",
                "自觉跳动，你Claude刚才怎么一直没响应。",
                "字节跳动，你Claude 刚才怎么一直没响应。",
                18,
                0.60
            ),
            Err("cancelled_budget")
        );
        // Long utterance (> 8 chars) still rejects high edit-distance rewrites and big deletions.
        assert_eq!(
            check_tier2_budget("一二三四五六七八九十", "四五六七八九十", "", 18, 0.60),
            Err("cancelled_budget")
        );
        assert_eq!(
            check_tier2_budget("一二三四五六七八九十", "一二三四五六七八九十", "甲乙丙丁戊己庚辛壬癸", 18, 0.60),
            Err("cancelled_budget")
        );
        // Exceeding max_bs fails even when edit distance is small.
        assert_eq!(
            check_tier2_budget("一二三四五六七八九十", "一二三四五", "乙二三四五", 4, 0.90),
            Err("cancelled_budget")
        );
        // Non-BMP emoji, ZWJ, variation selector, and newline are blocked.
        assert_eq!(check_tier2_budget("测试😀", "😀", "笑", 18, 0.60), Err("cancelled_special_char"));
        assert_eq!(check_tier2_budget("测试\u{200D}a", "\u{200D}a", "b", 18, 0.60), Err("cancelled_special_char"));
        assert_eq!(check_tier2_budget("测试\n行", "\n行", "行", 18, 0.60), Err("cancelled_special_char"));
    }

    #[test]
    fn build_replace_inputs_packs_backspaces_then_unicode_atomically() {
        let ins = build_replace_inputs(2, "式A");
        // 2 backspaces (4 events) + 2 UTF-16 code units (4 events) = 8 events
        assert_eq!(ins.len(), 8);
        unsafe {
            assert_eq!(ins[0].u.ki.w_vk, VK_BACK);
            assert_eq!(ins[0].u.ki.dw_flags, 0);
            assert_eq!(ins[1].u.ki.w_vk, VK_BACK);
            assert_eq!(ins[1].u.ki.dw_flags, KEYEVENTF_KEYUP);
            assert_eq!(ins[4].u.ki.w_scan, '式' as u16);
            assert_eq!(ins[4].u.ki.dw_flags, KEYEVENTF_UNICODE);
            assert_eq!(ins[7].u.ki.w_scan, 'A' as u16);
            assert_eq!(ins[7].u.ki.dw_flags, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        }
    }

    use super::*;

    /// 前缀（前置空格）必须进入和正文同一条算术。
    /// 这里不真的敲键盘（type_text 会 SendInput），只检查「该显示什么」的推导。
    #[test]
    fn want_includes_prefix() {
        let mut w = StreamWriter::new(8, true);
        assert_eq!(w.want("你好", false), "你好");
        w.set_prefix(" ");
        assert_eq!(w.want("你好", false), " 你好");
        w.set_prefix("");
        assert_eq!(w.want("你好", false), "你好");
    }

    /// 句尾空格(托盘「后面自动加空格」):定稿才补,而且**只补一个**。
    #[test]
    fn want_has_single_trailing_space() {
        let mut w = StreamWriter::new(8, true);
        // 关着的时候一个字都不动(默认状态)
        assert_eq!(w.want("你好", true), "你好");
        w.set_trailing_space(true);
        // 流式中间帧不补 —— 补了每一帧都要「退空格→补新字→再补空格」
        assert_eq!(w.want("你好", false), "你好");
        // 定稿才补,而且是**一个**
        assert_eq!(w.want("你好", true), "你好 ");
        // 已经是空格结尾(标点转空格那条路的尾巴)就不再补
        assert_eq!(w.want("你好 ", true), "你好 ", "不许出现两个空格");
        // 和前置空格共存:两边各一个
        w.set_prefix(" ");
        assert_eq!(w.want("你好", true), " 你好 ");
        // 纯数字句两边都不补 —— 和前置空格同一个理由(要能贴进数字框)
        assert_eq!(w.want("903721", true), "903721");
        // 空结果仍然是空:不能被补成一个空格(那会被当成一次上屏)
        let mut w2 = StreamWriter::new(8, true);
        w2.set_trailing_space(true);
        assert_eq!(w2.want("", true), "");
    }

    #[test]
    fn numeric_and_already_spaced_finals_are_not_padded_again() {
        let mut w = StreamWriter::new(8, true);
        w.set_prefix(" ");
        w.set_trailing_space(true);
        for text in ["0", "37.5%", "99.99", "192.168.1.1", " 你好 ", "　你好　"] {
            assert_eq!(w.want(text, true), text);
        }
        for text in [".", "3.", "1..2", "v1.2", "123个", "37.5% 完成"] {
            assert_eq!(w.want(text, true), format!(" {text} "));
        }
    }

    /// 句尾空格只在**定稿**落下去:流式阶段一个退格都不许多出来
    /// (多出来的退格在 Qt 窗口 WM_CHAR 路上还要白等一次 `WMCHAR_QT_BACKSPACE_SETTLE`)。
    #[test]
    fn trailing_space_only_on_final() {
        let mut w = StreamWriter::new(8, true);
        w.set_trailing_space(true);
        w.set_mode(KeyMode::WmChar(0)); // 句柄 0:不真投递,只走记账
        w.update("你好").unwrap();
        assert_eq!(w.injected, "你好", "流式帧不带句尾空格");
        w.update("你好啊").unwrap();
        assert_eq!(w.injected, "你好啊");
        assert_eq!(w.backspaces, 0, "流式阶段不该出现退格");
        w.finalize("你好啊", 32).unwrap();
        assert_eq!(w.injected, "你好啊 ", "定稿补一个空格");
        assert_eq!(w.backspaces, 0, "定稿只是往后补一个空格,不退格");
        // 同样文本再定稿一次:不许又补一个
        w.finalize("你好啊", 32).unwrap();
        assert_eq!(w.injected, "你好啊 ");
    }

    /// reset 要同时清掉前缀 —— 前缀是"这一句"的决策,换句要重新判断。
    #[test]
    fn reset_clears_prefix() {
        let mut w = StreamWriter::new(8, true);
        w.set_prefix(" ");
        w.reset().unwrap();
        assert_eq!(w.want("下一句", false), "下一句");
    }

    /// 前缀变化不能影响"公共前缀"的正确性:
    /// 从" 你好"到" 你好啊" → 公共前缀 3 个字(空格+你好),只需补"啊"。
    #[test]
    fn prefix_participates_in_common_prefix() {
        let mut w = StreamWriter::new(8, true);
        w.set_prefix(" ");
        let a = w.want("你好", false);
        let b = w.want("你好啊", false);
        assert_eq!(common_prefix_chars(&a, &b), 3);
        assert_eq!(a.chars().count() - common_prefix_chars(&a, &b), 0); // 不用退格
    }

    /// 读验证码那种「整句一个数字串」:不补前置空格,流式第一帧也不补。
    ///
    /// 用户要的是「读出来能直接贴进数字框」—— 前面多一个空格就贴不进去。
    #[test]
    fn bare_number_gets_no_leading_space() {
        let mut w = StreamWriter::new(8, true);
        w.set_prefix(" ");
        assert_eq!(w.want("12345", false), "12345", "纯数字句不补前置空格");
        assert_eq!(w.want("12345个", false), " 12345个", "不是纯数字句就照旧补空格");
        assert_eq!(w.want("abc", false), " abc");

        // 流式:第一帧只有一位数字时也不许先补空格再退格(那会在屏幕上闪一下)
        let mut w = StreamWriter::new(8, true);
        w.set_prefix(" ");
        w.set_mode(KeyMode::WmChar(0)); // 句柄 0:消息函数直接返回,只走记账
        w.update("1").unwrap();
        assert_eq!(w.injected, "1", "第一帧就不许带前置空格");
        w.update("12345").unwrap();
        assert_eq!(w.injected, "12345");
        assert_eq!(w.backspaces, 0, "整句跑完不该出现退格");
        w.finalize("12345", 32).unwrap();
        assert_eq!(w.injected, "12345");
    }

    /// 🔴 2026-11-02 用户报的「长句卡住不动、松开时一下子把后面卡住的文字全吐出来」。
    ///
    /// 现场:标点模型在句中插了一个空格(「补充一下我发的那些指令现在是白的」→
    /// 「补充一下 我发的那些指令现在是白的」),公共前缀只有 4 字、要退 12 字 > `max_backspace`(默认 8)。
    /// 老代码在这里 `return`,而 `injected` 保持旧版 —— 后面每一条 partial 的公共前缀
    /// 都还停在那个空格的位置,改动距离只增不减,**整句冻到 finalize**。
    ///
    /// 真机 186 句语料里 21 句中招(最长冻 14.7 秒),所以这条必须是「真的重打」。
    #[test]
    fn big_revision_resyncs_instead_of_freezing_the_sentence() {
        let mut w = StreamWriter::new(8, true);
        w.set_mode(KeyMode::WmChar(0)); // 句柄 0:不真投递,只走记账
        w.update("补充一下我发的那些指令现在是白的").unwrap();
        assert_eq!(w.backspaces, 0, "第一版是纯追加");
        // 公共前缀 4 字,要退 12 字 > max_backspace(8)
        w.update("补充一下 我发的那些指令现在是白的").unwrap();
        assert_eq!(
            w.injected, "补充一下 我发的那些指令现在是白的",
            "改动距离超过 max_backspace 也必须真的重打 —— 冻住这一句就是用户报的 bug"
        );
        assert_eq!(w.backspaces, 12);
        // 之后照常追加:屏幕已经同步,不用再退格
        w.update("补充一下 我发的那些指令现在是白的啊").unwrap();
        assert_eq!(w.injected, "补充一下 我发的那些指令现在是白的啊");
        assert_eq!(w.backspaces, 12, "追加不该再退格");
        // 定稿也只是一次纯追加
        w.finalize("补充一下 我发的那些指令现在是白的啊", 32).unwrap();
        assert_eq!(w.injected, "补充一下 我发的那些指令现在是白的啊");
        assert_eq!(w.backspaces, 12);
    }

    /// 大改动要**限频**(模型每拍回头改一次 = 每拍重打整句),但限频期一过必须补上 ——
    /// 「限频」不是「丢弃」,这是老代码冻住整句的根源。
    #[test]
    fn big_revision_is_rate_limited_but_never_dropped() {
        let mut w = StreamWriter::new(8, true);
        w.set_mode(KeyMode::WmChar(0));
        w.update("一二三四五六七八九十").unwrap();
        w.update("零一二三四五六七八九十").unwrap(); // bs=10 > 8 → 第一笔立刻重打
        assert_eq!(w.injected, "零一二三四五六七八九十");
        let bs0 = w.backspaces;
        // 紧接着又一次大改:这一拍先不动屏幕(限频)
        w.update("〇一二三四五六七八九十").unwrap();
        assert_eq!(w.injected, "零一二三四五六七八九十", "限频期内先不动");
        assert_eq!(w.backspaces, bs0, "限频期内不许真退格");
        std::thread::sleep(BIG_RESYNC_MIN_INTERVAL + std::time::Duration::from_millis(20));
        w.update("〇一二三四五六七八九十").unwrap();
        assert_eq!(w.injected, "〇一二三四五六七八九十", "限频期过了必须真的补上");
        assert!(w.backspaces > bs0);
    }

    /// 换句要清掉限频钟:下一句的第一笔大改动必须立刻生效,不许被上一句的节流挡住。
    #[test]
    fn reset_clears_the_resync_clock() {
        let mut w = StreamWriter::new(8, true);
        w.set_mode(KeyMode::WmChar(0));
        w.update("一二三四五六七八九十").unwrap();
        w.update("零一二三四五六七八九十").unwrap(); // 记下重打时刻
        w.reset().unwrap();
        w.update("一二三四五六七八九十").unwrap();
        w.update("〇一二三四五六七八九十").unwrap();
        assert_eq!(w.injected, "〇一二三四五六七八九十", "新一句的大改动不许被上一句节流");
    }

    /// 上屏方式的选择逻辑(纯函数,不需要真窗口)。
    ///
    /// 这里钉的是**只在该换的时候换**:`auto` 现在**只看目标线程挂不挂输入法** ——
    /// 挂着就一律走 WM_CHAR(2026-11-01 起;白名单漏一个程序就是一次静默丢字)。
    ///
    /// 【调用侧契约,本文件不实现】通道**每句开始时只选一次、句中途不换** ——
    /// 混发 SendInput / 窗口消息两条通道先后顺序不保证(真机上字母会插进汉字中间)。
    /// "不换"由调用方保证(见 `install_injection_mode`),本函数只对某一时刻给一个答案。
    #[test]
    fn key_mode_policy() {
        const E: &str = "pebrel.exe";
        const OTHER: &str = "notepad.exe";
        // off:永远是键盘注入
        assert_eq!(decide_key_mode("off", 0x1234, true, E, false), KeyMode::Keys);
        // tsf:只有"薄壳在那个进程里活着"才换 —— 没端点就按 auto 判,不误伤别的窗口
        assert_eq!(decide_key_mode("tsf", 0x1234, true, E, true), KeyMode::Tsf);
        assert_eq!(decide_key_mode("tsf", 0x1234, true, E, false), KeyMode::WmChar(0x1234));
        // 连输入法都没有的窗口也照样能用 TSF(它根本不走键盘/消息)
        assert_eq!(decide_key_mode("tsf", 0x1234, false, E, true), KeyMode::Tsf);
        // 名单形式:名单外按 auto 判
        assert_eq!(decide_key_mode("tsf:pebrel.exe", 0x1234, true, OTHER, true), KeyMode::WmChar(0x1234));
        assert_eq!(decide_key_mode("tsf:pebrel.exe", 0x1234, true, E, true), KeyMode::Tsf);
        // on:强制 WM_CHAR
        assert_eq!(decide_key_mode("on", 0x1234, false, E, false), KeyMode::WmChar(0x1234));
        // on 但拿不到窗口句柄 → 退回键盘(有句柄才谈得上投递消息)
        assert_eq!(decide_key_mode("on", 0, true, E, false), KeyMode::Keys);
        // auto:只要目标线程挂着输入法就换 —— **与窗口类名(needs_channel)无关**
        // (2026-11-01 前这里要求 needs_channel=true;那正是"新程序再踩一次"的坑)
        assert_eq!(decide_key_mode("auto", 0x1234, true, E, false), KeyMode::WmChar(0x1234));
        assert_eq!(
            decide_key_mode("auto", 0x1234, true, E, false),
            KeyMode::WmChar(0x1234),
            "类名不在白名单里也一样换 —— 漏一个程序就是一次静默丢字"
        );
        // 没输入法就照旧键盘注入(不管类名真假)
        assert_eq!(decide_key_mode("auto", 0x1234, false, E, false), KeyMode::Keys);
        assert_eq!(decide_key_mode("auto", 0x1234, false, E, false), KeyMode::Keys);
        // 没窗口句柄 → 退回键盘
        assert_eq!(decide_key_mode("auto", 0, true, E, false), KeyMode::Keys);
        // 没写这个键(或写错)按 auto 走
        assert_eq!(decide_key_mode("", 0x1234, true, E, false), KeyMode::WmChar(0x1234));
        assert_eq!(decide_key_mode("whatever", 0x1234, true, E, false), KeyMode::WmChar(0x1234));
        // 名单形式:只对该程序生效(自绘终端就靠它试,不牵动别的窗口)
        assert_eq!(decide_key_mode("on:pebrel.exe", 0x1234, false, E, false), KeyMode::WmChar(0x1234));
        assert_eq!(decide_key_mode("on: Pebrel.EXE , zed.exe", 0x1234, false, E, false), KeyMode::WmChar(0x1234));
        assert_eq!(decide_key_mode("on:pebrel.exe", 0x1234, true, OTHER, false), KeyMode::WmChar(0x1234));
        // off 带名单:名单里的永远键盘,名单外仍享受 auto 兜底
        assert_eq!(decide_key_mode("off:pebrel.exe", 0x1234, true, E, false), KeyMode::Keys);
        assert_eq!(decide_key_mode("off:pebrel.exe", 0x1234, true, OTHER, false), KeyMode::WmChar(0x1234));
        // auto 带名单:只有名单里的程序吃 auto 规则(写名单 = 收紧这条规则)
        assert_eq!(decide_key_mode("auto:pebrel.exe", 0x1234, true, OTHER, false), KeyMode::Keys);
        assert_eq!(decide_key_mode("auto:pebrel.exe", 0x1234, true, E, false), KeyMode::WmChar(0x1234));
        // nostream:名单里走「整句一次投递」,名单外按 auto(不是一律键盘)
        assert_eq!(decide_key_mode("nostream:pebrel.exe", 0x1234, false, E, false), KeyMode::WmCharFinal(0x1234));
        assert_eq!(decide_key_mode("nostream:pebrel.exe", 0x1234, true, OTHER, false), KeyMode::WmChar(0x1234));
        assert_eq!(
            decide_key_mode("nostream:pebrel.exe", 0x1234, true, OTHER, false),
            KeyMode::WmChar(0x1234),
            "名单外按 auto:挂着输入法就换,不再要求类名在白名单里"
        );
        assert_eq!(decide_key_mode("nostream:pebrel.exe", 0x1234, false, OTHER, false), KeyMode::Keys);
        assert_eq!(decide_key_mode("nostream", 0x1234, false, E, false), KeyMode::WmCharFinal(0x1234));
        // pebrel:组合态缓冲层。**不写名单 = 只对 Pebrel 自己的程序名生效** ——
        // 控制面在这台机上只有一份,把别的程序的文本塞进它的缓冲层是最难查的错误。
        assert_eq!(decide_key_mode("pebrel", 0x1234, false, E, false), KeyMode::Pebrel);
        assert_eq!(
            decide_key_mode("pebrel", 0x1234, false, "nebula.exe", false),
            KeyMode::Pebrel,
            "旧程序名 nebula.exe 也认"
        );
        assert_eq!(
            decide_key_mode("pebrel:psql.exe", 0x1234, false, "psql.exe", false),
            KeyMode::Pebrel
        );
        // ⚠️ 回归(2026-10-30 微信「英文全被输入法吃掉」的现场):配了 `pebrel` 之后,
        // 名单外的窗口**必须继续按 auto 判** —— 用户日常配置就是 `ime_wmchar = pebrel`,
        // 一旦这里退回「一律键盘」,微信里说英文就又没了。
        assert_eq!(
            decide_key_mode("pebrel", 0x1234, true, OTHER, false),
            KeyMode::WmChar(0x1234),
            "配了 pebrel 也要保住名单外窗口的 auto 兜底"
        );
        assert_eq!(decide_key_mode("pebrel", 0x1234, false, OTHER, false), KeyMode::Keys, "没输入法就不用换");
        assert_eq!(
            decide_key_mode("pebrel:psql.exe", 0x1234, true, OTHER, false),
            KeyMode::WmChar(0x1234),
            "名单外也不许静默换控制面,但要保住 auto 兜底"
        );
    }

    /// 哪些窗口类在真机上确实吃过注入的字母(**诊断参考**,已不是 `auto` 的判据)。
    #[test]
    fn class_needs_message_channel_covers_edit_and_qt() {
        // 经典控件(2026-10-28 实测的那一类)
        assert!(class_needs_message_channel("Edit"));
        assert!(class_needs_message_channel("RichEdit20W"));
        assert!(class_needs_message_channel("EDIT"));
        // Qt 窗口(2026-10-30 微信实测的那一类)
        assert!(class_needs_message_channel("Qt51514QWindowIcon"));
        assert!(class_needs_message_channel("Qt6QWindowIcon"));
        // 别的自绘窗口:不动它(没实测过,保留原来的注入方式)
        assert!(!class_needs_message_channel("Zed::Window"));
        assert!(!class_needs_message_channel("ConsoleWindowClass"));
        assert!(!class_needs_message_channel("Chrome_WidgetWin_1"));
        assert!(!class_needs_message_channel(""));
    }

    /// 消息通道默认**照常流式**(退格走同步 `SendMessageTimeout(WM_KEYDOWN/UP, VK_BACK)`).
    /// 用 `WmChar(0)` 做这个测试:句柄 0 时消息函数直接返回,不会真的发消息。
    #[test]
    fn wmchar_mode_streams_on_the_message_channel() {
        let mut w = StreamWriter::new(8, true);
        w.set_mode(KeyMode::WmChar(0));
        w.update("我说到 TOKE").unwrap();
        assert_eq!(w.injected, "我说到 TOKE", "消息通道要照常逐帧上屏");
        let typed = w.typed_chars;
        w.update("我说到 TOKEN 的时候").unwrap();
        assert_eq!(w.injected, "我说到 TOKEN 的时候");
        assert!(w.typed_chars > typed, "新增部分要接着打出去");
        assert_eq!(w.backspaces, 0, "只往后加,不用退格");
        // 回退(ASR 改口)时才退格:这里退 1 个字再补一个字
        w.update("我说到 TOKEN 的时").unwrap();
        assert_eq!(w.backspaces, 1, "改口要退格一次");
        assert_eq!(w.injected, "我说到 TOKEN 的时");
    }

    /// `nostream:` 策略:一个字都不流式,定稿时整句一次投递(连消息退格都不认的程序用)。
    #[test]
    fn nostream_mode_types_only_the_whole_final() {
        let mut w = StreamWriter::new(8, true);
        w.set_mode(KeyMode::WmCharFinal(0));
        w.update("我").unwrap();
        w.update("我说到 TOKEN 的时候").unwrap();
        assert_eq!(w.injected, "", "整句一次模式不许流式上屏");
        w.finalize("我说到 TOKEN 的时候", 32).unwrap();
        assert_eq!(w.injected, "我说到 TOKEN 的时候", "定稿时整句一次投递");
        assert_eq!(w.typed_chars, "我说到 TOKEN 的时候".chars().count());
        assert_eq!(w.backspaces, 0, "整句投递不需要退格");
        let typed = w.typed_chars;
        w.finalize("我说到 TOKEN 的时候", 32).unwrap();
        assert_eq!(w.typed_chars, typed, "重复 final 不该重复打一遍");
    }

    /// `--no-stream`(`StreamWriter::new(.., false)`):流式阶段一个字都不打,
    /// **松手定稿时整句一次投递**。
    ///
    /// 这里用 `WmChar(0)`(句柄 0)当「不真投递」的替身:消息函数拿到 0 直接返回,
    /// 记账照走 —— 所以测试不会真的敲键盘。改前这一支是 `injected = want; return`,
    /// 一个字都不会上屏(即 `--no-stream` 是坏的),下面这几条断言就是钉这件事。
    #[test]
    fn no_stream_option_types_the_whole_sentence_on_final() {
        let mut w = StreamWriter::new(8, false);
        w.set_mode(KeyMode::WmChar(0));
        w.update("我说到 TOKE").unwrap();
        assert_eq!(w.injected, "", "`--no-stream` 的流式阶段不许上屏");
        w.finalize("我说到 TOKEN 的时候", 32).unwrap();
        assert_eq!(w.injected, "我说到 TOKEN 的时候", "定稿时整句一次投递");
        assert_eq!(w.typed_chars, "我说到 TOKEN 的时候".chars().count());
        assert_eq!(w.backspaces, 0, "整句投递不需要退格");
        let typed = w.typed_chars;
        // 同一句再来一次 final(比如 final 之后紧跟 finish):不许重复打一遍
        w.finalize("我说到 TOKEN 的时候", 32).unwrap();
        assert_eq!(w.typed_chars, typed, "重复 final 不该重复打一遍");
    }

    /// 安全阀放弃修正时,**记账必须留在屏幕上那一版**。
    ///
    /// 不许把 `injected` 推到屏幕前面 —— 一旦对不上,后面每次退格都是照
    /// 「屏幕上有这些字」算的,算出来的退格数会删掉用户真正的文字
    /// (2026-11-01 实测:「说英文的那一句整段不见了」)。
    ///
    /// 现在只剩**定稿**这一条放弃路径:流式那条改成了限频重打
    /// (见 `big_revision_resyncs_instead_of_freezing_the_sentence`),
    /// 它要么真的重打了(记账跟着走),要么这一拍不动(记账不动),不会出现
    /// 「记账说有、屏幕上没有」。
    #[test]
    fn giveup_keeps_bookkeeping_on_screen() {
        let mut w = StreamWriter::new(8, true);
        // 屏幕上已经有一句(测试里直接摆好状态,不真的敲键盘)。
        // 必须比 final 的 32 字上限长,否则就会走进「真的退格重打」那条路。
        w.set_mode(KeyMode::WmChar(0));
        w.injected =
            "已经上屏的这一句 hello world 后面还有一大截没说完还在继续说下去".to_string();
        assert!(w.injected.chars().count() > 32);
        let screen = w.injected.clone();

        // final 超限(> 32):整笔放弃,记账不动
        w.finalize("收口", 32).unwrap();
        assert_eq!(w.injected, screen, "final 放弃后 injected 必须还是屏幕上那一版");
        assert_eq!(w.backspaces, 0, "放弃就是一笔都不动");
    }

    /// 组合态模式的替身:只记录被要求设置/提交了什么,不碰任何窗口。
    #[derive(Clone, Default)]
    struct Recorder(std::sync::Arc<std::sync::Mutex<Vec<(String, bool)>>>);

    impl Recorder {
        fn calls(&self) -> Vec<String> {
            self.0.lock().unwrap().iter().filter(|(_, commit)| !commit).map(|(t, _)| t.clone()).collect()
        }
        fn commits(&self) -> Vec<String> {
            self.0.lock().unwrap().iter().filter(|(_, commit)| *commit).map(|(t, _)| t.clone()).collect()
        }
    }

    impl crate::pebrel::Composer for Recorder {
        fn set(&mut self, text: &str) -> Result<()> {
            self.0.lock().unwrap().push((text.to_string(), false));
            Ok(())
        }
        fn commit(&mut self, text: &str) -> Result<()> {
            self.0.lock().unwrap().push((text.to_string(), true));
            Ok(())
        }
    }

    /// 组合态:**整体替换**缓冲层,不产生一个按键、不产生一次退格。
    /// (真机语料里约 5% 的帧会回头改前面的词;那些帧在按键模式下就是退格补打。)
    #[test]
    fn compose_mode_replaces_the_whole_buffer_and_never_backspaces() {
        let mut w = StreamWriter::new(8, true);
        let rec = Recorder::default();
        w.set_mode(KeyMode::Pebrel);
        w.set_composer(Some(Box::new(rec.clone())));
        w.update("我说到 TOKE").unwrap();
        w.update("我说到 TOKEN 的时候").unwrap();
        w.update("我说到 TOKEN 的时").unwrap(); // ← 改口那一帧
        assert_eq!(w.injected, "", "没提交就等于没上屏");
        assert_eq!(w.backspaces, 0, "组合态不做退格");
        assert_eq!(w.typed_chars, 0, "组合态不按键,所以不打字");
        assert_eq!(
            rec.calls(),
            vec!["我说到 TOKE", "我说到 TOKEN 的时候", "我说到 TOKEN 的时"],
            "每一帧都是整体替换"
        );
        assert!(rec.commits().is_empty(), "没定稿不许提交");
        w.update("我说到 TOKEN 的时").unwrap();
        assert_eq!(rec.calls().len(), 3, "同一段文本不重复发");
    }

    /// 定稿只提交一次,提交之后记账才等于屏幕。
    #[test]
    fn compose_mode_commits_once_on_finalize() {
        let mut w = StreamWriter::new(8, true);
        let rec = Recorder::default();
        w.set_mode(KeyMode::Pebrel);
        w.set_composer(Some(Box::new(rec.clone())));
        w.set_prefix(" ");
        w.update("我说到 TOKE").unwrap();
        w.finalize("我说到 TOKEN 的时候", 32).unwrap();
        assert_eq!(rec.commits(), vec![" 我说到 TOKEN 的时候"], "提交要带上前置空格");
        assert_eq!(w.injected, " 我说到 TOKEN 的时候");
        assert_eq!(w.typed_chars, " 我说到 TOKEN 的时候".chars().count());
        w.finalize("我说到 TOKEN 的时候", 32).unwrap();
        assert_eq!(rec.commits().len(), 1, "重复 final 不许重复提交(等于说了一遍进去两遍)");
    }

    /// 流水线中途结束(识别报错 / 空定稿 / 侧车挂了)时:**把已经显示出来的那一版
    /// 提交掉**,不许丢(2026-11-02 用户明确要求)。按键模式什么都不做。
    #[test]
    fn commit_shown_keeps_what_the_user_already_saw() {
        let mut w = StreamWriter::new(8, true);
        let rec = Recorder::default();
        w.set_mode(KeyMode::Pebrel);
        w.set_composer(Some(Box::new(rec.clone())));
        w.update("还没说完就被打断的一句").unwrap();
        w.commit_shown().unwrap();
        assert_eq!(rec.commits(), vec!["还没说完就被打断的一句"], "已显示的组合串要提交,不许丢");
        assert_eq!(w.injected, "还没说完就被打断的一句");
        assert_eq!(w.typed_chars, "还没说完就被打断的一句".chars().count());
        // 提交过之后:迟到的 partial / 定稿都不许再改屏幕(组合态没有差额补打)
        w.update("迟到的帧").unwrap();
        assert_eq!(rec.calls(), vec!["还没说完就被打断的一句"], "迟到帧不许再开组合串");
        w.finalize("迟到的定稿", 32).unwrap();
        assert_eq!(rec.commits().len(), 1, "迟到的定稿不许再提交一遍");
        // 按键模式:这条路径什么都不做(字是真按键打的,本来就在屏幕上)
        w.set_mode(KeyMode::Keys);
        w.injected = "屏幕上已经有的一句".into();
        w.commit_shown().unwrap();
        assert_eq!(w.injected, "屏幕上已经有的一句", "按键模式不许动记账");
        assert_eq!(rec.calls().len(), 1);
    }

    /// 换句时组合串还挂着 = 上一句没有正常定稿(定稿迟到 / 卡住 / 报错):
    /// **提交它**,不许把用户已经看见的字丢掉;提交锁不能带到下一句。
    #[test]
    fn compose_mode_commits_the_buffer_on_reset() {
        let mut w = StreamWriter::new(8, true);
        let rec = Recorder::default();
        w.set_mode(KeyMode::Pebrel);
        w.set_composer(Some(Box::new(rec.clone())));
        w.update("还没说完的一句").unwrap();
        w.reset().unwrap();
        assert_eq!(rec.calls(), vec!["还没说完的一句"], "换句不再发『清空组合串』");
        assert_eq!(rec.commits(), vec!["还没说完的一句"], "挂着的这一版要提交进应用");
        assert_eq!(w.injected, "", "换句后记账归零(新一句从干净的账开始)");
        w.reset().unwrap();
        assert_eq!(rec.calls().len(), 1, "没有挂着的组合串时不多发一条");
        assert_eq!(rec.commits().len(), 1);
    }

    /// 收尾上限到点(组合态):提交当前这一版并锁上这一句 —— 迟到的真定稿不许再提交
    /// 一遍(整段一次写入,再提交就是两遍);换句后锁要清掉,下一句照常提交。
    #[test]
    fn compose_cap_commits_once_and_locks_the_sentence() {
        let mut w = StreamWriter::new(8, true);
        let rec = Recorder::default();
        w.set_mode(KeyMode::Pebrel);
        w.set_composer(Some(Box::new(rec.clone())));
        w.update("说到一半的一句").unwrap();
        w.finalize_capped("说到一半的一句", 32).unwrap();
        assert_eq!(rec.commits(), vec!["说到一半的一句"], "上限到点先把已显示的这一版交出去");
        w.update("迟到的帧").unwrap();
        assert_eq!(rec.calls().len(), 1, "提交后不许再开组合串");
        w.finalize("说到一半的一句(修正版)", 32).unwrap();
        assert_eq!(rec.commits().len(), 1, "迟到的真定稿不许再提交");
        // 换句:锁清掉,下一句照常
        w.reset().unwrap();
        w.update("下一句").unwrap();
        w.finalize("下一句", 32).unwrap();
        assert_eq!(rec.commits(), vec!["说到一半的一句", "下一句"]);
    }

    /// 按键模式的收尾上限**不锁**:晚到的真定稿还要靠差额补打把最后几个字补上。
    #[test]
    fn key_mode_cap_still_allows_a_late_final() {
        let mut w = StreamWriter::new(8, true);
        w.set_mode(KeyMode::WmChar(0));
        w.update("说到一半").unwrap();
        w.finalize_capped("说到一半", 32).unwrap();
        assert_eq!(w.injected, "说到一半");
        w.finalize("说到一半的一句", 32).unwrap();
        assert_eq!(w.injected, "说到一半的一句", "按键模式晚到的定稿必须能补尾巴");
        assert_eq!(w.backspaces, 0);
    }

    #[test]
    fn class_needs_backspace_settle_only_for_qt() {
        use super::class_needs_backspace_settle;
        assert!(class_needs_backspace_settle("Qt51514QWindowIcon"));
        assert!(class_needs_backspace_settle("Qt6QWindowIcon"));
        assert!(class_needs_backspace_settle(" qt672qwindowowndcicon "));
        assert!(!class_needs_backspace_settle("Chrome_WidgetWin_1"));
        assert!(!class_needs_backspace_settle("Edit"));
        assert!(!class_needs_backspace_settle("RICHEDIT50W"));
        assert!(!class_needs_backspace_settle("RichEditD2DPT"));
        assert!(!class_needs_backspace_settle("MozillaWindowClass"));
        assert!(!class_needs_backspace_settle(""));
    }

    #[test]
    fn vk_back_lparam_encoding_matches_win32_spec() {
        let down = super::VK_BACK_DOWN_LPARAM as u32;
        let up = super::VK_BACK_UP_LPARAM as u32;
        assert_eq!(down & 0xFFFF, 1, "repeat count must be 1");
        assert_eq!((down >> 16) & 0xFF, 0x0E, "VK_BACK scan code must be 0x0E");
        assert_eq!((down >> 30) & 3, 0, "down transition/prev bits must be 0");
        assert_eq!(up & 0xFFFF, 1, "repeat count must be 1");
        assert_eq!((up >> 16) & 0xFF, 0x0E, "VK_BACK scan code must be 0x0E");
        assert_eq!((up >> 30) & 3, 3, "up prev+transition bits must be 1");
    }

}

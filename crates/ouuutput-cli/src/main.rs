//! ouuutput CLI —— 本地语音输入法（全本地、零网络）。
//!
//!   devices                 列出输入设备
//!   record <out.wav>        采集并写出 16k 单声道 WAV
//!   probe                   采集并打印帧节奏 / 抖动 / 丢帧
//!   replay <in.wav>         把一段 WAV 走完整流水线（离线验收）
//!   render <text>           只跑 ITN + 标点 + 润色（文本后处理单测）
//!   config                  打印当前生效的配置
//!   run                     常驻：按住热键说话，松开上屏
//!   selftest inject <text>  只测上屏路径

mod delivery;
mod diag;
mod hook;
use delivery::Delivery;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use ouuutput_core::asr::{Msg, Sidecar};
use ouuutput_core::corpus::Corpus;
use ouuutput_core::config::{self, Settings};
use ouuutput_core::onboarding::{self, CaptureMode as ObCapture, EnvCheck, OnboardEvent, OnboardInit};
use ouuutput_core::overlay::{EdgeTint, GlowConfig, HaloTint, Overlay, GLOW_CONFIG};
use ouuutput_core::tray::Tray;
use ouuutput_core::{
    audio, autostart, caretctx, context, hotkey, inject, metrics, pebrel, single, tray, wav,
};

/// 默认模型：x-asr-160ms。
///
/// 换掉 2023 双语档的原因（同一批真实语音实测，见 README「模型」一节）：
/// 老档在真机中文上会出现重复循环（「重点重点」「动动动荡荡荡」，重复标记 4 处），
/// x-asr-160ms 是 0 处，同时还能认出英文（MONDAY / THE DAY AFTER TOMORROW / ALWAYS /
/// FREQUENTLY 都对），RTF 0.10（比实时快约 10 倍）。
const DEFAULT_MODEL: &str =
    "sherpa-onnx-x-asr-160ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05";
const DEFAULT_PUNCT: &str = "sherpa-onnx-punct-ct-transformer-zh-en-vocab272727-2024-04-12-int8";
/// 二遍重打(高精度模式,`twopass`)用的模型:x-asr-480ms。
///
/// 为什么是 480ms 档:整段解码时它明显更准(体检报告 §6.4 实测:160ms 把
/// "THE DAY AFTER TOMORROW" 听成 "TODAY AFTER TOMORROW",480ms 那版是对的),
/// 代价是整句重解多花约 1 秒 —— 而且只花在**松键之后**,不碰 960ms 首字。
///
/// 2026-11-01 回退记录:我曾把这里换成离线 SenseVoice 并**默认开启**二遍,理由是
/// "真人语料上更准"。结果是错的 ——(1) 它自己的错会盖掉流式本来对的结果(长句尤其明显);
/// (2) 它让"真定稿"迟到 2 秒,而这 2 秒里用户已经在说下一句,于是迟到的旧定稿落到新句子的
/// 记账上 → **一句话被贴上两遍**。用户明确反对:"这根本不是我想要的效果"。
/// 所以:默认关、模型回到 480ms 档;离线那条路留在侧车里(默认不加载,不影响行为)。
const DEFAULT_TWOPASS_MODEL: &str =
    "sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05";
const CONF_NAME: &str = "ouuutput.conf";
const HOTWORDS_NAME: &str = "hotwords.txt";

fn usage() {
    println!(
        "ouuutput 输入法 {} — 全本地，不联网\n\n\
         USAGE:\n  \
         ouuutput                                  直接双击：安静常驻托盘（命令行运行则前台常驻）\n  \
         ouuutput help | --help | -h               显示本帮助\n  \
         ouuutput devices                          列出输入设备\n  \
         ouuutput record <out.wav> [--seconds N]   采集并写出 16k 单声道 WAV\n  \
         ouuutput probe [--seconds N]              采集并打印帧节奏 / 抖动 / 丢帧\n  \
         ouuutput replay <in.wav> [--dry-run]      把 WAV 走完整流水线（离线验收）\n  \
         ouuutput render \"一段文字\"                只跑 ITN + 标点 + 润色\n  \
         ouuutput config                           打印当前生效的配置\n  \
         ouuutput export-diag [--out <FILE> | --stdout]  导出脱敏诊断包（不含密钥与识别正文）\n  \
         ouuutput overlay-demo [--mode orb|ring|halo] [--seconds N]  预览悬浮显示\n  \
         ouuutput onboard                          打开首次使用新手引导向导\n  \
         ouuutput run [options]                    常驻：按住热键说话，松开上屏\n  \
         ouuutput release-keys                     释放卡住的修饰键（键盘失灵时用）\n  \
         ouuutput selftest inject <text>           只测上屏路径\n\n\
         OPTIONS:\n  \
         --model-dir <DIR>      ASR 模型目录（默认 models/{DEFAULT_MODEL}）\n  \
         --punct-dir <DIR>      标点模型目录（默认 models/{DEFAULT_PUNCT}）\n  \
         --no-punct             关闭标点\n  \
         --no-itn               关闭阿拉伯数字归一化（「三十四个」保持汉字）\n  \
         --hotwords <FILE>      热词表（一行一个词，默认 hotwords.txt）\n  \
         --beam                 用 modified_beam_search（热词需要；更准、稍慢）\n  \
         --throttle-ms <N>      流式渲染节拍，默认 80ms（小于模型更新间隔就等于不限流）\n  \
         --hotkey <KEY>         说话热键（默认 rightctrl）\n  \
                                 键盘：rightctrl / rightalt / f8 / f9 / f10 / 0xXX\n  \
                                 鼠标：mousex1 / mousex2（侧键）/ mousemiddle（中键）\n  \
         --toggle               按一下开始、再按一下结束（默认按住说话）\n  \
         --hold                 按住说话（默认）\n  \
         --device <NAME>        指定麦克风（默认系统默认设备）\n  \
         --no-stream            常驻默认：边说边在临时 HUD 自动修订退格，松手一次直投目标窗口\n  \
         --stream               直接在目标窗口内逐字流式改写\n  \
         --overlay-mode <M>     悬浮显示：halo（流光光晕，默认）/ ring（白环）/ orb（声波）/ off\n  \
         --no-tray              关掉系统托盘图标\n  \
         --onboard              强制打开首次使用新手引导向导\n  \
         --no-onboard           跳过首次使用新手引导向导\n  \
         --show-console         不自动收起控制台窗口\n  \
         --lazy-mic             按需开麦（默认常驻预热，避免吞掉开头）\n  \
         --max-backspace <N>    流式改写单次退格阈值（仅 --stream 生效，默认 8）\n  \
         --ime-wmchar <MODE>    上屏方式:auto(默认)/ on / off / on:app.exe。目标窗口挂着\n  \
                                输入法时,注入的 ASCII 会被它收走,这时改走 WM_CHAR。\n  \
                                auto = 只要目标线程挂着输入法就换(不看窗口类名)\n  \
                                名单形式是**覆盖**:名单外的窗口照旧按 auto 判\n  \
         --tail-ms <N>          松键后最少再收多久的尾巴音频,默认 200ms\n  \
         --tail-max-ms <N>      尾巴硬上限，默认 1200ms\n  \
         --tail-quiet-ms <N>    尾巴里连续安静这么久就收工，默认 250ms\n  \
         --tail-pad-ms <N>      收工时一次性补灌多少毫秒底噪（模型的右上下文），X-ASR 160 默认 800ms，其他 480ms\n  \
         --tail-rms <F>         静音判定阈值（帧 RMS），默认 0.012\n  \
         --feed-release-at <S>  测试用:--feed 喂到第 S 秒自动松键(吞字回归)\n  \
         --twopass              二遍重打（默认关）：松键后用更准的模型整句重解一遍\n  \
         --no-twopass           关掉二遍重打（默认，只用流式结果）\n  \
         --twopass-model-dir <DIR>  二遍重打用的模型目录（默认 models/{DEFAULT_TWOPASS_MODEL}）\n  \
         --asr-engine <E>       识别引擎：xasr（默认，流式 160ms）/ tinyasr\n  \
         --rewrite-mode <M>     语义纠错：off / local / cloud\n  \
         --post-rewrite <M>     贴后云端改写：auto（默认）/ hud / off\n  \
         --post-rewrite-window-ms <N>  贴后云端改写最长等待窗口（毫秒，默认 4000）\n  \
         --post-rewrite-max-bs <N>     Tier 2 退格字符上限（默认 24）\n  \
         --post-rewrite-max-ratio <F>  Tier 2 退格比例上限（默认 0.60）\n  \
         --post-rewrite-exclude <LIST> 强制 Tier 3 仅 HUD 的进程名（逗号分隔）\n  \
         --post-rewrite-private <LIST> 零留痕隐私进程名（逗号分隔，空串清除默认名单）\n  \
         --post-rewrite-strict-private / --no-post-rewrite-strict-private  空进程名按隐私拦截\n  \
         --auto-learn / --no-auto-learn  开关纠错词自动学习\n  \
         --post-commit-hook <PATH>       可选上屏后 Hook（.exe / .py，stdin 传 JSON）\n  \
         --focus-guard          记录额外焦点变更诊断日志\n  \
         --python <EXE>         Python 解释器(默认按 PATH 里的绝对路径探测,\n  \
                                 可用 OUUUTPUT_PYTHON 固定)\n  \
         --dry-run              不注入、不撤回、不写识别稿剪贴板,只打印文本(replay / run 都可用;\n  \
                                 run + --feed 可离线演练完整链路,不打扰当前窗口)\n\n\
         CONFIG:\n  \
         仓库根下的 {CONF_NAME} 可写日常偏好(key = value),命令行参数优先级更高。\n  \
        可用键:hotkey / asr_engine / model_dir / punct_dir / hotwords / punct / itn / beam / toggle / tray /\n  hide_console / \
        ring_sens / \
        overlay_mode / halo_tint / orb_size / ring_size / orb_pos / stream / lazy_mic / max_backspace / throttle_ms / threads / device /\n         \
         punct_mode / merge_terms / fix_case / ctx_bias / ime_wmchar / rewrite_mode / auto_learn /\n         \
         post_rewrite / post_rewrite_window_ms / post_rewrite_max_bs / post_rewrite_max_ratio / post_rewrite_exclude / post_rewrite_private / post_rewrite_strict_private / post_commit_hook /\n         \
         twopass / twopass_model_dir / focus_guard",
        env!("CARGO_PKG_VERSION")
    );
}

// ------------------------------------------------------------------ 小工具
fn opt(args: &[String], key: &str) -> Option<String> {
    args.iter()
        .position(|a| a == key)
        .and_then(|i| args.get(i + 1).cloned())
}

fn flag(args: &[String], key: &str) -> bool {
    args.iter().any(|a| a == key)
}

/// 托盘开关的**实时**状态（主循环写、sidecar 读）。
///
/// 为什么不是启动参数：托盘菜单是**运行中**点的，改完必须立刻生效，
/// 不能要求重开。所以这几个开关放在共享原子量里，每句开始时问一次当前值。
static PUNCT_SPACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MERGE_TERMS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static AUTO_LEARN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static ASR_ENGINE_IDX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static REWRITE_MODE_IDX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static POST_REWRITE_IDX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn tinyasr_ready(dll: &Path, dir: &Path) -> bool {
    dll.is_file() && dir.join("zh.tzf").is_file() && dir.join("silero_vad.onnx").is_file()
}

fn find_rewrite_server(root: &Path, explicit: Option<String>) -> PathBuf {
    if let Some(p) = explicit.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        return resolve_path(root, &p);
    }
    if let Some(env_p) = std::env::var_os("OUUUTPUT_LLAMA_SERVER")
        .map(|s| s.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let p = resolve_path(root, &env_p);
        if p.is_file() {
            return p;
        }
    }
    let bundled = root.join("tools").join("llama-server.exe");
    if bundled.is_file() {
        return bundled;
    }
    if let Some(parent) = root.parent() {
        let sibling = parent.join("llama-embed").join("bin").join("llama-server.exe");
        if sibling.is_file() {
            return sibling;
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("llama-server.exe");
            if cand.is_file() {
                return cand;
            }
        }
    }
    bundled
}

fn rewrite_local_ready(model: &Path, server: &Path) -> bool {
    model.is_file() && server.is_file()
}

fn rewrite_mode_idx_of(mode: &str) -> usize {
    match mode.trim().to_ascii_lowercase().as_str() {
        "local" => 1,
        "cloud" => 2,
        _ => 0,
    }
}

fn post_rewrite_idx_of(mode: &str) -> usize {
    match mode.trim().to_ascii_lowercase().as_str() {
        "hud" => 1,
        "off" => 2,
        _ => 0,
    }
}

fn current_tray_flags(silence_sec: u32, asr_engine_idx: usize, rewrite_mode_idx: usize) -> tray::TrayFlags {
    use std::sync::atomic::Ordering as O;
    tray::TrayFlags {
        punct_to_space: PUNCT_SPACE.load(O::Relaxed),
        merge_terms: MERGE_TERMS.load(O::Relaxed),
        ctx_bias: CTX_BIAS.load(O::Relaxed),
        ctx_verbose: VERBOSE_CTX.load(O::Relaxed),
        leading_space: LEADING_SPACE.load(O::Relaxed),
        trailing_space: TRAILING_SPACE.load(O::Relaxed),
        fix_case: FIX_CASE.load(O::Relaxed),
        silence_sec,
        overlay_mode: overlay_mode() as usize,
        edge_tint: tint_code_of(),
        halo_tint: halo_tint_code_of(),
        orb_size_idx: ouuutput_core::overlay::orb_size_preset().idx(),
        ring_size_idx: ouuutput_core::overlay::ring_size_preset().idx(),
        ring_sens_idx: ouuutput_core::overlay::ring_sens_preset().idx(),
        halo_spread_idx: halo_param_idxs().0,
        halo_speed_idx: halo_param_idxs().1,
        halo_opacity_idx: halo_param_idxs().2,
        edge_spread_idx: edge_param_idxs().0,
        edge_peak_idx: edge_param_idxs().1,
        edge_speed_idx: edge_param_idxs().2,
        edge_fps_idx: edge_fps_idx(),
        hotkey: CUR_HOTKEY.lock().map(|g| *g).unwrap_or("rightctrl"),
        autostart: autostart::is_enabled(),
        asr_engine_idx,
        rewrite_mode_idx,
        post_rewrite_idx: POST_REWRITE_IDX.load(O::Relaxed),
        auto_learn: AUTO_LEARN.load(O::Relaxed),
        can_revert_rewrite: tray::can_revert_rewrite(),
    }
}

/// 异步引擎热切换结果收口：仅当 `succeeded == true` 时采纳新引擎并写回配置；失败/断开时回滚索引与托盘勾选。
fn apply_engine_switch_outcome(
    cfg: &mut Cfg,
    next_eng: &str,
    prev_eng: &str,
    succeeded: bool,
    conf_path: Option<&Path>,
) -> usize {
    use std::sync::atomic::Ordering as O;
    let chosen = if succeeded { next_eng } else { prev_eng };
    cfg.asr_engine = chosen.to_string();
    let idx = if chosen == "tinyasr" { 1 } else { 0 };
    ASR_ENGINE_IDX.store(idx, O::Relaxed);
    if succeeded {
        if let Some(cp) = conf_path {
            if let Err(e) = config::save_key(cp, "asr_engine", chosen) {
                eprintln!("[ouuutput] asr_engine 写回失败（本次仍生效）: {e}");
            } else {
                println!(
                    "[ouuutput] 托盘切换识别模型 → {}（已写入 ouuutput.conf）",
                    tray::ASR_ENGINE_NAMES[idx]
                );
            }
        }
    }
    tray::set_flags(current_tray_flags(
        SILENCE_SEC.load(O::Relaxed),
        idx,
        REWRITE_MODE_IDX.load(O::Relaxed),
    ));
    idx
}

fn should_enter_tail_on_down(recording: bool, side_dead: bool) -> bool {
    recording && !side_dead
}

#[allow(clippy::too_many_arguments)]
fn can_request_post_rewrite(
    dry: bool,
    practice: bool,
    sensitive: bool,
    failed: bool,
    wr_stopped: bool,
    written: bool,
    onboarding_off: bool,
    side_sequenced: bool,
    side_dead: bool,
    guard_hwnd: isize,
    streaming: bool,
    release: bool,
    cfg: &Cfg,
    base_hud: &str,
) -> bool {
    !dry
        && !practice
        && !sensitive
        && !failed
        && !wr_stopped
        && written
        && onboarding_off
        && side_sequenced
        && !side_dead
        && guard_hwnd != 0
        && !streaming
        && release
        && cfg.rewrite_mode == "cloud"
        && cfg.effective_post_rewrite(streaming) != "off"
        && cfg.cloud_ready()
        && !base_hud.is_empty()
}
static CTX_BIAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static VERBOSE_CTX: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 光标前有字时,在前面补一个空格(默认开 —— 用户明确要的)。
static LEADING_SPACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// 句尾补一个空格(默认开)。**只补一个** —— 标点转空格那条路的结尾空格会复用,
/// 不会出现两个空格。默认开的理由和前置空格一样:用户要的就是「下一句别粘上来」。
static TRAILING_SPACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// 英文大小写修复（默认开：本仓库模型吐不出小写）。
static FIX_CASE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// 静音多少秒算一句说完（0 = 不断句，只认松手）。托盘可选 5/10/15/30。
static SILENCE_SEC: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(15);
/// 悬浮条开关。**默认关** —— 用户的文字本来就逐字上屏到光标处，
/// 悬浮条再显示一遍是重复信息，还挡视线。
/// 悬浮显示方式：0=关 2=悬浮声波 4=流光光晕（默认） 5=纯白流体圆环。**互斥** —— 一次只显示一个。
static OVERLAY_MODE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(4);
static CUR_HOTKEY: std::sync::Mutex<&'static str> = std::sync::Mutex::new("rightctrl");

/// 把按键名变成人话（托盘标题、提示里用）。
pub fn hotkey_label(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "rightctrl" | "rctrl" => "右Ctrl".into(),
        "leftctrl" | "lctrl" => "左Ctrl".into(),
        "rightalt" | "ralt" => "右Alt".into(),
        "leftalt" | "lalt" => "左Alt".into(),
        "rightshift" | "rshift" => "右Shift".into(),
        "leftshift" | "lshift" => "左Shift".into(),
        other => other.to_ascii_uppercase(),
    }
}

fn clip(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

/// 控制台横幅的显示宽度（中日韩全角字符占 2 列，其余占 1 列）。
fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| {
            let w = matches!(c as u32,
                0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3
                | 0xF900..=0xFAFF | 0xFE30..=0xFE6F | 0xFF00..=0xFF60
                | 0xFFE0..=0xFFE6 | 0x20000..=0x3FFFD);
            if w { 2 } else { 1 }
        })
        .sum()
}

/// 按显示宽度补空格，让横幅的右边框对齐（宽度不够就原样返回）。
fn pad_display(s: &str, width: usize) -> String {
    let pad = width.saturating_sub(display_width(s));
    format!("{s}{}", " ".repeat(pad))
}

/// 从可执行文件位置往上找仓库根（认 tools/asr_sidecar.py）。
fn find_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let mut d = exe.parent().map(Path::to_path_buf);
        for _ in 0..6 {
            let Some(cur) = d else { break };
            if cur.join("tools").join("asr_sidecar.py").exists() {
                return cur;
            }
            d = cur.parent().map(Path::to_path_buf);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn resolve_path(root: &Path, p: &str) -> PathBuf {
    let pb = PathBuf::from(p);
    if pb.is_absolute() {
        pb
    } else {
        root.join(pb)
    }
}

/// 解释器候选文件名(按优先级)。
#[cfg(windows)]
const PY_NAMES: [&str; 3] = ["python.exe", "python3.exe", "py.exe"];
#[cfg(not(windows))]
const PY_NAMES: [&str; 3] = ["python3", "python", "py"];

/// 探一个解释器能不能真的跑起来(拿不到退出码就当不行)。
fn python_works(p: &Path) -> bool {
    let mut cmd = std::process::Command::new(p);
    cmd.arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 无控制台模式（双击 exe / 自启 / 托盘重启）下探测解释器时不要闪黑框。
        cmd.creation_flags(0x0800_0000);
    }
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

/// 列出**绝对路径**的候选解释器(只做存在性检查,不执行)。
///
/// 只收绝对路径是刻意的:给 `Command::new("python")` 一个裸名字时,CreateProcess
/// 走的是 Windows 搜索顺序 —— **当前目录排在系统目录和 PATH 之前**。在仓库根丢一个
/// 假 `python.exe`,双击启动的 ouuutput 就会把它当解释器跑起来(体检报告 §4.2)。
/// 所以:空 PATH 项和相对项一律跳过(那正是「先看当前目录」那一段),
/// `where python` 也帮不上忙 —— 它同样先搜当前目录。
fn python_candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if p.is_absolute() && p.is_file() && !out.contains(&p) {
            out.push(p);
        }
    };

    // 1) PATH(**只认绝对目录**)
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            if !dir.is_absolute() {
                continue;
            }
            for n in PY_NAMES {
                push(dir.join(n));
            }
        }
    }

    // 2) 常见安装位置(python.org 安装器 / 微软商店别名 / py 启动器的目标)。
    //    为什么还要这一份:很多人装 Python 时没勾「Add to PATH」,上面那一条就全军覆没,
    //    而这里列的位置就是注册表 PythonCore\InstallPath 指的那几个目录。
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        for n in PY_NAMES {
            push(local.join("Microsoft").join("WindowsApps").join(n));
        }
        let dir = local.join("Programs").join("Python");
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut subs: Vec<PathBuf> = rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_dir())
                .collect();
            // 名字倒序 = 新版优先(Python310/311/312 的字典序恰好等于版本序)
            subs.sort();
            for d in subs.into_iter().rev() {
                for n in PY_NAMES {
                    push(d.join(n));
                }
            }
        }
    }
    for pf in ["ProgramFiles", "PROGRAMFILES", "ProgramFiles(x86)"] {
        if let Some(p) = std::env::var_os(pf) {
            let dir = PathBuf::from(p).join("Python");
            if let Ok(rd) = std::fs::read_dir(&dir) {
                let mut subs: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                subs.sort();
                for d in subs.into_iter().rev() {
                    for n in PY_NAMES {
                        push(d.join(n));
                    }
                }
            }
        }
    }
    out
}

/// 找一个能用的 Python,并**固定成绝对路径**(体检报告 §4.2)。
///
/// 优先级:`OUUUTPUT_PYTHON`(非空则**原样**用它 —— 便携版启动器写进去的就是绝对路径,
/// 必须尊重)→ **exe 旁边的 `runtime\`(便携包自带)** → 上面那份绝对路径候选表里第一个
/// **真能跑起来**的 → 都没有就报错。**不再退回裸 `python`**:宁可起不来,也不要悄悄跑一个
/// 可能来自当前目录的解释器。
///
/// 自带运行时排在候选表之前是刻意的:绿色包的承诺是「别人电脑上不用装任何东西」。
/// 这条只写在 `start.bat` 里是不够的 —— 快捷方式/第三方启动器直接双击 exe 时
/// 没人会替它设 `OUUUTPUT_PYTHON`,它就会去 PATH 上抓一个恰好没装 `sherpa_onnx`
/// 的 Python(2026-11-18 就这样闪退过一次)。
fn resolve_python() -> Result<String> {
    if let Ok(p) = std::env::var("OUUUTPUT_PYTHON") {
        let p = p.trim();
        if !p.is_empty() {
            return Ok(p.to_string());
        }
    }
    // 便携包自带运行时:<exe目录>\runtime\ ,或上一级(打包时 exe 与 runtime 平级)。
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let mut bundled: Vec<PathBuf> = vec![dir.join("runtime").join(PY_NAMES[0])];
            if let Some(up) = dir.parent() {
                bundled.push(up.join("runtime").join(PY_NAMES[0]));
            }
            for c in bundled {
                if c.is_file() && python_works(&c) {
                    return Ok(c.display().to_string());
                }
            }
        }
    }
    let cands = python_candidates();
    for c in &cands {
        if python_works(c) {
            return Ok(c.display().to_string());
        }
    }
    let tried = if cands.is_empty() {
        "(没找到任何候选)".to_string()
    } else {
        cands
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(" / ")
    };
    anyhow::bail!(
        "找不到可用的 Python 解释器(只认绝对路径,已排除当前目录)。\n\
         装一个 Python 3.8+,或在 ouuutput.conf 里写 `python = C:\\...\\python.exe`,\n\
         或设环境变量 OUUUTPUT_PYTHON。\n探过的候选:{tried}"
    )
}

// ------------------------------------------------- 配置：命令行 > ouuutput.conf > 默认
struct Args<'a> {
    cli: &'a [String],
    st: &'a Settings,
}

impl<'a> Args<'a> {
    fn raw(&self, key: &str, cli_key: &str) -> Option<String> {
        opt(self.cli, cli_key).or_else(|| self.st.raw(key))
    }
    fn s(&self, key: &str, cli_key: &str) -> Option<String> {
        opt(self.cli, cli_key).or_else(|| self.st.s(key))
    }
    fn b(&self, key: &str, on: &str, off: &str, dflt: bool) -> bool {
        if flag(self.cli, on) {
            return true;
        }
        if flag(self.cli, off) {
            return false;
        }
        self.st.b(key).unwrap_or(dflt)
    }
    fn f(&self, key: &str, cli_key: &str, dflt: f64) -> Result<f64> {
        match self.s(key, cli_key) {
            Some(v) => v
                .trim()
                .parse::<f64>()
                .with_context(|| format!("配置项 {key} 不是数字: {v}")),
            None => Ok(dflt),
        }
    }

    fn u(&self, key: &str, cli_key: &str, dflt: usize) -> Result<usize> {
        match self.s(key, cli_key) {
            Some(v) => v
                .trim()
                .parse::<usize>()
                .with_context(|| format!("配置项 {key} 不是整数: {v}")),
            None => Ok(dflt),
        }
    }
}

fn parse_post_rewrite_mode(raw: Option<&str>) -> String {
    match raw.map(|s| s.trim().to_ascii_lowercase()) {
        None => "auto".to_string(),
        Some(s) if s.is_empty() => "auto".to_string(),
        Some(s) if matches!(s.as_str(), "auto" | "hud" | "off") => s,
        Some(other) => {
            eprintln!("[ouuutput] ⚠ 未知配置 post_rewrite={other}，安全回退为 hud（仅 HUD 建议）");
            "hud".to_string()
        }
    }
}

fn parse_lenient_usize(key: &str, raw: Option<&str>, dflt: usize, lo: usize, hi: usize) -> usize {
    let Some(v) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return dflt.clamp(lo, hi);
    };
    match v.parse::<usize>() {
        Ok(n) => n.clamp(lo, hi),
        Err(_) => {
            eprintln!("[ouuutput] ⚠ 配置项 {key}={v} 不是有效正整数，回退默认值 {dflt}");
            dflt.clamp(lo, hi)
        }
    }
}

fn parse_lenient_f64(key: &str, raw: Option<&str>, dflt: f64, lo: f64, hi: f64) -> f64 {
    let Some(v) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return dflt.clamp(lo, hi);
    };
    match v.parse::<f64>() {
        Ok(n) if n.is_finite() => n.clamp(lo, hi),
        _ => {
            eprintln!("[ouuutput] ⚠ 配置项 {key}={v} 不是有效有限数字，回退默认值 {dflt}");
            dflt.clamp(lo, hi)
        }
    }
}

const DEFAULT_PRIVATE_EXES: &[&str] = &[
    "1password.exe",
    "keepass.exe",
    "keepassxc.exe",
    "bitwarden.exe",
    "enpass.exe",
    "dashlane.exe",
    "lastpass.exe",
];

fn default_private_exes() -> Vec<String> {
    DEFAULT_PRIVATE_EXES.iter().map(|s| (*s).to_string()).collect()
}

fn parse_exe_list(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split([',', ';'])
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

#[derive(Clone)]
struct Cfg {
    python: PathBuf,
    script: PathBuf,
    asr_engine: String,
    tinyasr_dir: PathBuf,
    tinyasr_dll: PathBuf,
    model_dir: PathBuf,
    punct_dir: Option<PathBuf>,
    hotwords: Option<PathBuf>,
    threads: u32,
    beam: bool,
    itn: bool,
    throttle_ms: u32,
    rule1: f64,
    rule2: f64,
    rule3: f64,
    /// 标点策略：keep（默认，原样）| space（中文标点转空格，保留问号）
    punct_mode: String,
    /// 英文拆字合并开关（默认开：'R E A' -> 'REA'）
    merge_terms: bool,
    /// 上下文偏置用的临时热词文件（由光标前文生成，每句可能不同；不存在就跳过）
    hotwords_extra: Option<PathBuf>,
    /// 只有内置 run 侧车会接收个人词库路径，不把内容放进命令行。
    personal_words: Option<PathBuf>,
    /// 上下文偏置总开关（`ctx_bias`）。
    ctx_bias: bool,
    /// 英文大小写修复(`fix_case`)。
    fix_case: bool,
    /// 上屏方式策略(`ime_wmchar`):auto(默认)| on | off | nostream | pebrel | tsf。
    /// 目标窗口挂着输入法时,注入的字母会被输入法吃掉(中文不受影响),这时改用
    /// 窗口消息通道(`SendMessageTimeout(WM_CHAR)`)绕开键盘那条链;`pebrel` 则完全不发按键,把整句放进
    /// Pebrel 自己的组合态缓冲层;`tsf` 则经命名管道交给目标进程里的 TSF 薄壳
    /// (唯一能打进管理员权限窗口的通道)。见 `ouuutput_core::inject::decide_key_mode`。
    ime_wmchar: String,
    /// 二遍重打(高精度模式,`twopass`):松键后用更准的模型把整句重解一遍。
    twopass: bool,
    /// 二遍重打用的模型目录(只有 `twopass` 打开时才会传给 sidecar)。
    twopass_model_dir: PathBuf,
    /// 额外的焦点变更诊断；目标核验始终开启。
    focus_guard: bool,
    /// 流式语义纠错模式：off | local | cloud
    rewrite_mode: String,
    rewrite_local_model: PathBuf,
    rewrite_local_server: PathBuf,
    rewrite_local_threads: u32,
    rewrite_cloud_url: String,
    rewrite_cloud_model: String,
    rewrite_cloud_key_env: String,
    rewrite_cloud_key_cmd: String,
    rewrite_cloud_api_key: String,
    auto_learn: bool,
    /// 贴后云端改写模式：auto | hud | off
    post_rewrite: String,
    post_rewrite_max_bs: usize,
    post_rewrite_max_ratio: f64,
    post_rewrite_window_ms: u64,
    post_rewrite_exclude: Vec<String>,
    post_rewrite_private: Vec<String>,
    post_rewrite_strict_private: bool,
    /// 可选上屏后 Hook（默认 None 关闭；显式配置后经 stdin 传 JSON，无 shell，2s 硬超时）。
    post_commit_hook: Option<String>,
}

impl Cfg {
    fn effective_post_rewrite(&self, streaming: bool) -> &str {
        if streaming {
            "off"
        } else {
            self.post_rewrite.as_str()
        }
    }

    fn cloud_ready(&self) -> bool {
        !self.rewrite_cloud_url.trim().is_empty() && !self.rewrite_cloud_model.trim().is_empty()
    }

    fn asr_args(&self, streaming: bool) -> Vec<String> {
        let is_tiny = self.asr_engine == "tinyasr";
        let threads = if is_tiny { self.threads.max(6) } else { self.threads };
        let mut v = vec![
            "--engine".to_string(),
            if is_tiny { "tinyasr" } else { "xasr" }.to_string(),
            "--model-dir".to_string(),
            self.model_dir.display().to_string(),
            "--threads".to_string(),
            threads.to_string(),
            "--throttle-ms".to_string(),
            self.throttle_ms.to_string(),
        ];
        if is_tiny {
            v.push("--tinyasr-dir".to_string());
            v.push(self.tinyasr_dir.display().to_string());
            v.push("--tinyasr-dll".to_string());
            v.push(self.tinyasr_dll.display().to_string());
        }
        if let Some(p) = &self.punct_dir {
            v.push("--punct-dir".to_string());
            v.push(p.display().to_string());
        }
        if let Some(h) = &self.hotwords {
            v.push("--hotwords".to_string());
            v.push(h.display().to_string());
        }
        if self.beam {
            v.push("--beam".to_string());
        }
        if !self.itn {
            v.push("--no-itn".to_string());
        }
        if self.punct_mode != "keep" {
            v.push("--punct-mode".to_string());
            v.push(self.punct_mode.clone());
        }
        if !self.merge_terms {
            v.push("--no-merge-terms".to_string());
        }
        if !self.fix_case {
            v.push("--no-fix-case".to_string());
        }
        // 二遍重打:只有开了才传 —— sidecar 那边是「不传就**不加载**二遍模型」,
        // 所以关着的时候启动时间和内存都跟以前一模一样。
        if self.twopass {
            v.push("--twopass".to_string());
            v.push("--twopass-model-dir".to_string());
            v.push(self.twopass_model_dir.display().to_string());
        }
        // 注意:**不能**在这里判 `extra.exists()` —— 这个文件是 run 主循环在第一句开始时
        // 才创建的，而 asr_args 是在 spawn（更早）时调的。早期判存在会让这个参数永远传不出去，
        // 偏置就静默失效了。sidecar 那边对"文件不存在"是容忍的（返回 None）。
        if let Some(extra) = &self.hotwords_extra {
            v.push("--hotwords-extra".to_string());
            v.push(extra.display().to_string());
        }
        if let Some(path) = &self.personal_words {
            v.push("--personal-words".to_string());
            v.push(path.display().to_string());
            if !self.ctx_bias {
                v.push("--no-ctx-bias".to_string());
            }
        }
        v.push("--rule1".to_string());
        v.push(self.rule1.to_string());
        v.push("--rule2".to_string());
        v.push(self.rule2.to_string());
        v.push("--rule3".to_string());
        v.push(self.rule3.to_string());
        v.push("--rewrite-mode".to_string());
        v.push(self.rewrite_mode.clone());
        v.push("--post-rewrite".to_string());
        v.push(self.effective_post_rewrite(streaming).to_string());
        if !self.rewrite_local_model.as_os_str().is_empty() {
            v.push("--rewrite-local-model".to_string());
            v.push(self.rewrite_local_model.display().to_string());
        }
        if !self.rewrite_local_server.as_os_str().is_empty() {
            v.push("--rewrite-local-server".to_string());
            v.push(self.rewrite_local_server.display().to_string());
        }
        v.push("--rewrite-local-threads".to_string());
        v.push(self.rewrite_local_threads.to_string());
        if !self.rewrite_cloud_url.is_empty() {
            v.push("--rewrite-cloud-url".to_string());
            v.push(self.rewrite_cloud_url.clone());
        }
        if !self.rewrite_cloud_model.is_empty() {
            v.push("--rewrite-cloud-model".to_string());
            v.push(self.rewrite_cloud_model.clone());
        }
        if !self.rewrite_cloud_key_env.is_empty() {
            v.push("--rewrite-cloud-key-env".to_string());
            v.push(self.rewrite_cloud_key_env.clone());
        }
        if !self.auto_learn {
            v.push("--no-auto-learn".to_string());
        }
        v
    }

    fn spawn(&self, streaming: bool) -> Result<Sidecar> {
        let mut extra: Vec<(&str, &str)> = Vec::new();
        if !self.rewrite_cloud_api_key.is_empty() {
            extra.push((self.rewrite_cloud_key_env.as_str(), self.rewrite_cloud_api_key.as_str()));
        }
        if !self.rewrite_cloud_key_cmd.is_empty() {
            extra.push(("OUUUTPUT_REWRITE_KEY_CMD", self.rewrite_cloud_key_cmd.as_str()));
        }
        let mut s = Sidecar::spawn_with_env(
            &self.python,
            &self.script,
            &self.asr_args(streaming),
            &extra,
        )?;
        s.wait_ready(Duration::from_secs(300))?;
        Ok(s)
    }

    fn describe(&self) {
        let model_label = if self.asr_engine == "tinyasr" {
            "tinyasr-zh-35mb".to_string()
        } else {
            self.model_dir
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        };
        println!(
            "[ouuutput] 引擎={}  模型={}  标点={}  ITN={}  纠错={}  热词={}",
            self.asr_engine,
            model_label,
            match &self.punct_dir {
                Some(_) => "开",
                None => "关",
            },
            if self.itn { "开" } else { "关" },
            self.rewrite_mode,
            match &self.hotwords {
                Some(h) => h.display().to_string(),
                None => "无".to_string(),
            }
        );
    }
}

fn cfg(a: &Args) -> Result<Cfg> {
    let root = find_root();

    let model_dir = resolve_path(
        &root,
        &a.s("model_dir", "--model-dir")
            .unwrap_or_else(|| format!("models/{DEFAULT_MODEL}")),
    );
    if !model_dir.is_dir() {
        anyhow::bail!(
            "找不到模型目录: {}\n提示：把模型放到 {}\\models\\，或用 --model-dir 指定",
            model_dir.display(),
            root.display()
        );
    }

    // 标点：默认开，目录不存在就明确说一声然后关掉
    let punct_dir = if a.b("punct", "--punct", "--no-punct", true) {
        let p = resolve_path(
            &root,
            &a.s("punct_dir", "--punct-dir")
                .unwrap_or_else(|| format!("models/{DEFAULT_PUNCT}")),
        );
        if p.is_dir() {
            Some(p)
        } else {
            eprintln!(
                "[ouuutput] 标点模型不在 {} —— 本次不加标点",
                p.display()
            );
            None
        }
    } else {
        None
    };

    // 热词：命令行/配置指定的一定要存在，否则报错；默认位置存在就用
    let hotwords = match a.s("hotwords", "--hotwords") {
        Some(h) => {
            let p = resolve_path(&root, &h);
            if p.is_file() {
                Some(p)
            } else {
                anyhow::bail!("热词文件不存在: {}", p.display());
            }
        }
        None => {
            let p = root.join(HOTWORDS_NAME);
            if p.is_file() {
                Some(p)
            } else {
                None
            }
        }
    };

    let script = match a.s("script", "--script") {
        Some(p) => resolve_path(&root, &p),
        None => root.join("tools").join("asr_sidecar.py"),
    };
    if !script.exists() {
        anyhow::bail!("找不到 sidecar 脚本: {}", script.display());
    }
    let python = match a.s("python", "--python") {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(resolve_python()?),
    };

    // 二遍重打**默认关**(2026-11-01 回退)。
    //
    // 为什么回退:上线后用户实测反馈"长句识别怪怪的、还有一句重复上屏"——
    // 离线重解在长句上既是**时间**问题(每 1 秒语音 60~70ms,20s 句子 ≈ 1s),
    // 也是**准确度**问题:SenseVoice 自己的错会**盖掉流式本来对的结果**(它是有权覆盖的),
    // 而流式那边是用户边说边看着改的、他心里的"原文"是那一版。
    // 要再开:--twopass(或配置 twopass = true)。重新启用前必须先解决"重复上屏"。
    let mut twopass = a.b("twopass", "--twopass", "--no-twopass", false);
    let twopass_model_dir = resolve_path(
        &root,
        &a.s("twopass_model_dir", "--twopass-model-dir")
            .unwrap_or_else(|| format!("models/{DEFAULT_TWOPASS_MODEL}")),
    );
    if twopass && !twopass_model_dir.is_dir() {
        eprintln!(
            "[ouuutput] ⚠ 找不到二遍重打模型目录,本次降级为单遍(更准的那一遍不跑):{}\n\
             [ouuutput]    想要它:powershell -File scripts\\fetch_models.ps1 -Variant sensevoice -NoPunct",
            twopass_model_dir.display()
        );
        twopass = false;
    }

    // 上下文偏置总开关：run 用它决定要不要写偏置文件，sidecar 用它决定要不要挂 per-stream 热词。
    let ctx_bias = a.b("ctx_bias", "--ctx-bias", "--no-ctx-bias", true);
    let tinyasr_dir = resolve_path(&root, "models/tinyasr-zh");
    let tinyasr_dll = resolve_path(&root, "tools/tinyasr.dll");
    let mut asr_engine = a
        .s("asr_engine", "--asr-engine")
        .unwrap_or_else(|| "xasr".to_string())
        .to_ascii_lowercase();
    if asr_engine != "tinyasr" {
        asr_engine = "xasr".to_string();
    } else if !tinyasr_ready(&tinyasr_dll, &tinyasr_dir) {
        eprintln!(
            "[ouuutput] ⚠ 缺少 TinyASR 文件（需要 {} 与 {}\\zh.tzf, silero_vad.onnx），自动回退 X-ASR 160ms",
            tinyasr_dll.display(),
            tinyasr_dir.display()
        );
        asr_engine = "xasr".to_string();
    }

    let rewrite_local_model = resolve_path(
        &root,
        &a.s("rewrite_local_model", "--rewrite-local-model")
            .unwrap_or_else(|| "models/rewrite/chinese-text-correction-1.5b.Q4_K_M.gguf".to_string()),
    );
    let rewrite_local_server = find_rewrite_server(&root, a.s("rewrite_local_server", "--rewrite-local-server"));
    let rewrite_local_threads = a.u("rewrite_local_threads", "--rewrite-local-threads", 4)? as u32;
    let rewrite_cloud_url = a.s("rewrite_cloud_url", "--rewrite-cloud-url").unwrap_or_default().trim().to_string();
    let rewrite_cloud_model = a.s("rewrite_cloud_model", "--rewrite-cloud-model").unwrap_or_default().trim().to_string();
    let rewrite_cloud_key_env = a
        .s("rewrite_cloud_key_env", "--rewrite-cloud-key-env")
        .unwrap_or_else(|| "OUUUTPUT_REWRITE_API_KEY".to_string())
        .trim()
        .to_string();
    let rewrite_cloud_key_cmd = a.s("rewrite_cloud_key_cmd", "--rewrite-cloud-key-cmd").unwrap_or_default().trim().to_string();
    let rewrite_cloud_api_key = a.s("rewrite_cloud_api_key", "--rewrite-cloud-api-key").unwrap_or_default().trim().to_string();
    let mut rewrite_mode = a
        .s("rewrite_mode", "--rewrite-mode")
        .unwrap_or_else(|| {
            if rewrite_local_ready(&rewrite_local_model, &rewrite_local_server) {
                "local".to_string()
            } else {
                "off".to_string()
            }
        })
        .trim()
        .to_ascii_lowercase();
    if !matches!(rewrite_mode.as_str(), "off" | "local" | "cloud") {
        rewrite_mode = "off".to_string();
    } else if rewrite_mode == "local" && !rewrite_local_ready(&rewrite_local_model, &rewrite_local_server) {
        eprintln!(
            "[ouuutput] ⚠ 缺少本地纠错模型或 llama-server（{}），语义纠错暂退回仅拼音热词",
            rewrite_local_model.display()
        );
        rewrite_mode = "off".to_string();
    }

    let post_rewrite = parse_post_rewrite_mode(a.s("post_rewrite", "--post-rewrite").as_deref());
    let post_rewrite_max_bs = parse_lenient_usize(
        "post_rewrite_max_bs",
        a.s("post_rewrite_max_bs", "--post-rewrite-max-bs").as_deref(),
        24,
        1,
        64,
    );
    let post_rewrite_max_ratio = parse_lenient_f64(
        "post_rewrite_max_ratio",
        a.s("post_rewrite_max_ratio", "--post-rewrite-max-ratio").as_deref(),
        0.60,
        0.10,
        1.00,
    );
    let post_rewrite_window_ms = parse_lenient_usize(
        "post_rewrite_window_ms",
        a.s("post_rewrite_window_ms", "--post-rewrite-window-ms").as_deref(),
        4000,
        500,
        8000,
    ) as u64;
    let post_rewrite_exclude =
        parse_exe_list(a.s("post_rewrite_exclude", "--post-rewrite-exclude").as_deref());
    let (post_rewrite_private, default_strict_private) =
        match a.raw("post_rewrite_private", "--post-rewrite-private") {
            None => (default_private_exes(), false),
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty()
                    || matches!(trimmed.to_ascii_lowercase().as_str(), "none" | "-")
                {
                    (Vec::new(), false)
                } else {
                    (parse_exe_list(Some(trimmed)), true)
                }
            }
        };
    let post_rewrite_strict_private = a.b(
        "post_rewrite_strict_private",
        "--post-rewrite-strict-private",
        "--no-post-rewrite-strict-private",
        default_strict_private,
    );
    let post_commit_hook = a
        .s("post_commit_hook", "--post-commit-hook")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.contains(['\r', '\n', '\0']) {
                s
            } else {
                resolve_path(&root, &s).display().to_string()
            }
        });

    Ok(Cfg {
        python,
        script,
        asr_engine,
        tinyasr_dir,
        tinyasr_dll,
        model_dir,
        punct_dir,
        hotwords,
        threads: a.u("threads", "--threads", 2)? as u32,
        beam: a.b("beam", "--beam", "--no-beam", false),
        itn: a.b("itn", "--itn", "--no-itn", true),
        throttle_ms: a.u("throttle_ms", "--throttle-ms", 80)? as u32,
        // 断句门槛：1.5s 太小 —— 用户"说着说着想很久"会被切碎成好几句。
        // 拉到 10s（用户明确要求）。代价：说完一句后要等 10s 才落定稿，
        // 但松手（finish）仍然立刻定稿，所以正常使用不受影响 ——
        // 只有"按住不放、中途停顿"的情况才走这条兜底。
        rule1: a.f("rule1", "--rule1", 15.0)?,
        rule2: a.f("rule2", "--rule2", 15.0)?,
        rule3: a.f("rule3", "--rule3", 20.0)?,
        punct_mode: a
            .s("punct_mode", "--punct-mode")
            .unwrap_or_else(|| "keep".to_string())
            .to_ascii_lowercase(),
        merge_terms: a.b("merge_terms", "--merge-terms", "--no-merge-terms", true),
        fix_case: a.b("fix_case", "--fix-case", "--no-fix-case", true),
        ime_wmchar: a
            .s("ime_wmchar", "--ime-wmchar")
            .unwrap_or_else(|| "auto".to_string())
            .to_ascii_lowercase(),
        twopass,
        twopass_model_dir,
        // 仅额外记录焦点诊断，目标核验始终启用。
        focus_guard: a.b("focus_guard", "--focus-guard", "--no-focus-guard", false),
        rewrite_mode,
        rewrite_local_model,
        rewrite_local_server,
        rewrite_local_threads,
        rewrite_cloud_url,
        rewrite_cloud_model,
        rewrite_cloud_key_env,
        rewrite_cloud_key_cmd,
        rewrite_cloud_api_key,
        auto_learn: a.b("auto_learn", "--auto-learn", "--no-auto-learn", true),
        post_rewrite,
        post_rewrite_max_bs,
        post_rewrite_max_ratio,
        post_rewrite_window_ms,
        post_rewrite_exclude,
        post_rewrite_private,
        post_rewrite_strict_private,
        post_commit_hook,
        ctx_bias,
        personal_words: None,
        // 上下文偏置的临时热词文件：默认放仓库根下 .ctx_hotwords.txt，由 run 主循环写。
        // 关掉偏置时给 None —— 这样 sidecar 连 per-stream 热词都不会去碰。
        hotwords_extra: if ctx_bias {
            a.s("ctx_hotwords", "--ctx-hotwords")
                .map(|p| resolve_path(&find_root(), &p))
                .or_else(|| Some(find_root().join(".ctx_hotwords.txt")))
        } else {
            None
        },
    })
}

fn args_of() -> (Settings, PathBuf) {
    let root = find_root();
    let st = Settings::load(&root.join(CONF_NAME));
    (st, root)
}

mod commands;
use commands::{cmd_config, cmd_devices, cmd_probe, cmd_record, cmd_render, cmd_replay};

// ------------------------------------------------------------------ 上屏
/// 悬浮条当前是否该显示（托盘开关的实时值）。
fn overlay_enabled() -> bool {
    OVERLAY_MODE.load(std::sync::atomic::Ordering::Relaxed) != 0
}

fn overlay_mode() -> u32 {
    OVERLAY_MODE.load(std::sync::atomic::Ordering::Relaxed)
}

/// 单调递增的预览代号：连续切换配色或滑档时让上一条计时线程作废，
/// 保证最后一次点击至少稳定展示 2.6 秒再淡出，不再刚亮一下就消失。
static PREVIEW_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const PREVIEW_HOLD_MS: u64 = 2600;

/// 调完边缘光参数或颜色后立刻亮 2.6 秒演示再淡出（多击不互相打断）。
fn edge_demo() {
    use std::sync::atomic::Ordering as O;
    if overlay_mode() != 3 {
        OVERLAY_MODE.store(3, O::Relaxed);
        if ov_get().is_none() {
            if let Some(o) = Overlay::ensure() {
                ov_put(Some(o));
            }
        }
    }
    let gen = PREVIEW_GEN.fetch_add(1, O::Relaxed) + 1;
    if let Some(o) = ov_get() {
        o.show_edge();
        let ov2 = o.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(PREVIEW_HOLD_MS));
            if PREVIEW_GEN.load(O::Relaxed) == gen {
                ov2.fade_edge();
            }
        });
    }
}

/// 调完流光光晕参数或配色后立刻亮 2.6 秒演示再淡出（多击不互相打断）。
fn halo_demo() {
    use std::sync::atomic::Ordering as O;
    if overlay_mode() != 4 {
        OVERLAY_MODE.store(4, O::Relaxed);
        if ov_get().is_none() {
            ov_put(Overlay::ensure());
        }
    }
    let gen = PREVIEW_GEN.fetch_add(1, O::Relaxed) + 1;
    if let Some(o) = ov_get() {
        o.show_halo();
        let ov2 = o.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(PREVIEW_HOLD_MS));
            if PREVIEW_GEN.load(O::Relaxed) == gen {
                ov2.fade_halo();
            }
        });
    }
}

/// 切换/改配色时预览悬浮声波 2.6 秒，之后平滑淡出（支持期间鼠标左键拖动定位）。
fn orb_demo() {
    use std::sync::atomic::Ordering as O;
    if overlay_mode() != 2 {
        OVERLAY_MODE.store(2, O::Relaxed);
        if ov_get().is_none() {
            ov_put(Overlay::ensure());
        }
    }
    let gen = PREVIEW_GEN.fetch_add(1, O::Relaxed) + 1;
    if let Some(o) = ov_get() {
        o.preview_orb(PREVIEW_HOLD_MS);
        let ov2 = o.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(PREVIEW_HOLD_MS));
            if PREVIEW_GEN.load(O::Relaxed) == gen {
                ov2.fade_orb();
            }
        });
    }
}

/// 切换/改大小时预览纯白流体圆环 2.6 秒，之后平滑淡出（支持期间鼠标左键拖动定位）。
fn ring_demo() {
    use std::sync::atomic::Ordering as O;
    if overlay_mode() != 5 {
        OVERLAY_MODE.store(5, O::Relaxed);
        if ov_get().is_none() {
            ov_put(Overlay::ensure());
        }
    }
    let gen = PREVIEW_GEN.fetch_add(1, O::Relaxed) + 1;
    if let Some(o) = ov_get() {
        o.preview_ring(PREVIEW_HOLD_MS);
        let ov2 = o.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(PREVIEW_HOLD_MS));
            if PREVIEW_GEN.load(O::Relaxed) == gen {
                ov2.fade_ring();
            }
        });
    }
}

fn parse_size_preset(raw: Option<String>) -> ouuutput_core::overlay::IndicatorSize {
    use ouuutput_core::overlay::IndicatorSize;
    match raw.as_deref().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("small" | "s" | "0" | "小") => IndicatorSize::Small,
        Some("large" | "l" | "2" | "大") => IndicatorSize::Large,
        _ => IndicatorSize::Medium,
    }
}
fn parse_ring_sens(raw: Option<String>) -> ouuutput_core::overlay::RingSens {
    use ouuutput_core::overlay::RingSens;
    match raw.as_deref().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("low" | "l" | "0" | "低") => RingSens::Low,
        Some("high" | "h" | "2" | "高") => RingSens::High,
        _ => RingSens::Medium,
    }
}
fn halo_param_idxs() -> (usize, usize, usize) {
    use ouuutput_core::tray as T;
    let nearest = |vals: &[f32], cur: f32| -> usize {
        let mut best = 0;
        let mut best_d = f32::MAX;
        for (i, v) in vals.iter().enumerate() {
            let d = (v - cur).abs();
            if d < best_d {
                best_d = d;
                best = i;
            }
        }
        best
    };
    let cfg = ouuutput_core::overlay::halo_config();
    let blurs: [f32; 3] = [
        T::HALO_SPREAD_CHOICES[0].0,
        T::HALO_SPREAD_CHOICES[1].0,
        T::HALO_SPREAD_CHOICES[2].0,
    ];
    (
        nearest(&blurs, cfg.blur_radius),
        nearest(&T::HALO_SPEED_CHOICES, cfg.flow_speed),
        nearest(&T::HALO_OPACITY_CHOICES, cfg.opacity),
    )
}
fn halo_cfg_of(a: &Args) -> Result<GlowConfig> {
    Ok(GlowConfig {
        blur_radius: a.f("halo_blur", "--halo-blur", GLOW_CONFIG.blur_radius as f64)? as f32,
        flow_speed: a.f("halo_speed", "--halo-speed", GLOW_CONFIG.flow_speed as f64)? as f32,
        peak_thickness: a.f("halo_peak", "--halo-peak", GLOW_CONFIG.peak_thickness as f64)? as f32,
        valley_thickness: a.f("halo_valley", "--halo-valley", GLOW_CONFIG.valley_thickness as f64)? as f32,
        dynamics: a.f("halo_dynamics", "--halo-dynamics", GLOW_CONFIG.dynamics as f64)? as f32,
        opacity: a.f("halo_opacity", "--halo-opacity", GLOW_CONFIG.opacity as f64)? as f32,
        rim_opacity: a.f("halo_rim", "--halo-rim", GLOW_CONFIG.rim_opacity as f64)? as f32,
    })
}

fn halo_tint_code_of() -> usize {
    ouuutput_core::overlay::halo_tint_code(ouuutput_core::overlay::halo_tint()) as usize
}

/// 当前边缘光三档参数最接近哪一档(托盘菜单打勾用)。
///
/// 用"最接近"而不是"记住上次点了哪档":配置里可能写的是任意数值(比如 `edge_spread = 63`),
/// 菜单得显示它落在哪一档附近,而不是显示一个从来没被点过的档位。
/// 当前边缘光帧率落在哪一档(托盘勾选用)。
fn edge_fps_idx() -> usize {
    use ouuutput_core::overlay as O;
    let cur = O::edge_fps();
    let mut best = 0;
    let mut best_d = u32::MAX;
    for (i, v) in ouuutput_core::tray::EDGE_FPS_CHOICES.iter().enumerate() {
        let d = v.abs_diff(cur);
        if d < best_d {
            best_d = d;
            best = i;
        }
    }
    best
}

fn edge_param_idxs() -> (usize, usize, usize) {
    use ouuutput_core::tray as T;
    let nearest = |vals: &[f32], cur: f32| -> usize {
        let mut best = 0;
        let mut best_d = f32::MAX;
        for (i, v) in vals.iter().enumerate() {
            let d = (v - cur).abs();
            if d < best_d {
                best_d = d;
                best = i;
            }
        }
        best
    };
    let spread = ouuutput_core::overlay::edge_spread() as f32;
    let spread_vals: Vec<f32> = T::EDGE_SPREAD_CHOICES.iter().map(|v| *v as f32).collect();
    (
        nearest(&spread_vals, spread),
        nearest(&T::EDGE_PEAK_CHOICES, ouuutput_core::overlay::edge_peak()),
        nearest(&T::EDGE_SPEED_CHOICES, ouuutput_core::overlay::edge_speed()),
    )
}

/// 当前边缘光颜色的菜单序号(0=白 1=彩虹 2=暖橙 3=青蓝 4=极光)。
fn tint_code_of() -> usize {
    match ouuutput_core::overlay::edge_tint() {
        EdgeTint::White => 0,
        EdgeTint::Rainbow => 1,
        EdgeTint::Amber => 2,
        EdgeTint::Cyan => 3,
        EdgeTint::Aurora => 4,
    }
}

/// 全局悬浮条槽位。
///
/// 为什么是全局而不是从 `RunOpts` 里传引用：托盘开关可以在**运行中**把窗口建起来，
/// 而 worker 手里的 `Option<&Overlay>` 是启动那一刻的快照 —— 建了它也看不见。
/// 槽位是唯一真源，worker 每次要用时现取。
static OV_SLOT: std::sync::Mutex<Option<Overlay>> = std::sync::Mutex::new(None);

fn ov_put(o: Option<Overlay>) {
    if let Ok(mut g) = OV_SLOT.lock() {
        *g = o;
    }
}

fn ov_get() -> Option<Overlay> {
    OV_SLOT.lock().ok().and_then(|g| g.clone())
}

/// 进入录音状态：按当前模式显示悬浮声波、纯白流体圆环或流光光晕（细条与边缘光已注释停用）。
fn ov_record_start(_o: &Option<Overlay>) {
    if !overlay_enabled() {
        return;
    }
    if let Some(ov) = ov_get() {
        match overlay_mode() {
            2 => ov.show_orb(),
            // 3 => ov.show_edge(), // 边缘光已注释停用
            4 => ov.show_halo(),
            5 => ov.show_ring(),
            // 1 => ov.show_bar(""), // 细条已注释停用
            _ => {}
        }
    }
}

/// 录音结束（松手）：当前活跃的视觉反馈平滑淡出。
fn ov_record_end(_o: &Option<Overlay>) {
    if !overlay_enabled() {
        return;
    }
    if let Some(ov) = ov_get() {
        match overlay_mode() {
            2 => ov.fade_orb(),
            // 3 => ov.fade_edge(), // 边缘光已注释停用
            4 => ov.fade_halo(),
            5 => ov.fade_ring(),
            _ => {}
        }
    }
}

/// 推一帧音量给悬浮球。
fn ov_level(_o: &Option<Overlay>, level: f32) {
    if !overlay_enabled() {
        return;
    }
    if let Some(ov) = ov_get() {
        ov.push_level(level);
    }
}

fn ov_hide(_o: &Option<Overlay>) {
    if let Some(ov) = ov_get() {
        ov.hide();
    }
}

struct Ui<'a> {
    log: Option<&'a Logger>,
    dry: bool,
    max_bs: usize,
    t0: Instant,
    /// 焦点守卫(体检报告 §4.3):这一句的上屏目标还是不是按下时那个窗口。
    /// false = 已经中止本句注入,**一个字都不许再打**(见 worker 里的复核)。
    focus_ok: bool,
    /// 用户**自己动手了**(真按了键盘/鼠标键,见 `hotkey::last_user_input_ms`)。
    /// false = 松手之后剩下的注入一律停手 —— 包括句尾空格和迟到的定稿修正。
    ///
    /// 和 `focus_ok` 分开是有意的:那个防的是"打进错的窗口",这个防的是
    /// "用户已经在改这段字了,别跟他抢光标"。
    user_ok: bool,
    /// 本句开始时向导处于「第 4 步试说」模式：整句（含迟到的尾部与定稿）只进向导试说框，绝不注入外部应用。
    practice: bool,
    /// 目标为密码框或隐私名单进程（或配置隐私名单但无法识别进程名）：零留痕（不落日志/控制台/剪贴板/恢复稿）。
    sensitive: bool,
}

/// 换句时清理局部状态。中断时须先 abandon，不能把旧的组合串提交给新窗口。
fn reset_writer(wr: &mut inject::StreamWriter) {
    if let Err(e) = wr.reset() {
        eprintln!("[inject] 收取上一句的缓冲层失败: {e}");
    }
}

/// 决定并装上"这一句用哪种上屏方式"。
///
/// 抽出来是因为有**两个**地方要装:每句开始时按策略装一次;组合态通道坏了要**退一档重装**
/// (见 worker 里的 `tsf_fallback`)。两处必须用同一套逻辑,否则"退档"会把日志和状态说岔。
fn install_injection_mode(policy: &str, hwnd: isize, wr: &mut inject::StreamWriter, o: &RunOpts) {
    let mode = inject::target_key_mode_for(policy, hwnd);
    if mode.is_wmchar() && !wr.mode().is_wmchar() {
        let line = format!(
            "[ouuutput] 上屏策略: {}",
            inject::describe_target(mode)
        );
        if let Some(l) = o.log.as_ref() {
            l.line(&line);
        }
        println!("{line}");
    }
    if mode.is_compose() && !wr.mode().is_compose() {
        // 隐藏控制台时 println 看不见:走了哪条上屏路必须能在会话日志里查
        // —— 真机上正是靠日志才看出「前台不是 Pebrel」把整句拒掉这件事。
        let line = if mode == inject::KeyMode::Tsf {
            "[ouuutput] 上屏改用 TSF 组合态:文本写进那个应用自己的编辑上下文(不经键盘、不经消息)".to_string()
        } else {
            "[ouuutput] 上屏改用 Pebrel 组合态缓冲层:这一句先落在它自己的输入缓冲里,定稿才提交".to_string()
        };
        if let Some(l) = o.log.as_ref() {
            l.line(&line);
        }
        println!("{line}");
    }
    wr.set_mode(mode);
    // 组合态的传输层:每句装一个新的 —— 目标窗口、活动 pane 都可能换了。
    // 别的模式必须卸掉,免得留下来像个「看不见的输入框」。
    wr.set_composer(match mode {
        // TSF:交给目标进程里的薄壳。端点按**焦点窗口的 pid** 算 ——
        // 和刚才那次"该不该走 TSF"的决策同一个来源,不会错配到别的进程。
        inject::KeyMode::Tsf => Some(Box::new(ouuutput_core::tsf::TsfComposer::new(
            inject::focused_pid(),
        )) as Box<dyn pebrel::Composer>),
        m if m.is_compose() => Some(Box::new(pebrel::PebrelComposer::new())),
        _ => None,
    });
}

fn handle_msg(m: Msg, wr: &mut inject::StreamWriter, ui: &Ui) -> bool {
    // First guard; --no-stream means one final write, --dry-run means NONE.
    // Never install an editor, send preedit, append to history or touch the clipboard in dry mode.
    if ui.dry {
        match m {
            Msg::Partial { text, .. } => println!("[dry-run] partial: {text}"),
            Msg::Final { text, reason, .. } => println!("[dry-run] FINAL({reason}): {text}"),
            Msg::Error { msg } => eprintln!("[asr] {msg}"),
            _ => (),
        }
        return false;
    }
    let ms = ui.t0.elapsed().as_millis();
    let practice = ui.practice || onboarding::capture_mode() == ObCapture::SpeechPractice;
    if !ui.focus_ok || !ui.user_ok || (practice && !ui.practice) {
        wr.abandon();
    }
    let preview = |s: &str, cloud_spans: &[(usize, usize)]| {
        if !overlay_enabled() || !ui.focus_ok || !ui.user_ok {
            return;
        }
        if let Some(o) = ov_get() {
            if overlay_mode() == 1 {
                o.show_bar(s);
            } else {
                o.set_hud_text_with_cloud(s, cloud_spans);
            }
        }
    };
    let result = match m {
        Msg::Partial {
            text,
            raw,
            ms: rms,
            cloud_spans,
        } => {
            if practice {
                onboarding::push_speech(false, &text);
                return false;
            }
            if let Some(l) = ui.log {
                if ui.sensitive {
                    l.line(&format!("P {ms:6}ms  [sensitive redacted]  ({rms:.1}ms)"));
                } else if cloud_spans.is_empty() {
                    l.line(&format!("P {ms:6}ms  {text}   [raw] {raw}  ({rms:.1}ms)"));
                } else {
                    l.line(&format!(
                        "P {ms:6}ms  {text}   [raw] {raw}  [cloud={cloud_spans:?}]  ({rms:.1}ms)"
                    ));
                }
            }
            let result = wr.update(&text);
            if wr.preview() || overlay_mode() == 1 {
                preview(&text, &cloud_spans);
            }
            result
        }
        Msg::Final {
            text,
            raw,
            reason,
            cloud_spans,
        } => {
            if practice {
                onboarding::push_speech(true, &text);
                return false;
            }
            if let Some(l) = ui.log {
                if ui.sensitive {
                    l.line(&format!("F {ms:6}ms  ({reason})  [sensitive redacted len={}]", text.chars().count()));
                } else if cloud_spans.is_empty() {
                    l.line(&format!("F {ms:6}ms  ({reason})  {text}   [raw] {raw}"));
                } else {
                    l.line(&format!(
                        "F {ms:6}ms  ({reason})  {text}   [raw] {raw}  [cloud={cloud_spans:?}]"
                    ));
                }
            }
            let max = ui.max_bs.saturating_mul(4);
            let result = if text.is_empty() {
                wr.commit_shown()
            } else if reason == "cap" {
                wr.finalize_capped(&text, max)
            } else {
                wr.finalize(&text, max)
            };
            // A real final receipt is drawn by complete_delivery only after both
            // independent destinations have returned, never for a VAD boundary.
            if !text.is_empty() {
                let status = if wr.stopped() {
                    "已中止写入（可在剪贴板/托盘取回）"
                } else if wr.mode().is_compose() {
                    "组合态通道已提交"
                } else if wr.injected().trim() == text.trim() {
                    "已上屏"
                } else {
                    "保留之前提交的版本"
                };
                if ui.sensitive {
                    println!("[ouuutput] {status} ({reason}): [sensitive redacted]");
                } else {
                    println!("[ouuutput] {status} ({reason}): {}", clip(&text, 40));
                }
            }
            result
        }
        Msg::Error { msg } => {
            wr.abandon();
            eprintln!("[asr] 错误: {msg}");
            return true;
        }
        _ => return false,
    };
    if let Err(e) = result {
        if let Some(l) = ui.log {
            l.line(&format!("! 未确认写入，已停止自动改写：{e}"));
        }
        eprintln!("[inject] 已停止，无重试: {e}");
        true
    } else {
        false
    }
}

struct DeliveryReceipt {
    written: bool,
    base_hud: String,
    base_injected: String,
    prefix: String,
    trailing_space: bool,
    mode: inject::KeyMode,
}

fn is_sensitive_target(hwnd: isize, cfg: &Cfg) -> bool {
    if hwnd == 0 {
        return cfg.post_rewrite_strict_private && !cfg.post_rewrite_private.is_empty();
    }
    if inject::is_password_control(hwnd) {
        return true;
    }
    if !cfg.post_rewrite_private.is_empty() {
        let exe = inject::target_exe(hwnd);
        // 仅当用户开启 post_rewrite_strict_private（或显式配置了隐私名单）时，无法读取 exe 名才 Fail-Closed；
        // 默认内置密码管理器名单不会误伤提权普通软件的本地恢复稿与历史。
        if exe.trim().is_empty() {
            return cfg.post_rewrite_strict_private;
        }
        return inject::exe_matches_list(&exe, &cfg.post_rewrite_private);
    }
    false
}

fn replay_sidecar_settings(side: &mut Sidecar, cfg: &Cfg, streaming: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    let mode = if PUNCT_SPACE.load(Relaxed) { "space" } else { "keep" };
    let _ = side.send_set("punct_mode", mode.into());
    let _ = side.send_set("fix_case", FIX_CASE.load(Relaxed).into());
    let _ = side.send_set("merge_terms", MERGE_TERMS.load(Relaxed).into());
    let _ = side.send_set("silence_sec", SILENCE_SEC.load(Relaxed).into());
    let _ = side.send_set("ctx_bias", CTX_BIAS.load(Relaxed).into());
    let _ = side.send_set("auto_learn", AUTO_LEARN.load(Relaxed).into());
    let _ = side.send_set("rewrite_mode", cfg.rewrite_mode.clone().into());
    let _ = side.send_set(
        "post_rewrite",
        cfg.effective_post_rewrite(streaming).to_string().into(),
    );
}

fn format_ai_suggestion_for_status(
    text: &str,
    spans: &[(usize, usize)],
    status: &str,
) -> (String, Vec<(usize, usize)>) {
    let prefix = match status {
        "cancelled_budget" => "AI 建议（超出改写上限）· ",
        "cancelled_special_char" => "AI 建议（含特殊字符）· ",
        "verify_failed" => "AI 建议（内容已变）· ",
        "hud_only" => "AI 建议（仅提示）· ",
        _ => "AI 建议 · ",
    };
    let shift = prefix.chars().count();
    let shifted = spans.iter().map(|&(s, e)| (s + shift, e + shift)).collect();
    (format!("{prefix}{text}"), shifted)
}

#[cfg(test)]
fn format_ai_suggestion(text: &str, spans: &[(usize, usize)]) -> (String, Vec<(usize, usize)>) {
    format_ai_suggestion_for_status(text, spans, "")
}

fn show_post_rewrite_hud(
    o: &RunOpts,
    line: &str,
    spans: &[(usize, usize)],
    hold_ms: u64,
    toast_if_no_overlay: Option<&str>,
) {
    if overlay_enabled() {
        if let Some(hud) = ov_get() {
            if overlay_mode() == 1 {
                hud.show_bar(line);
                hud.hide_after(hold_ms);
            } else {
                hud.set_hud_final_with_cloud(line, spans);
                hud.clear_hud_after(hold_ms);
            }
        }
    } else if let Some(msg) = toast_if_no_overlay {
        notify_writer(o, msg);
    }
}

/// Only the hotkey path owns the clipboard. CLI replay, practice, a cap and
/// an empty utterance cannot enter the write branch. A lost acknowledgement
/// must never cause a replay or a second paste.
#[allow(clippy::too_many_arguments)]
fn complete_delivery(
    d: &mut Delivery,
    wr: &inject::StreamWriter,
    ui: &Ui,
    o: &RunOpts,
    hwnd: isize,
    failed: bool,
    sensitive: bool,
    post_id: Option<u64>,
    recovered: &mut Option<(Instant, String, bool, Option<u64>)>,
) -> Option<DeliveryReceipt> {
    if ui.dry || ui.practice || onboarding::capture_mode() != ObCapture::Off {
        return None;
    }
    let Some((text, cloud_spans)) = d.take_terminal_with_spans() else {
        if d.release {
            if overlay_mode() == 1 {
                ov_hide(&o.overlay);
            } else if let Some(hud) = ov_get() {
                hud.clear_hud();
            }
        }
        return None;
    };
    let written = !failed
        && !wr.stopped()
        && (!d.release || wr.injected().trim() == text.trim());
    // 敏感目标（密码框 / post_rewrite_private）零留痕：不落内存 recovered、不自动写剪贴板。
    let copied = if sensitive {
        false
    } else {
        // 始终保留 120 秒内存恢复稿供托盘「复制识别稿」随时取回；
        // 正常已上屏时不覆盖用户系统剪贴板，仅在未上屏（切焦/手工打断/投递失败）时自动写入剪贴板兜底。
        *recovered = Some((Instant::now(), text.clone(), true, post_id));
        if !written && d.can_copy {
            tray::copy_recovered(&text).is_ok()
        } else {
            false
        }
    };
    if let Some(l) = &o.log {
        let code = if written {
            "sent"
        } else if !ui.focus_ok || hwnd != inject::focused_window() {
            "focus"
        } else if !ui.user_ok {
            "user"
        } else {
            "err"
        };
        l.line(&format!("D output={code} copied={copied} sensitive={sensitive}"));
    }
    let label = delivery::status(written, failed || (!d.release && wr.stopped()), copied);
    if overlay_enabled() {
        if let Some(hud) = ov_get() {
            let (line, final_spans) = if label.is_empty() {
                (text.clone(), cloud_spans)
            } else {
                let prefix = format!("{label}  ");
                let shift = prefix.chars().count();
                let shifted = cloud_spans
                    .into_iter()
                    .map(|(s, e)| (s + shift, e + shift))
                    .collect();
                (format!("{prefix}{text}"), shifted)
            };
            let hold = if written {
                if final_spans.is_empty() { 650 } else { 1450 }
            } else {
                3200
            };
            if overlay_mode() == 1 {
                hud.show_bar(&line);
                hud.hide_after(hold);
            } else {
                hud.set_hud_final_with_cloud(&line, &final_spans);
                hud.clear_hud_after(hold);
            }
        }
    } else if !written {
        notify_writer(o, label);
    }
    hook::spawn_post_commit_hook(
        o.cfg.post_commit_hook.as_deref(),
        &o.cfg.python,
        &text,
        hwnd,
        sensitive,
        ui.dry || ui.practice,
        written,
    );
    Some(DeliveryReceipt {
        written,
        base_hud: text,
        base_injected: wr.injected().to_string(),
        prefix: wr.prefix().to_string(),
        trailing_space: wr.trailing_space(),
        mode: wr.mode(),
    })
}

fn notify_writer(o: &RunOpts, text: &str) {
    if let Some(tx) = &o.notify {
        let _ = tx.send(text.into());
    }
}

fn needs_prefix(enabled: bool, left: caretctx::LeftContext, previous_gap: bool) -> bool {
    // Message-channel delivery can still be settling when an endpoint immediately rebinds.
    // The separator just dispatched to that same input epoch takes precedence.
    enabled && !previous_gap && left.wants_leading_space()
}

fn begin_writer(
    wr: &mut inject::StreamWriter,
    o: &RunOpts,
    policy: &str,
    hwnd: isize,
    epoch: u64,
    practice: bool,
    previous_gap: bool,
) {
    if o.dry || practice {
        return;
    }
    install_injection_mode(policy, hwnd, wr, o);
    let leading = LEADING_SPACE.load(std::sync::atomic::Ordering::Relaxed);
    let left = if leading && !previous_gap && !wr.mode().is_compose() {
        caretctx::left_context_for(hwnd)
    } else {
        caretctx::LeftContext::Unknown
    };
    wr.set_prefix(if needs_prefix(leading, left, previous_gap) { " " } else { "" });
    wr.set_trailing_space(TRAILING_SPACE.load(std::sync::atomic::Ordering::Relaxed));
    if let Err(e) = wr.bind(hwnd, epoch) {
        eprintln!("[inject] 绑定目标窗口失败，退回预览/剪贴板：{e}");
        if let Some(l) = &o.log {
            l.line(&format!("D bind=err reason={e}"));
        }
    } else if let Some(l) = &o.log {
        let mode = match wr.mode() {
            inject::KeyMode::Keys => "keys",
            inject::KeyMode::WmChar(_) | inject::KeyMode::WmCharFinal(_) => "wmchar",
            inject::KeyMode::Pebrel => "pebrel",
            inject::KeyMode::Tsf => "tsf",
        };
        l.line(&format!("D bind=direct mode={mode}"));
    }
}

/// A fast second press must not rebind A's remaining final to B's target.
/// Consume only A's stamped results with A's original writer; after a small
/// budget, close on the latest hypothesis. B's audio stays in the capture queue.
type CloudSpans = Vec<(usize, usize)>;
type PartialBest = (String, String, CloudSpans);
type RecoveredSlot = (Instant, String, bool, Option<u64>);
type LastSentSlot = (Instant, isize, inject::KeyMode, usize, u64, Option<u64>);
type PendingSnapSlot = (isize, String, u64, Instant, Option<u64>);
type PendingEditSlot = (isize, String, String, u64, Option<u64>);
type CapTrigger = (u128, String, String, CloudSpans);

fn close_previous(
    side: &mut Sidecar,
    turn: &mut ouuutput_core::asr::Turn,
    wr: &mut inject::StreamWriter,
    ui: &Ui,
    mut best: Option<PartialBest>,
    capped: bool,
    delivery: &mut Delivery,
) -> Option<(String, String, bool)> {
    // Allow the model its measured tail budget; the mic's bounded queue
    // continues collecting B. A's late packets are never assigned to B.
    let until = Instant::now() + Duration::from_millis(350);
    let mut finished = false;
    while let Some(time) = until.checked_duration_since(Instant::now()) {
        let Ok(wire) = side.rx.recv_timeout(time) else {
            break;
        };
        let Some(message) = turn.accept(wire, true) else {
            continue;
        };
        match message {
            Msg::Partial {
                text,
                raw,
                cloud_spans,
                ..
            } if !capped && !text.is_empty() => {
                best = Some((text, raw, cloud_spans));
            }
            Msg::Final {
                text,
                raw,
                reason,
                cloud_spans,
            } if reason == "endpoint" && delivery.release => {
                delivery.next(Msg::Final {
                    text,
                    raw,
                    reason,
                    cloud_spans,
                });
                best = None;
            }
            Msg::Final {
                text,
                raw,
                reason,
                cloud_spans,
            } => {
                finished = reason == "finish";
                if !text.is_empty() {
                    best = Some((text, raw, cloud_spans));
                }
                break;
            }
            Msg::Error { .. } => {
                wr.abandon();
                break;
            }
            _ => (),
        }
    }
    if finished {
        let (text, raw, cloud_spans) = best.unwrap_or_default();
        if let Some(Msg::Final {
            text,
            raw,
            reason,
            ..
        }) = delivery.next(Msg::Final {
            text,
            raw,
            reason: "finish".into(),
            cloud_spans,
        }) {
            handle_msg(
                Msg::Final {
                    text: text.clone(),
                    raw: raw.clone(),
                    reason,
                    cloud_spans: Vec::new(),
                },
                wr,
                ui,
            );
            return Some((text, raw, true));
        }
        return None;
    }
    // A forced handoff is not a final. Never apply this draft to the new target.
    if let Some((text, raw, cloud_spans)) = &best {
        if !delivery.release {
            handle_msg(
                Msg::Final {
                    text: text.clone(),
                    raw: raw.clone(),
                    reason: "cap".into(),
                    cloud_spans: cloud_spans.clone(),
                },
                wr,
                ui,
            );
        }
    }
    best.map(|(text, raw, _)| (delivery.preview(&text), raw, false))
}
// ---------------------------------------------------------------- 文件日志
/// 用系统默认关联程序打开一个文件(托盘「显示日志」用)。
///
/// 为什么不用 `cmd /c start "" <路径>`(体检报告 §4.1):那条路要过 cmd 的解析,
/// 路径里的 `&` / `^` / `|` 会被当成命令分隔符 —— `--log-dir 'logs&calc&x'`
/// 就能让 ouuutput 替用户执行一条命令。ShellExecuteW 收到的就是一个普通路径,
/// 没有任何解析环节。返回值 ≤ 32 是 SE_ERR_* 错误码(> 32 才算成功)。
fn open_with_shell(path: &Path) {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    const SW_SHOWNORMAL: i32 = 1;
    let file: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let r = unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if r <= 32 {
        eprintln!(
            "[ouuutput] 打开 {} 失败(ShellExecuteW 返回 {r};日志文件本身还在)",
            path.display()
        );
    }
}

/// 把这次会话的识别原文 / 渲染结果 / 上屏动作写进文件。
/// 用户报「吞字」「慢」这类问题时，只有拿到真实会话记录才谈得上定位。
/// T5.2「收回上一句」:托盘点一下 → 这里置位 → worker 每拍消费一次。
///
/// 为什么用**一次性原子位**而不是配置项:它不落盘、只生效一次;
/// 塞进配置会变成"永久开关",而且托盘那条 `apply_toggle` 跑在**主线程**,
/// 记账与写入器都在 worker —— 跨线程只能靠这种一次性信号。
static WORDS_REQUEST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static COPY_REQUEST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static UNDO_REQUEST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static REVERT_REWRITE_REQUEST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Logger {
    file: std::sync::Mutex<std::fs::File>,
    path: String,
}

impl Logger {
    pub fn open(dir: &Path) -> Option<Logger> {
        std::fs::create_dir_all(dir).ok()?;
        let name = format!("ouuutput-{}.log", chrono_like_stamp());
        let path = dir.join(name);
        let f = std::fs::File::create(&path).ok()?;
        Some(Logger {
            file: std::sync::Mutex::new(f),
            path: path.display().to_string(),
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn line(&self, s: &str) {
        use std::io::Write;
        if let Ok(mut f) = self.file.lock() {
            let _ = writeln!(f, "{s}");
        }
    }
}

/// 本地时间戳。不引 chrono，直接问 Windows 要（GetLocalTime 返回的就是本地时间）。
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(st: *mut SystemTime);
}

fn chrono_like_stamp() -> String {
    let mut st = SystemTime::default();
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        st.year, st.month, st.day, st.hour, st.minute, st.second
    )
}

// --------------------------------------------------------------------- run
struct RunOpts {
    /// 测试用：用一段 WAV 顶替麦克风，走**完全相同的** run 路径。
    /// 没有它就只能靠「放音箱 + 麦克风收音」，不可复现。
    feed: Option<Vec<i16>>,
    streaming: bool,
    max_backspace: usize,
    device: Option<String>,
    toggle: bool,
    lazy_mic: bool,
    overlay: Option<Overlay>,
    log: Option<Logger>,
    /// 松键之后还要收多久的尾巴（吞字 / 跟手感的取舍都在这里）。
    tail: TailCfg,
    /// 测试用：喂到第几秒音频时自动「松键」（模拟松手时尾巴还在路上）。
    feed_release: Option<f64>,
    /// 上下文偏置的临时热词文件（每句开始写一次；None = 关闭偏置）。
    ctx_hotwords: Option<PathBuf>,
    /// feed 测试:每句从 wav 头重放(测两句以上的场景必需)。
    feed_restart: bool,
    /// 上屏方式策略(`ime_wmchar`):每句开始时按目标窗口重新决定。
    ime_wmchar: String,
    /// 演练模式(`run --dry-run`):走**完全相同**的链路,但一个字都不真的上屏。
    /// 用途:离线复现 / 定位问题(尤其配合 `--feed`)时不打扰当前焦点窗口。
    dry: bool,
    /// 是否额外打印焦点变更；始终核验写入目标。
    focus_guard: bool,
    /// 起 sidecar 的全部参数 —— sidecar 挂掉后由 worker **原地**重新 spawn
    /// (看门狗用它,见体检报告 §2)。
    cfg: Cfg,
    /// 可写配置路径（`Some` 且非 dry/feed 时才将运行时确认成功的托盘模型切换写回磁盘）。
    conf_path: Option<PathBuf>,
    /// worker → 主线程的提示通道(sidecar 挂了这类事要弹托盘气泡)。
    /// worker 手里没有 `Tray` 句柄(托盘窗口在别处),只能借主线程的 tick 去弹。
    notify: Option<mpsc::Sender<String>>,
}

/// 松键之后还要继续喂多久的「尾巴」音频。
///
/// 为什么需要：松键那一刻，麦克风里往往还有最后几个字没送进模型 ——
/// 无线麦自己的缓冲 + Windows 采集缓冲（本机实测 30~40ms 一块）
/// + 模型 160ms 分块需要右上下文才能把最后一个字吐出来。
///   立刻 finish 就等于把这几个字扔掉，用户实测到的「吞尾/吞字」就是这么来的。
#[derive(Clone, Copy, Debug)]
struct TailCfg {
    /// 最短尾巴：松键后至少再喂这么多毫秒的音频。
    min_ms: u32,
    /// 最长尾巴：还在说话 / 模型还在吐字也不能无限等。
    max_ms: u32,
    /// 收工条件之一：尾巴里连续安静这么多毫秒。
    /// 松手之后用户还可能补半句（甚至只是喘口气），安静门限太短会把话切掉，
    /// 太长又拖慢落句尾 —— 250ms 是实测折中（真人句中的换气一般 150~350ms）。
    quiet_ms: u32,
    /// 收工时一次性灌进去的静音补偿（毫秒）。
    /// 实测这个模型有右上下文：最后一个字要等它「听到」后面约 480ms 音频才吐得出来，
    /// 真等就得再喂 640ms 实时音频；改成一次性灌底噪只要几十毫秒。
    pad_ms: u32,
    /// 安静判定阈值（帧 RMS，0.0~1.0）。
    /// 本机 DJI MIC MINI 房间底噪实测 p50=0.0028 / p99=0.0102，所以默认 0.012。
    rms: f32,
}

/// 一句话的生命周期。文字只有在离开 Idle 之后才允许上屏。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    /// 空闲：等热键
    Idle,
    /// 正在录音
    Recording,
    /// 松键了，还在把尾巴喂进模型
    Tail,
    /// 尾巴收完、finish 已发出，等这一句的 final 回来
    AwaitFinal,
}

/// 松键之后仍然在往模型里喂音频的那一小段时间。
struct Tail {
    start: Instant,
    /// 松手时刻,`hotkey::input_clock_ms` 那口钟的口径 —— 和钩子记的"用户动手时刻"
    /// 必须同源才能比大小(见 worker 里 `user_interrupted`)。
    start_tick: u64,
    /// 硬上限。
    until_max: Instant,
    /// 尾巴里最近连续安静了多久（毫秒）。
    quiet: f64,
    /// 安静帧的 RMS 之和 / 帧数：静音补偿就按这个量级的底噪灌。
    quiet_rms_sum: f64,
    quiet_frames: usize,
    /// 尾巴里喂进去的真音频帧数（诊断用）。
    voiced_frames: usize,
    /// 尾巴里最大的帧 RMS（诊断用）。
    rms_max: f32,
    /// 收工那一刻「模型已经多久没吐新字」（诊断用）。
    text_idle_at_end: f64,
}

/// feed 模式的喂入状态（--feed 是确定性测试入口）。
struct FeedState {
    pos: usize,
    silence: usize,
    next: Option<Instant>,
    /// `--feed-restart`：每次新起一句时把读指针归零（重放整个 wav）。
    /// 没有它就没法测**任何两句以上**的场景 —— 文件放完就只剩静音，
    /// 第二句永远是空的（上下文偏置 / 连说两句的回归都需要这个）。
    restart: bool,
}

impl FeedState {
    /// 新起一句时调用：按需把读指针归零，让 wav 从头重放。
    fn begin_utterance(&mut self) {
        if self.restart {
            self.pos = 0;
            self.silence = 0;
            self.next = None;
        }
    }
}

/// feed 模式：按真实 32ms 节拍最多吐一帧；文件放完继续吐静音让 VAD 自然端点。
fn feed_tick(o: &RunOpts, st: &mut FeedState) -> Vec<Vec<i16>> {
    let Some(f) = &o.feed else {
        return Vec::new();
    };
    let now = Instant::now();
    if st.next.map(|t| now >= t).unwrap_or(true) {
        st.next = Some(now + Duration::from_millis(audio::FRAME_MS as u64));
        if st.pos < f.len() {
            let end = (st.pos + audio::FRAME_SAMPLES).min(f.len());
            let fr = f[st.pos..end].to_vec();
            st.pos = end;
            return vec![fr];
        }
        if st.silence < 140 {
            st.silence += 1;
            return vec![vec![0i16; audio::FRAME_SAMPLES]];
        }
    }
    Vec::new()
}

/// 麦克风模式：把当前已经到达的帧全部取走（非阻塞）。
/// 用完就把帧缓冲还给采集线程。
///
/// 实时回调要"零分配"就得让缓冲循环起来:每丢一个 `Vec`,采集线程下次都得多
/// 分配一次(见 `audio::Capture::recycle` 与 `CaptureStats::pool_misses`)。
fn recycle_frame(cap: &Option<audio::Capture>, buf: Vec<i16>) {
    if let Some(c) = cap {
        c.recycle(buf);
    }
}

fn drain_mic(cap: &Option<audio::Capture>) -> Vec<Vec<i16>> {
    let mut out = Vec::new();
    if let Some(c) = cap {
        while let Ok(f) = c.rx.try_recv() {
            out.push(f);
        }
    }
    out
}

/// 采集路径至今被丢掉的帧数（诊断用）。
///
/// 为什么要有它：`audio::Capture` 的通道是**有界**的，`try_send` 满了就丢帧并
/// 累加 `frames_dropped`，但那个计数以前只有 `probe` 子命令会打印 —— run 模式里
/// 真丢了帧，日志上一点痕迹都没有。排查「吞字」第一个要回答的就是「音频丢没丢」，
/// 所以把尾巴那一行 T 带上它。没有采集会话（feed 模式/按需麦）时返回 0。
fn dropped_now(cap: &Option<audio::Capture>) -> u64 {
    cap.as_ref()
        .map(|c| c.stats.frames_dropped.load(Ordering::Relaxed))
        .unwrap_or(0)
}

/// 采集回调**被迫新开缓冲区**的累计次数(T6.3 的实时性判据)。
///
/// 稳态下它不该再涨:下游用完把帧缓冲还回去(见 `recycle_frame`),回调就能一直复用。
/// 它一直涨 = 实时线程还在分配,那条路上迟早会出现卡顿。
fn pool_misses_now(cap: &Option<audio::Capture>) -> u64 {
    cap.as_ref()
        .map(|c| c.stats.pool_misses.load(Ordering::Relaxed))
        .unwrap_or(0)
}

fn recycle_failed_now(cap: &Option<audio::Capture>) -> u64 {
    cap.as_ref()
        .map(|c| c.stats.recycle_failed.load(Ordering::Relaxed))
        .unwrap_or(0)
}

fn pool_reuse_now(cap: &Option<audio::Capture>) -> u64 {
    cap.as_ref()
        .map(|c| c.stats.pool_reuse.load(Ordering::Relaxed))
        .unwrap_or(0)
}

fn frames_out_now(cap: &Option<audio::Capture>) -> u64 {
    cap.as_ref()
        .map(|c| c.stats.frames_out.load(Ordering::Relaxed))
        .unwrap_or(0)
}

fn frame_rms(f: &[i16]) -> f32 {
    if f.is_empty() {
        return 0.0;
    }
    let s: f64 = f
        .iter()
        .map(|&x| {
            let v = x as f64 / 32768.0;
            v * v
        })
        .sum();
    (s / f.len() as f64).sqrt() as f32
}

/// 连续多少帧写不进 sidecar 就判它已经死了(体检报告 §2)。
///
/// 3 帧 ≈ 100ms:单次写失败在这个链路上没有「偶发」这一说(管道写要么成、
/// 要么对面已经没了 —— EPIPE),留一点余量只是不想因为一次系统级抖动就误判。
const SIDE_WRITE_FAIL_LIMIT: u32 = 3;

/// 喂一帧音频给 sidecar,顺便统计**连续**写失败次数。
///
/// 为什么不能继续 `let _ = side.send_audio(&fr)`:sidecar 一挂,这些错误全被吞掉,
/// 音频悄悄消失,用户看到的是「按住热键、边缘光亮着、说话,屏幕上一个字都不出」
/// —— 没有任何提示(体检报告 §2)。计数是「子进程还活着吗」之外的第二条旁证:
/// 有些死法 `try_wait` 一时看不到,但写一定会失败。
fn send_frame(side: &mut Sidecar, corpus: &mut Corpus, pcm: &[i16], fails: &mut u32) {
    // 语料留存:和发给模型的**同一批字节**顺手留一份。
    // 放在这里是因为这是所有音频的**唯一汇聚点**(麦克风/f尾巴/feed 都走它)——
    // 分散到各处去留,迟早会漏掉某一条路,到时候"为什么这句没音频"能查半天。
    // `push` 自己会在"不在采集这一句"时忽略(见 corpus.rs 的 armed)。
    corpus.push(pcm);
    match side.send_audio(pcm) {
        Ok(()) => *fails = 0,
        Err(_) => *fails = fails.saturating_add(1),
    }
}

/// 等到 feed 的下一帧该发的时间点(不早于 now)。
///
/// feed 是靠 32ms 节拍「造」音频的,`FeedState.next` 就是下一帧的到期时刻;
/// 以前这里固定 `sleep(4ms)`,等于每帧都白醒 8 次(体检报告 §5.2)。
fn feed_wait(fst: &FeedState) {
    let now = Instant::now();
    let d = match fst.next {
        Some(t) if t > now => t - now,
        // 文件放完(只剩静音帧)或还没起过拍:小睡一下,下一拍一定有事做
        _ => Duration::from_millis(4),
    };
    std::thread::sleep(d);
}

/// 松键：不立刻 finish，改为进入「收尾巴」状态。
fn begin_tail(tail: &mut Option<Tail>, o: &RunOpts) {
    if tail.is_some() {
        return;
    }
    let c = o.tail;
    let now = Instant::now();
    *tail = Some(Tail {
        start: now,
        start_tick: hotkey::input_clock_ms(),
        until_max: now + Duration::from_millis(c.max_ms.max(c.min_ms) as u64),
        quiet: 0.0,
        quiet_rms_sum: 0.0,
        quiet_frames: 0,
        voiced_frames: 0,
        rms_max: 0.0,
        text_idle_at_end: 0.0,
    });
}

/// 尾巴阶段的一拍:把能拿到的音频喂进去,够安静了(或到硬上限)就 finish。
/// 返回值 = 这一拍里 finish 了。
#[allow(clippy::too_many_arguments)]
fn tail_tick(
    side: &mut Sidecar,
    corpus: &mut Corpus,
    o: &RunOpts,
    cap: &Option<audio::Capture>,
    fst: &mut FeedState,
    t: &mut Tail,
    text_idle_ms: f64,
    fails: &mut u32,
) -> bool {
    // text_idle_ms 只进日志(调参用),不参与收工判断:灌完底噪模型一定会吐字。
    //
    // 取音频(体检报告 §5.2):feed 模式按节拍吐一帧;麦克风模式**阻塞等下一帧**
    // 再把已经到达的一并取空 —— 以前是 `drain_mic` + `sleep(4ms)` 轮询,
    // 每帧白醒一次、每 8ms 白转一圈。
    let mut frames: Vec<Vec<i16>> = Vec::new();
    if o.feed.is_some() {
        frames = feed_tick(o, fst);
    } else if let Some(c) = cap {
        if let Ok(f) = c.rx.recv_timeout(Duration::from_millis(audio::FRAME_MS as u64)) {
            frames.push(f);
        }
        while let Ok(f) = c.rx.try_recv() {
            frames.push(f);
        }
    }
    let mut n = 0usize;
    for fr in frames {
        let rms = frame_rms(&fr);
        let ms = fr.len() as f64 * 1000.0 / audio::TARGET_RATE as f64;
        if rms > t.rms_max {
            t.rms_max = rms;
        }
        if rms >= o.tail.rms {
            t.quiet = 0.0;
            t.voiced_frames += 1;
        } else {
            t.quiet += ms;
            t.quiet_rms_sum += rms as f64;
            t.quiet_frames += 1;
        }
        n += 1;
        send_frame(side, corpus, &fr, fails);
        // feed 模式下这几帧是引擎自己造的,还回去没有意义(不是池里的);真麦克风才还。
        if o.feed.is_none() {
            recycle_frame(cap, fr);
        }
    }
    let now = Instant::now();
    let is_tiny = o.cfg.asr_engine == "tinyasr";
    let eff_min_ms = if is_tiny { o.tail.min_ms.min(90) } else { o.tail.min_ms };
    let eff_quiet_ms = if is_tiny { o.tail.quiet_ms.min(130) } else { o.tail.quiet_ms };
    let eff_until_min = t.start + Duration::from_millis(eff_min_ms as u64);
    let quiet_ok = t.quiet >= eff_quiet_ms as f64;
    if now >= t.until_max || (now >= eff_until_min && quiet_ok) {
        finish_with_pad(side, o, t, text_idle_ms);
        return true;
    }
    if n == 0 {
        if o.feed.is_some() {
            // 还没到下一帧该发的时间点:睡到那一刻(等帧即醒)
            feed_wait(fst);
        } else if cap.is_none() {
            // 采集会话已经没了(设备断开那类):小睡,别空转烧 CPU
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    false
}

/// 收尾定稿：**先补底噪**（按当前环境实测底噪灌 `tail_pad_ms`），再 `finish`。
///
/// 为什么必须合成一个函数：这个模型有右上下文，最后一个字要等它「听到」后面
/// 约 480ms 音频才肯吐；而且补的必须是**底噪不是纯 0**（纯 0 实测会让模型多吐一个
/// 虚词，见 FROZEN.md 第 6 节第 2 条）。也就是说「补底噪」和「finish」是一个不可拆的
/// 整体 —— 任何一条收尾路径漏掉补底噪，就会退回吞字行为。
///
/// 今天有两条收尾路径：正常尾巴到点（`tail_tick`）和**尾巴没收完又按下热键**（打断）。
/// 后者原本直接 `finish()` 没补底噪，等于在打断这条路上把冻结的修复又丢了。
fn effective_pad_ms(o: &RunOpts) -> u32 {
    if o.cfg.asr_engine == "tinyasr" {
        0
    } else {
        o.tail.pad_ms
    }
}

fn finish_with_pad(side: &mut Sidecar, o: &RunOpts, t: &mut Tail, text_idle_ms: f64) {
    let rms = if t.quiet_frames > 0 {
        (t.quiet_rms_sum / t.quiet_frames as f64) as f32
    } else {
        0.003
    };
    t.text_idle_at_end = text_idle_ms;
    let _ = side.pad_silence(effective_pad_ms(o), rms.max(0.0005));
    let _ = side.finish();
}

/// 把尾巴的实测数字写进会话日志（调参就靠它）。
/// `dropped` = **本次采集会话至今**被丢掉的帧数（见 audio::CaptureStats::frames_dropped）。
/// 注意它不是「本句」的：默认常驻预热下 `cap` 从启动起就一直在，所以这个数是整段会话累计；
/// 只有 `--lazy-mic`（松手就释放麦克风）才是每句重新起算。
/// 以前这个数字只在 `probe` 子命令里打印，run 模式里丢了帧也看不出来 ——
/// 「吞字」排查的第一个问题就是「音频到底丢没丢」，不能没有它。
#[allow(clippy::too_many_arguments)]
fn report_tail(
    o: &RunOpts,
    t: &Tail,
    abs_ms: u128,
    why: &str,
    dropped: u64,
    misses: u64,
    recycle_failed: u64,
    reuse: u64,
    out: u64,
) {
    let dur = t.start.elapsed().as_millis();
    let pad_ms = effective_pad_ms(o);
    let quiet_rms = if t.quiet_frames > 0 {
        t.quiet_rms_sum / t.quiet_frames as f64
    } else {
        0.0
    };
    if let Some(l) = &o.log {
        l.line(&format!(
            "T {abs_ms:6}ms  松键→收尾 {dur}ms | 尾巴真音频 {} 帧 | 连续安静 {:.0}ms | 底噪 RMS {:.4} | 补 {pad_ms}ms 底噪 | 模型停吐 {:.0}ms | 峰值 RMS {:.4} | 累计丢帧 {dropped} | 帧池 出{out} 未命中{misses} 复用{reuse} 回收失败{recycle_failed} | {why}",
            t.voiced_frames, t.quiet, quiet_rms, t.text_idle_at_end, t.rms_max
        ));
    }
    println!(
        "[ouuutput] ~ 尾巴 {dur}ms（真音频 {} 帧 / 安静 {:.0}ms / 底噪 {:.4}）→ 补 {pad_ms}ms 底噪后定稿（累计丢帧 {dropped}）",
        t.voiced_frames, t.quiet, quiet_rms
    );
}

mod post_rewrite;
use post_rewrite::{apply_post_rewrite, flush_pending_learn, revert_last_rewrite, set_last_revert, LastRewriteRevert, PendingLearn, PendingPostRewrite, PostRewriteMsg};


fn worker(
    rx: mpsc::Receiver<hotkey::HookEvent>,
    mut side: Sidecar,
    mut o: RunOpts,
    ctl: mpsc::Receiver<String>,
) -> Result<()> {
    // 默认在临时 HUD 上实时修订、松手一次直投目标窗口，不再初始化跨进程 UIA COM。
    let mut delivery = Delivery::default();
    let mut wr = inject::StreamWriter::new(o.max_backspace, o.streaming);
    let mut cap: Option<audio::Capture> = None;
    let mut recording = false;
    let mut tail: Option<Tail> = None;
    // 这一句走到哪一步了。Idle 之后到达的 partial / final 一律丢掉：
    // 模型偶尔会把静音「听」出字来，落到屏幕上就是垃圾。
    let mut stage = Stage::Idle;
    let mut turn = ouuutput_core::asr::Turn::default();
    let mut press_epoch = 0u64;
    let mut policy = String::new();
    let mut recovered: Option<(Instant, String, bool, Option<u64>)> = None;
    let mut last_sent: Option<(Instant, isize, inject::KeyMode, usize, u64, Option<u64>)> = None;
    let mut pending_snap: Option<(isize, String, u64, Instant, Option<u64>)> = None;
    let mut pending_edit: Option<(isize, String, String, u64, Option<u64>)> = None;
    let mut pending_post: Option<PendingPostRewrite> = None;
    let mut pending_learn: Option<PendingLearn> = None;
    let mut last_revert: Option<LastRewriteRevert> = None;
    tray::set_can_revert_rewrite(false);
    let mut next_post_id: u64 = 1;
    let mut utterance_pre_sel: Option<u32> = None;
    let mut last_delivered_target: Option<(isize, Instant)> = None;
    // 收尾硬上限(用户第一诉求):**松手就是说完**,最多再等模型 `final_wait_ms`,
    // 到点就用"当前最好的一版"定稿,不许无限等。
    //
    // 慢的根因不是算力(实测这个模型 RTF 只有 0.19):它是流式模型,最后一段字要等
    // "听到后面 160ms 音频"才肯吐。松手时补底噪就是给它这段"未来",但补完仍可能拖到
    // 600ms+ 才吐出最后一个字 —— 用户体感就是"最后那个字被吃掉了"(见 PLAN-NEXT)。
    // 上限到点:拿最后一条 partial 定稿(reason=`cap`)。
    // 阈值:`OUUUTPUT_FINAL_WAIT_MS`(默认 1200;填 0 = 关掉,退回旧行为)。
    let final_wait_ms: u128 = std::env::var("OUUUTPUT_FINAL_WAIT_MS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(1200);
    // 进入"等定稿"的时刻:上限从这里起算(离开 AwaitFinal 就清,下一句重新算)。
    let mut await_since: Option<Instant> = None;
    // 最后一条 streaming partial = "当前最好的一版"。上限到点就拿它定稿。
    // 只留一条、每句清空,不累积。
    let mut last_partial: Option<PartialBest> = None;
    // 上限已经触发过(别再触发第二次)。
    let mut cap_fired = false;
    // 语料留存(见 crates/ouuutput-core/src/corpus.rs):落在**和会话日志同一个目录**的
    // corpus/ 下。跟着日志走是有意的 —— 用户关了日志(`--no-log`)时,连音频也不该留。
    let mut corpus = match o
        .log
        .as_ref()
        .filter(|_| !o.dry)
        .and_then(|l| Path::new(l.path()).parent())
    {
        Some(d) => {
            let c = Corpus::new(d.join("corpus"), chrono_like_stamp());
            if c.enabled() {
                let line = format!(
                    "[ouuutput] 语料留存:{} / {}(只留说话那几秒、只在本机;关掉:OUUUTPUT_CORPUS=off)",
                    c.path(),
                    c.limits()
                );
                println!("{line}");
                if let Some(l) = o.log.as_ref() {
                    l.line(&line);
                }
            }
            c
        }
        None => Corpus::off(),
    };
    // 这一句是**什么时候松手**的(定稿时算"松键→出字"用)。尾巴开始的那一刻。
    let mut released_at: Option<Instant> = None;
    // 收尾上限这一句实际等了多久(没触发就是 None)—— 决定"上限有没有帮上忙"。
    let mut cap_waited: Option<u128> = None;
    let mut tsf_fallback = false;
    let mut buf: Vec<Msg> = Vec::new();
    let t0 = Instant::now();
    let mut utterances = 0usize;
    let mut fst = FeedState {
        pos: 0,
        silence: 0,
        next: None,
        restart: o.feed_restart,
    };
    // 模型最近一次吐出「新字」的时刻:尾巴要不要继续等,看的就是它。
    let mut last_text_at = Instant::now();
    // 上下文偏置:记住刚打出去的原文,下一句开始时抽成热词喂给识别器。
    // 喂的是自己刚发出去的原文(云端方案也是这么做的)。
    let mut history = context::SendHistory::new();
    // sidecar 看门狗(体检报告 §2):判死过、还没重新拉起。
    // 判死后不再喂音频、不再等它的消息,等用户**下一次按下**热键时原地 spawn。
    let mut side_dead = false;
    // 连续写失败帧数(和 try_wait 互为旁证)。
    let mut side_fails: u32 = 0;
    let mut pending_engine: Option<String> = None;
    let mut pending_spawn: Option<(String, String, mpsc::Receiver<Result<Sidecar>>)> = None;
    // 焦点守卫(体检报告 §4.3):按下那一刻的前台窗口,整句以它为准。
    // `focus_lost` = 中途复核发现不一致 → 本句不再注入。
    let mut guard_hwnd: isize = 0;
    // No text cache. Only a known trailing separator for the same target + physical input epoch.
    let mut last_gap: Option<(isize, u64)> = None;
    let mut practice_utterance = false;
    let mut turn_sensitive = false;
    // 【诊断】`OUUUTPUT_DIAG_UNDO_AFTER_MS=800`:每句定稿后自动点一次"收回上一句"。
    // 私有桌面上没有托盘可点,回归靠它驱动。
    let mut diag_undo_at: Option<std::time::Instant> = None;
    let diag_undo_ms: Option<u64> = std::env::var("OUUUTPUT_DIAG_UNDO_AFTER_MS")
        .ok()
        .and_then(|s| s.trim().parse().ok());
    let mut diag_revert_at: Option<std::time::Instant> = None;
    let diag_revert_ms: Option<u64> = std::env::var("OUUUTPUT_DIAG_REVERT_AFTER_MS")
        .ok()
        .and_then(|s| s.trim().parse().ok());
    let mut focus_lost = false;
    // 用户自己动手了(真的按了键盘/鼠标键)= 这一句**剩下的注入立刻停手**。
    //
    // 为什么(2026-11-02 用户实测):识别完成之后要补一个句尾空格,而真定稿可能比松手
    // 晚几百毫秒。用户看到字就马上用方向键挪光标、自己补那个空格 —— 迟到的定稿这时
    // 才把空格打进去,正好落在他刚挪到的位置(更糟的是修正会退格到他刚打的字上)。
    // 用户口径:**「我主动按键盘就是打断这个过程」**。
    //
    // 判据在钩子里(`hotkey::last_user_input_ms`,注入事件不算),这里只做比较。
    let mut user_interrupted = false;
    // 松手时刻(钩子那口钟)。尾巴还在跑时从 `tail.start_tick` 取,尾巴收完用这个。
    let mut released_tick: u64 = 0;
    // 【回归专用】`OUUUTPUT_DIAG_FAKE_KEY_AFTER_MS=300`:松手 300ms 后假装用户按了一次键。
    // 真按键在自动化里造不出来(SendInput 出来的都被系统标成"注入",钩子会正确忽略),
    // 所以这条护栏的 worker 侧只能靠这个钩子验。
    let diag_key_after: Option<u64> = std::env::var("OUUUTPUT_DIAG_FAKE_KEY_AFTER_MS")
        .ok()
        .and_then(|s| s.trim().parse().ok());

    // 默认常驻预热：否则「按下热键 → 开麦」要 100ms 左右，第一个字会被吞掉。
    // feed 模式不需要麦克风，直接跳过。
    if o.feed.is_none() && !o.lazy_mic {
        match audio::start(o.device.as_deref()) {
            Ok(c) => cap = Some(c),
            Err(e) => eprintln!("[ouuutput] 麦克风预热失败，改为按需开麦: {e}"),
        }
    }

    loop {
        // 0) sidecar 看门狗(体检报告 §2)。
        //
        // 为什么必须有:sidecar 崩了/被杀之后,stdout 读线程碰到 EOF 就退出,
        // 之后往 stdin 写音频全是 EPIPE —— 而以前这些错误被 `let _ =` 吞得干干净净。
        // 用户看到的是「按住热键、边缘光亮着、说话,屏幕上一个字都不出」,
        // 托盘图标照常,没有任何提示,只能手动退出重开。
        // 两条判据任一命中就算死:子进程已经退出(权威)、连续 N 帧写不进去(旁证)。
        // 判死后:提示一次(控制台 + 会话日志 + 托盘气泡)→ 丢弃当前采集会话与本句 →
        // 下一次按下热键时重新 spawn(见 Down 分支)。
        if !side_dead && (side_fails >= SIDE_WRITE_FAIL_LIMIT || !side.is_alive()) {
            side_dead = true;
            recording = false;
            stage = Stage::Idle;
            tail = None;
            focus_lost = true;
            pending_post = None;
            pending_learn = None;
            set_last_revert(&mut last_revert, None);
            turn_sensitive |= !o.dry && is_sensitive_target(guard_hwnd, &o.cfg);
            if !o.dry && !practice_utterance && !turn_sensitive {
                if let Some((best, _, _)) = last_partial.take().filter(|_| delivery.can_copy) {
                    recovered = Some((Instant::now(), delivery.preview(&best), false, None));
                }
            } else {
                last_partial = None;
            }
            turn_sensitive = false;
            wr.abandon();
            cap = None;
            ov_hide(&o.overlay);
            let line = format!(
                "[ouuutput] ✗ ASR sidecar 已退出(连续写失败 {} 帧)→ 本句丢弃;下次按下热键会自动重启它",
                side_fails
            );
            println!("{line}");
            if let Some(l) = &o.log {
                l.line(&format!("! {line}"));
            }
            if let Some(tx) = &o.notify {
                let _ = tx.send("ASR 引擎已退出 —— 下次按下热键会自动重启".to_string());
            }
            side_fails = 0;
        }

        // 1) 热键。
        //
        // 空闲时**阻塞等**(有键立刻醒,不必等下一拍);录音/收尾/等定稿时非阻塞取
        // —— 那几个状态本来就每拍都有事做(音频帧、sidecar 消息)。
        // 以前这里是无条件 `try_recv` + 循环末尾 `sleep(4ms)/sleep(8ms)`,
        // 空闲时每秒白醒 125~250 次(体检报告 §5.2)。
        if recovered
            .as_ref()
            .is_some_and(|(at, ..)| at.elapsed() >= Duration::from_secs(120))
        {
            recovered = None;
        }
        if last_sent
            .as_ref()
            .is_some_and(|(at, ..)| at.elapsed() >= Duration::from_secs(120))
        {
            last_sent = None;
            last_gap = None;
        }
        if last_revert.as_ref().is_some_and(|r| {
            r.created_at.elapsed() >= Duration::from_secs(120)
                || hotkey::key_epoch() != r.key_epoch
                || hotkey::trigger_epoch() != r.trigger_epoch
                || hotkey::doc_input_epoch() != r.doc_epoch
        }) {
            set_last_revert(&mut last_revert, None);
        }
        if onboarding::capture_mode() != ObCapture::Off {
            if let Some(p) = pending_post.take() {
                if !side_dead {
                    let _ = side.cancel_post_rewrite(p.post_id);
                }
            }
        }
        if let Some(p) = pending_post.as_ref() {
            if hotkey::trigger_epoch() != p.trigger_epoch {
                if let Some(cancelled) = pending_post.take() {
                    if !side_dead {
                        let _ = side.cancel_post_rewrite(cancelled.post_id);
                    }
                    if let Some(l) = &o.log {
                        l.line(&format!(
                            "P post_id={} tier=none status=cancelled_user bs=0 ins=0 ms=0.0",
                            cancelled.post_id
                        ));
                    }
                }
            } else if Instant::now() > p.expires_at {
                if let Some(expired) = pending_post.take() {
                    if !side_dead {
                        let _ = side.cancel_post_rewrite(expired.post_id);
                    }
                    if let Some(l) = &o.log {
                        l.line(&format!(
                            "P post_id={} tier=none status=expired bs=0 ins=0 ms=0.0",
                            expired.post_id
                        ));
                    }
                }
            } else if p.deferred_msg.is_some() && Instant::now() >= p.not_before {
                if let Some(mut ready_p) = pending_post.take() {
                    if let Some(pm) = ready_p.deferred_msg.take() {
                        if let Some(rev) = apply_post_rewrite(
                            ready_p,
                            pm,
                            &o,
                            stage,
                            recording,
                            tail.is_some(),
                            &mut recovered,
                            &mut last_sent,
                            &mut last_gap,
                            &mut pending_snap,
                            &mut pending_edit,
                            &mut history,
                            &mut pending_learn,
                        ) {
                            set_last_revert(&mut last_revert, Some(rev));
                            diag_revert_at = diag_revert_ms
                                .and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
                        }
                    }
                }
            }
        }
        flush_pending_learn(
            &mut pending_learn,
            &mut side,
            &o,
            side_dead,
            last_revert.as_ref().map(|r| r.post_id),
            false,
        );
        if WORDS_REQUEST.swap(false, std::sync::atomic::Ordering::SeqCst) && !o.dry {
            if stage == Stage::Idle && onboarding::capture_mode() == ObCapture::Off {
                let recent = recovered.as_ref()
                    .filter(|(_, _, complete, _)| *complete)
                    .map(|(_, s, _, _)| s.chars().take(160).collect());
                ouuutput_core::vocabulary::open(find_root().join(ouuutput_core::vocabulary::FILE), recent);
            } else {
                notify_writer(&o, "请在识别结束后再打开自定义热词");
            }
        }
        if COPY_REQUEST.swap(false, std::sync::atomic::Ordering::SeqCst) && !o.dry {
            let status = match recovered.as_ref() {
                _ if stage != Stage::Idle => "识别尚未结束，请稍后再试",
                Some((_, s, _, _)) if tray::copy_recovered(s).is_ok() => "已复制最近一段识别稿",
                Some(_) => "暂时无法复制，请重试",
                None => "没有可复制的识别稿（只在内存保留两分钟）",
            };
            notify_writer(&o, status);
        }
        let diag_revert_due = diag_revert_at.is_some_and(|t| Instant::now() >= t);
        if REVERT_REWRITE_REQUEST.swap(false, std::sync::atomic::Ordering::SeqCst) || diag_revert_due {
            diag_revert_at = None;
            revert_last_rewrite(
                &mut last_revert,
                &o,
                stage,
                recording,
                tail.is_some(),
                &mut recovered,
                &mut last_sent,
                &mut last_gap,
                &mut pending_snap,
                &mut pending_edit,
                &mut history,
                &mut pending_learn,
            );
        }
        let diag_due = diag_undo_at.is_some_and(|t| Instant::now() >= t);
        if UNDO_REQUEST.swap(false, std::sync::atomic::Ordering::SeqCst) || diag_due {
            diag_undo_at = None;
            set_last_revert(&mut last_revert, None);
            diag_revert_at = None;
            // 撤回不递增 KEY_EPOCH/USER_EPOCH，必须在退格前第一时间取消未完成的贴后改写与延迟学习。
            if let Some(p) = pending_post.take() {
                if !side_dead {
                    let _ = side.cancel_post_rewrite(p.post_id);
                }
                if let Some(l) = &o.log {
                    l.line(&format!(
                        "P post_id={} tier=none status=cancelled_undo bs=0 ins=0 ms=0.0",
                        p.post_id
                    ));
                }
            }
            if !o.dry && stage == Stage::Idle {
                let status = match last_sent.take() {
                    Some((_, hwnd, mode, chars, key_ep, sent_pid))
                        if chars > 0
                            && !mode.is_compose()
                            && hotkey::key_epoch() == key_ep
                            && inject::undo_chars(mode, chars, hwnd).is_ok() =>
                    {
                        last_gap = None;
                        if pending_learn.as_ref().is_some_and(|pl| Some(pl.post_id) == sent_pid) {
                            pending_learn = None;
                        }
                        if pending_snap.as_ref().is_some_and(|(_, _, _, _, pid)| *pid == sent_pid) {
                            pending_snap = None;
                        }
                        if pending_edit.as_ref().is_some_and(|(_, _, _, _, pid)| *pid == sent_pid) {
                            pending_edit = None;
                        }
                        "已撤回上一句"
                    }
                    _ => "当前焦点已变化或已有手工输入，未撤回；请在编辑器中手动撤回",
                };
                println!("[ouuutput] {status}");
            }
        }
        if !o.dry
            && o.cfg.auto_learn
            && stage == Stage::Idle
            && pending_snap.as_ref().is_some_and(|(_, _, _, at, _)| Instant::now() >= *at)
        {
            if let Some((ehwnd, del_txt, eepoch, _, snap_pid)) = pending_snap.take() {
                if hotkey::user_epoch() == eepoch && !is_sensitive_target(ehwnd, &o.cfg) {
                    if let Some(before_txt) = caretctx::read_text_for(ehwnd) {
                        if before_txt.matches(&del_txt).count() == 1 {
                            pending_edit = Some((ehwnd, del_txt, before_txt, eepoch, snap_pid));
                        }
                    }
                }
            }
        }
        let idle_wait = !recording && tail.is_none() && stage == Stage::Idle;
        let ev = if idle_wait {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(e) => Some(e),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    flush_pending_learn(&mut pending_learn, &mut side, &o, side_dead, None, true);
                    return Ok(());
                }
            }
        } else {
            match rx.try_recv() {
                Ok(e) => Some(e),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    flush_pending_learn(&mut pending_learn, &mut side, &o, side_dead, None, true);
                    return Ok(());
                }
            }
        };
        match ev {
            Some(hotkey::HookEvent::Down {
                epoch: pressed_epoch,
            }) => {
                let ob_cap = onboarding::capture_mode();
                if ob_cap != ObCapture::Off {
                    onboarding::notify_hotkey(true);
                }
                if ob_cap == ObCapture::HotkeyTest {
                    continue;
                }
                let mut start = if o.toggle { !recording } else { true };
                if start && pending_spawn.is_some() {
                    if let Some(tx) = &o.notify {
                        let _ = tx.send("正在切换识别模型，请稍候两秒再按".to_string());
                    }
                    start = false;
                } else if start && side_dead {
                    let cur_rw_idx = REWRITE_MODE_IDX
                        .load(Ordering::Relaxed)
                        .min(tray::REWRITE_MODE_CONF.len() - 1);
                    o.cfg.rewrite_mode = tray::REWRITE_MODE_CONF[cur_rw_idx].to_string();
                    let cur_pr_idx = POST_REWRITE_IDX
                        .load(Ordering::Relaxed)
                        .min(tray::POST_REWRITE_CONF.len() - 1);
                    o.cfg.post_rewrite = tray::POST_REWRITE_CONF[cur_pr_idx].to_string();
                    o.cfg.auto_learn = AUTO_LEARN.load(Ordering::Relaxed);
                    match o.cfg.spawn(o.streaming) {
                        Ok(s) => {
                            side = s;
                            replay_sidecar_settings(&mut side, &o.cfg, o.streaming);
                            side_dead = false;
                            side_fails = 0;
                            let line = format!("[ouuutput] ASR sidecar 已重启: {}", side.model);
                            println!("{line}");
                            if let Some(l) = &o.log {
                                l.line(&format!("! {line}"));
                            }
                        }
                        Err(e) => {
                            // 起不来就不能装作在录音 —— 明确说,并且不进入录音状态
                            let line =
                                format!("[ouuutput] ✗ ASR sidecar 重启失败,这一句发不出去: {e}");
                            eprintln!("{line}");
                            if let Some(l) = &o.log {
                                l.line(&format!("! {line}"));
                            }
                            if let Some(tx) = &o.notify {
                                let _ =
                                    tx.send("ASR 引擎重启失败,请重启 ouuutput 输入法".to_string());
                            }
                            start = false;
                        }
                    }
                }
                if start {
                    // Snapshot before closing A: A keeps the old target and context.
                    let pressed = if o.dry { 0 } else { inject::focused_window() };
                    flush_pending_learn(&mut pending_learn, &mut side, &o, side_dead, None, true);
                    set_last_revert(&mut last_revert, None);
                    if let Some(p) = pending_post.take() {
                        if !side_dead {
                            let _ = side.cancel_post_rewrite(p.post_id);
                        }
                    }
                    // 上一句如果投递进了原生 Edit/RichEdit 且期间用户动手改过字，
                    // 非阻塞 diff 一次（无 UIA、跳过密码框、16384 上限）自动喂给 auto-learned.json。
                    if !o.dry && o.cfg.auto_learn {
                        if let Some((ehwnd, delivered, before_txt, eepoch, _)) = pending_edit.take() {
                            if hotkey::user_epoch() != eepoch && !is_sensitive_target(ehwnd, &o.cfg) {
                                if let Some(after_txt) = caretctx::read_text_for(ehwnd) {
                                    if let Some(edited) = caretctx::extract_edited_segment(&before_txt, &delivered, &after_txt) {
                                        let _ = side.send_learn(&delivered, &edited, "user_edit");
                                        if let Some(l) = &o.log {
                                            l.line(&format!("L user_edit len={}->{}", delivered.chars().count(), edited.chars().count()));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if tail.is_some() {
                        for fr in drain_mic(&cap) {
                            send_frame(&mut side, &mut corpus, &fr, &mut side_fails);
                            recycle_frame(&cap, fr);
                        }
                        for fr in feed_tick(&o, &mut fst) {
                            send_frame(&mut side, &mut corpus, &fr, &mut side_fails);
                        }
                        // 打断路径也必须补底噪再 finish —— 见 finish_with_pad 的注释：
                        // 漏掉它等于在「没收完就再按」这条路上退回吞字。
                        let text_idle_ms = last_text_at.elapsed().as_millis() as f64;
                        let dropped = dropped_now(&cap);
                        if let Some(t) = tail.as_mut() {
                            finish_with_pad(&mut side, &o, t, text_idle_ms);
                        }
                        if let Some(t) = tail.take() {
                            report_tail(
                                &o,
                                &t,
                                t0.elapsed().as_millis(),
                                "被下一次按下打断",
                                dropped,
                                pool_misses_now(&cap),
                                recycle_failed_now(&cap),
                                pool_reuse_now(&cap),
                                frames_out_now(&cap),
                            );
                        }
                        stage = Stage::AwaitFinal;
                    }
                    if o.feed.is_none() && cap.is_none() {
                        match audio::start(o.device.as_deref()) {
                            Ok(c) => cap = Some(c),
                            Err(e) => {
                                eprintln!("[ouuutput] 开麦失败: {e}");
                                continue;
                            }
                        }
                    }
                    if stage == Stage::AwaitFinal {
                        let prev_sensitive = practice_utterance
                            || turn_sensitive
                            || (!o.dry && is_sensitive_target(guard_hwnd, &o.cfg));
                        let old_ui = Ui {
                            log: o.log.as_ref(),
                            dry: o.dry,
                            max_bs: o.max_backspace,
                            t0,
                            focus_ok: !focus_lost && guard_hwnd == pressed,
                            user_ok: !user_interrupted && press_epoch == pressed_epoch,
                            practice: practice_utterance,
                            sensitive: prev_sensitive,
                        };
                        let result = close_previous(
                            &mut side,
                            &mut turn,
                            &mut wr,
                            &old_ui,
                            last_partial.take(),
                            cap_fired,
                            &mut delivery,
                        );
                        let _ = complete_delivery(
                            &mut delivery,
                            &wr,
                            &old_ui,
                            &o,
                            guard_hwnd,
                            wr.stopped(),
                            prev_sensitive,
                            None,
                            &mut recovered,
                        );
                        last_gap = (!wr.stopped() && wr.injected().ends_with(char::is_whitespace))
                            .then_some((guard_hwnd, press_epoch));
                        if !o.dry && !practice_utterance && !prev_sensitive {
                            let (text, raw, done) = result.unwrap_or_default();
                            if !text.is_empty() {
                                if !done && delivery.can_copy {
                                    recovered = Some((Instant::now(), text.clone(), false, None));
                                }
                                if done {
                                    history.push(if raw.is_empty() { &text } else { &raw });
                                }
                            }
                            let _ = corpus.finish(serde_json::json!({
                                "text":text,"raw":raw,
                                "reason":if done {"finish"} else {"interrupted"},
                                "utterance":utterances
                            }));
                        }
                    }
                    // Neither an abandoned preedit nor a late timeout may be committed to B.
                    wr.abandon();
                    reset_writer(&mut wr);
                    diag_undo_at = None;
                    diag_revert_at = None;
                    set_last_revert(&mut last_revert, None);
                    last_sent = None;
                    utterance_pre_sel = None;
                    // A quick re-press must not discard A's unconfirmed copy.
                    recording = true;
                    guard_hwnd = pressed;
                    press_epoch = pressed_epoch;
                    focus_lost = false;
                    practice_utterance = ob_cap == ObCapture::SpeechPractice;
                    policy = if tsf_fallback {
                        "auto".into()
                    } else {
                        o.ime_wmchar.clone()
                    };
                    if !o.dry && !practice_utterance && !side.sequenced {
                        // Old custom sidecars cannot distinguish late finals across presses.
                        wr.abandon();
                        notify_writer(
                            &o,
                            "识别侧车未提供语句编号校验，仅预览；请更新随附 asr_sidecar.py",
                        );
                    } else {
                        begin_writer(
                            &mut wr,
                            &o,
                            &policy,
                            guard_hwnd,
                            press_epoch,
                            practice_utterance,
                            last_gap.take() == Some((guard_hwnd, press_epoch)),
                        );
                        if !o.dry && !practice_utterance && !wr.mode().is_compose() {
                            utterance_pre_sel = caretctx::pre_sel_start_for(guard_hwnd);
                        }
                    }
                    let mut ctx_ready = false;
                    if !o.dry && !practice_utterance {
                        let ctx_on = CTX_BIAS.load(std::sync::atomic::Ordering::Relaxed);
                        if let Some(p) = &o.ctx_hotwords {
                            if ctx_on {
                                let terms = history.terms();
                                let n = terms.len();
                                if let Err(e) = context::write_hotwords(p, &terms) {
                                    eprintln!("[ouuutput] 上下文偏置写入失败（不影响识别）: {e}");
                                } else {
                                    ctx_ready = true;
                                }
                                if ctx_ready && n > 0
                                    && VERBOSE_CTX.load(std::sync::atomic::Ordering::Relaxed)
                                {
                                    println!(
                                        "[ouuutput] 上下文偏置: {n} 个词（来自最近 {} 句）",
                                        history.len()
                                    );
                                }
                            }
                        }
                    }
                    if o.cfg.personal_words.is_some() {
                        // 写入失败或练习模式下，本句不要沿用上一次的偏置。
                        let _ = side.send_set("ctx_bias", ctx_ready.into());
                    }
                    let can_copy = !o.dry && !practice_utterance && side.sequenced;
                    delivery = Delivery::start(wr.final_only() && !o.dry && !practice_utterance,can_copy)
                        .with_space_mode(PUNCT_SPACE.load(std::sync::atomic::Ordering::Relaxed));
                    turn_sensitive =
                        practice_utterance || (!o.dry && is_sensitive_target(guard_hwnd, &o.cfg));
                    turn = match side.begin_turn_with_sensitivity(utterances as u64 + 1, turn_sensitive) {
                        Ok(turn) => turn,
                        Err(e) => {
                            eprintln!("[asr] 无法开始新句: {e}");
                            recording = false;
                            stage = Stage::Idle;
                            turn_sensitive = false;
                            wr.abandon();
                            side_fails = SIDE_WRITE_FAIL_LIMIT;
                            continue;
                        }
                    };
                    stage = Stage::Recording;
                    last_text_at = Instant::now();
                    user_interrupted = false;
                    released_tick = 0;
                    // 新的一句:上限重新起算,上一句的 partial 不能带过来定稿。
                    await_since = None;
                    last_partial = None;
                    cap_fired = false;
                    cap_waited = None;
                    released_at = None;
                    if !practice_utterance && !o.dry && !turn_sensitive {
                        corpus.begin();
                    }
                    utterances += 1;
                    fst.begin_utterance();
                    println!("[ouuutput] ● 第 {utterances} 句 开始采集");
                    // 录音中用**悬浮球**（只表示"正在听"+波形），细条留给识别出来的文字。
                    ov_record_start(&o.overlay);
                } else if should_enter_tail_on_down(recording, side_dead) {
                    // 仅当确实处于录音中（toggle 再按停止）且 sidecar 存活时才进尾巴收尾；
                    // 异步切换模型期间（pending_spawn.is_some()）或 sidecar 重启失败时
                    // start=false 且 recording=false，绝不能误开 Tail/AwaitFinal 导致永久假死。
                    recording = false;
                    stage = Stage::Tail;
                    begin_tail(&mut tail, &o);
                    println!("[ouuutput] ○ 松开 —— 先把尾巴收完再识别......");
                    // 松手 = 不再听;边缘光从这里开始淡出
                    ov_record_end(&o.overlay);
                }
            }
            Some(hotkey::HookEvent::Up) => {
                let ob_cap = onboarding::capture_mode();
                if ob_cap != ObCapture::Off {
                    onboarding::notify_hotkey(false);
                }
                if !o.toggle && recording {
                    recording = false;
                    stage = Stage::Tail;
                    begin_tail(&mut tail, &o);
                    println!("[ouuutput] ○ 松开 —— 先把尾巴收完再识别......");
                    ov_record_end(&o.overlay);
                }
            }
            None => {}
        }

        // 2) 采集 → sidecar（录音时喂；松键后继续喂尾巴，喂够了才 finish）
        // 本轮采集流是否已断开：断开后必须丢掉 Capture，否则下一次按下只会
        // 立刻再次收到 Disconnected —— 表现为「按了没反应」，永远恢复不了。
        let mut cap_dead = false;
        if recording {
            if o.feed.is_some() {
                for fr in feed_tick(&o, &mut fst) {
                    ov_level(&o.overlay, frame_rms(&fr) * 6.0);
                    send_frame(&mut side, &mut corpus, &fr, &mut side_fails);
                }
                // 测试用:喂到指定位置就当用户松手了(和真按一下右 Ctrl 抬起等价)
                if let Some(rel) = o.feed_release {
                    let at = (rel * audio::TARGET_RATE as f64) as usize;
                    if fst.pos >= at {
                        let fed_ms = fst.pos as f64 * 1000.0 / audio::TARGET_RATE as f64;
                        recording = false;
                        stage = Stage::Tail;
                        begin_tail(&mut tail, &o);
                        println!("[ouuutput] ○ 测试:喂到 {fed_ms:.0}ms 自动松手 —— 收尾巴......");
                    }
                }
                // 还没到下一帧:睡到那一刻(等帧即醒),别再每 4ms 空转一圈
                if fst.next.map(|t| Instant::now() < t).unwrap_or(true) {
                    feed_wait(&fst);
                }
            } else if let Some(c) = &cap {
                // 每轮把队列**取空**,而不是只取一帧。
                //
                // 原写法(每轮一帧)在循环某轮变慢时会永久性落后:
                // 长句修正要先退格再重打,那一段是同步 SendInput,
                // 一旦耗时超过 32ms,麦克风队列就积压;
                // 之后仍然每轮只取一帧 —— 追不上,屏幕长时间不动,
                // 直到某轮偶然快了补上几帧,文字突然跳一大段。
                // 用户看到的就是「卡住,松手后一次全出来」。
                //
                // 上限 32 帧(约 1 秒音频):防止极端积压时单轮阻塞太久,
                // 剩下的留给下一轮。
                //
                // 第一帧**阻塞等**(有帧立刻醒,不再靠 `sleep(4ms)` 轮询 —— 体检报告 §5.2),
                // 后面的用 try_recv 把已经到的取空。
                let mut got = 0;
                let mut disconnected = false;
                loop {
                    let next = if got == 0 {
                        match c
                            .rx
                            .recv_timeout(Duration::from_millis(audio::FRAME_MS as u64))
                        {
                            Ok(f) => Some(f),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => {
                                disconnected = true;
                                None
                            }
                        }
                    } else {
                        match c.rx.try_recv() {
                            Ok(f) => Some(f),
                            Err(mpsc::TryRecvError::Empty) => None,
                            Err(mpsc::TryRecvError::Disconnected) => {
                                disconnected = true;
                                None
                            }
                        }
                    };
                    let Some(f) = next else { break };
                    // 悬浮球波形:真实音量驱动(不是装饰动画)。
                    // 麦克风原始 RMS 很小(正常说话 0.02~0.2),
                    // 乘 6 再钳到 0..1,让"正常说话"能占到波形高度的 6~7 成。
                    ov_level(&o.overlay, frame_rms(&f) * 6.0);
                    send_frame(&mut side, &mut corpus, &f, &mut side_fails);
                    // 用完就还(T6.3):**这是生产路径上最主要的取帧处**,
                    // 漏了它,回调里每帧都得新开一个 Vec —— 实测"池未命中"会随句数线性涨。
                    recycle_frame(&cap, f);
                    got += 1;
                    if got >= 32 {
                        break;
                    }
                }
                if disconnected {
                    // 采集流断了（设备被拔/被独占/驱动报错）。
                    // 语义上就是「这一句到此为止」：必须走和松手一样的收尾，
                    // 包括把录音指示收掉、把死掉的 Capture 丢掉。
                    //
                    // 🔴 以前这里只改 recording/stage，既不淡出边缘光、也不丢 Capture：
                    //    · 边缘光永远挂在屏幕上，而且它是 60fps 全屏重绘，白烧一个核；
                    //    · 之后每次按下热键都会在这里立刻再断一次，用户看到的是
                    //      「输入法彻底卡死、还关不掉」。
                    recording = false;
                    stage = Stage::AwaitFinal;
                    let _ = side.pad_silence(effective_pad_ms(&o), 0.0005);
                    let _ = side.finish();
                    ov_record_end(&o.overlay);
                    cap_dead = true;
                    if let Some(l) = &o.log {
                        l.line(&format!(
                            "D {:6}ms  麦克风流断开 → 按松手收尾（丢弃采集会话，下次按下重开）",
                            t0.elapsed().as_millis()
                        ));
                    }
                    eprintln!(
                        "[ouuutput] ⚠ 麦克风流已断开 —— 本句按松手收尾,下次按下时重新打开麦克风"
                    );
                }
                // 没有 `got == 0` 的小睡了:第一帧本身就是带超时的阻塞等待
                // (有帧立刻醒),队列空时它已经等过了(体检报告 §5.2)。
            }
        } else if tail.is_some() {
            let finished = {
                let text_idle_ms = last_text_at.elapsed().as_millis() as f64;
                let t = tail.as_mut().unwrap();
                tail_tick(
                    &mut side,
                    &mut corpus,
                    &o,
                    &cap,
                    &mut fst,
                    t,
                    text_idle_ms,
                    &mut side_fails,
                )
            };
            if finished {
                if let Some(t) = tail.take() {
                    released_at = Some(t.start);
                    released_tick = t.start_tick;
                    report_tail(
                        &o,
                        &t,
                        t0.elapsed().as_millis(),
                        "安静了/到上限",
                        dropped_now(&cap),
                        pool_misses_now(&cap),
                        recycle_failed_now(&cap),
                        pool_reuse_now(&cap),
                        frames_out_now(&cap),
                    );
                }
                stage = Stage::AwaitFinal;
                println!("[ouuutput] ○ 尾巴收完，识别中……");
                // 收尾结束 → 细条模式才切回细条（这时才开始出文字）。
                //
                // 🔴 这里原本不看模式，无条件 show_bar("")。后果是：
                //   边缘光/悬浮球模式在松手后会被**强行切成空细条** ——
                //   边缘光瞬间消失（不是淡出），而且留下一个空的半透明条挂在屏幕上。
                //   必须按模式分流。
                if overlay_mode() == 1 {
                    if let Some(ov) = ov_get() {
                        ov.show_bar("");
                    }
                }
            }
        } else if stage == Stage::AwaitFinal {
            // 等这一句的定稿:直接等 sidecar 的消息通道 —— 它的 final 一到就醒。
            // 以前这一支落在下面的 `sleep(8ms)` 上:定稿本来 11ms 就回来,却要按
            // 8ms 的刻度白醒一次,闲着也是每秒醒 125 次(体检报告 §5.2)。
            // (「什么都没在做」的空闲状态不会走到这里 —— 那种情况下循环开头
            //  已经阻塞在热键通道上了。)
            if let Some(c) = &cap {
                // 常驻麦:这期间的帧不属于这一句,排掉防堆积 —— 但**排掉也要还**
                // (T6.3):不还的话回调里每帧都得新开缓冲,实时线程一直在分配。
                while let Ok(f) = c.rx.try_recv() {
                    c.recycle(f);
                }
            }
            // Read queued finals first; a timeout is not a second producer on this channel.
            match side.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(m) => buf.push(m),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // 读线程已经退出(sidecar 没了):小睡,别空转 ——
                    // 下一拍看门狗就会判死并提示。
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        } else if o.lazy_mic {
            cap = None; // 按需模式:松手就释放麦克风
        } else {
            let mut errored = false;
            if let Some(c) = &cap {
                // 空闲期排掉堆积(不属于任何一句),但**排掉也要还**(T6.3)。
                while let Ok(f) = c.rx.try_recv() {
                    c.recycle(f);
                }
                // 驱动报过错 = 这条流已经不可信。留着它,下次按下热键只会
                // 收不到任何音频(用户看到「没输入」);丢掉它,下一次
                // audio::start 会重新打开麦克风。
                errored = c.stats.stream_errors.load(Ordering::Relaxed) > 0;
            }
            if errored {
                cap = None;
                eprintln!("[ouuutput] ⚠ 麦克风流报过错,已释放;下次按下热键时重新打开");
            }
            // 这里不再 `sleep(8ms)`:空闲的等待已经在循环开头
            // (`rx.recv_timeout`)做掉了 —— 热键一来立刻醒(体检报告 §5.2)。
        }

        if cap_dead {
            cap = None; // 死流必须丢，否则下次按下会立刻再断一次
        }

        // 2.5) 托盘开关 → sidecar（立刻改策略，不必重开）
        while let Ok(key) = ctl.try_recv() {
            if let Some(eng) = key.strip_prefix("asr_engine:") {
                let norm = if eng == "tinyasr" { "tinyasr" } else { "xasr" };
                pending_engine = Some(norm.to_string());
                continue;
            }
            if let Some(rm) = key.strip_prefix("rewrite_mode:") {
                let norm = match rm {
                    "local" => "local",
                    "cloud" => "cloud",
                    _ => "off",
                };
                o.cfg.rewrite_mode = norm.to_string();
                if norm != "cloud" {
                    if let Some(p) = pending_post.take() {
                        if !side_dead {
                            let _ = side.cancel_post_rewrite(p.post_id);
                        }
                    }
                }
                let _ = side.send_set("rewrite_mode", serde_json::Value::String(norm.to_string()));
                continue;
            }
            if let Some(pr) = key.strip_prefix("post_rewrite:") {
                let norm = match pr {
                    "hud" => "hud",
                    "off" => "off",
                    _ => "auto",
                };
                o.cfg.post_rewrite = norm.to_string();
                if norm == "off" {
                    if let Some(p) = pending_post.take() {
                        if !side_dead {
                            let _ = side.cancel_post_rewrite(p.post_id);
                        }
                    }
                }
                let eff = o.cfg.effective_post_rewrite(o.streaming).to_string();
                let _ = side.send_set("post_rewrite", serde_json::Value::String(eff));
                continue;
            }
            // 静音门槛是"值"而不是"开关"，单独一条格式：silence_sec:15
            if let Some(sec) = key.strip_prefix("silence_sec:") {
                let _ = side.send_set("silence_sec", serde_json::Value::String(sec.to_string()));
                continue;
            }
            let v = match key.as_str() {
                "punct_mode" => serde_json::Value::String(
                    if PUNCT_SPACE.load(std::sync::atomic::Ordering::Relaxed) {
                        "space".into()
                    } else {
                        "keep".into()
                    },
                ),
                "merge_terms" => {
                    serde_json::Value::Bool(MERGE_TERMS.load(std::sync::atomic::Ordering::Relaxed))
                }
                "fix_case" => {
                    serde_json::Value::Bool(FIX_CASE.load(std::sync::atomic::Ordering::Relaxed))
                }
                "ctx_bias" => {
                    serde_json::Value::Bool(CTX_BIAS.load(std::sync::atomic::Ordering::Relaxed))
                }
                "auto_learn" => {
                    let on = AUTO_LEARN.load(std::sync::atomic::Ordering::Relaxed);
                    o.cfg.auto_learn = on;
                    if !on {
                        pending_snap = None;
                        pending_edit = None;
                        pending_learn = None;
                    }
                    serde_json::Value::Bool(on)
                }
                _ => continue,
            };
            let _ = side.send_set(&key, v);
        }
        if stage == Stage::Idle && tail.is_none() && !recording {
            if let Some((next_eng, prev_eng, spawn_rx)) = pending_spawn.take() {
                match spawn_rx.try_recv() {
                    Ok(Ok(mut s)) => {
                        let idx = apply_engine_switch_outcome(
                            &mut o.cfg,
                            &next_eng,
                            &prev_eng,
                            true,
                            if !o.dry && o.feed.is_none() {
                                o.conf_path.as_deref()
                            } else {
                                None
                            },
                        );
                        let cur_rw_idx = REWRITE_MODE_IDX
                            .load(Ordering::Relaxed)
                            .min(tray::REWRITE_MODE_CONF.len() - 1);
                        o.cfg.rewrite_mode = tray::REWRITE_MODE_CONF[cur_rw_idx].to_string();
                        let cur_pr_idx = POST_REWRITE_IDX
                            .load(Ordering::Relaxed)
                            .min(tray::POST_REWRITE_CONF.len() - 1);
                        o.cfg.post_rewrite = tray::POST_REWRITE_CONF[cur_pr_idx].to_string();
                        o.cfg.auto_learn = AUTO_LEARN.load(Ordering::Relaxed);
                        replay_sidecar_settings(&mut s, &o.cfg, o.streaming);
                        side = s;
                        side_dead = false;
                        side_fails = 0;
                        pending_post = None;
                        let name = tray::ASR_ENGINE_NAMES[idx];
                        let line = format!("[ouuutput] 已切换识别模型 → {name} ({})", side.model);
                        println!("{line}");
                        if let Some(l) = &o.log {
                            l.line(&format!("! {line}"));
                        }
                        if let Some(tx) = &o.notify {
                            let _ = tx.send(format!("已切换识别模型：{name}"));
                        }
                    }
                    Ok(Err(e)) => {
                        let prev_idx = apply_engine_switch_outcome(
                            &mut o.cfg,
                            &next_eng,
                            &prev_eng,
                            false,
                            None,
                        );
                        let line = format!("[ouuutput] ✗ 切换识别模型失败，已保留 {prev_eng}: {e}");
                        eprintln!("{line}");
                        if let Some(l) = &o.log {
                            l.line(&format!("! {line}"));
                        }
                        if let Some(tx) = &o.notify {
                            let _ = tx.send(format!(
                                "切换模型失败，已保留 {}",
                                tray::ASR_ENGINE_NAMES[prev_idx]
                            ));
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        pending_spawn = Some((next_eng, prev_eng, spawn_rx));
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        let _ = apply_engine_switch_outcome(
                            &mut o.cfg,
                            &next_eng,
                            &prev_eng,
                            false,
                            None,
                        );
                    }
                }
            }
            if pending_spawn.is_none() {
                if let Some(next_eng) = pending_engine.take() {
                    if next_eng != o.cfg.asr_engine || side_dead {
                        let prev_eng = o.cfg.asr_engine.clone();
                        let mut spawn_cfg = o.cfg.clone();
                        spawn_cfg.asr_engine = next_eng.clone();
                        let cur_rw_idx = REWRITE_MODE_IDX
                            .load(Ordering::Relaxed)
                            .min(tray::REWRITE_MODE_CONF.len() - 1);
                        spawn_cfg.rewrite_mode = tray::REWRITE_MODE_CONF[cur_rw_idx].to_string();
                        let cur_pr_idx = POST_REWRITE_IDX
                            .load(Ordering::Relaxed)
                            .min(tray::POST_REWRITE_CONF.len() - 1);
                        spawn_cfg.post_rewrite = tray::POST_REWRITE_CONF[cur_pr_idx].to_string();
                        spawn_cfg.auto_learn = AUTO_LEARN.load(Ordering::Relaxed);
                        let streaming = o.streaming;
                        let (tx, rx_sp) = mpsc::sync_channel(1);
                        match std::thread::Builder::new()
                            .name("ouuutput-sidecar-switch".into())
                            .spawn(move || {
                                let _ = tx.send(spawn_cfg.spawn(streaming));
                            })
                        {
                            Ok(_) => {
                                println!("[ouuutput] 正在后台切换识别模型 → {next_eng}...");
                                pending_spawn = Some((next_eng, prev_eng, rx_sp));
                            }
                            Err(e) => {
                                let _ = apply_engine_switch_outcome(
                                    &mut o.cfg,
                                    &next_eng,
                                    &prev_eng,
                                    false,
                                    None,
                                );
                                eprintln!("[ouuutput] ✗ 启动切换线程失败: {e}");
                            }
                        }
                    } else {
                        let cur_idx = if o.cfg.asr_engine == "tinyasr" { 1 } else { 0 };
                        ASR_ENGINE_IDX.store(cur_idx, Ordering::Relaxed);
                        tray::set_flags(current_tray_flags(
                            SILENCE_SEC.load(Ordering::Relaxed),
                            cur_idx,
                            REWRITE_MODE_IDX.load(Ordering::Relaxed),
                        ));
                    }
                }
            }
        }
        // Guard the entire utterance, not just the release tail. The optional
        // legacy focus flag only controls extra diagnostics, not safety checks.
        if !o.dry
            && !practice_utterance
            && !focus_lost
            && guard_hwnd != 0
            && stage != Stage::Idle
            && inject::focused_window() != guard_hwnd
        {
            focus_lost = true;
            wr.abandon();
            ov_hide(&o.overlay);
            if o.focus_guard {
                eprintln!("[inject] 焦点已改变，停止本句写入");
            }
        }
        if stage == Stage::AwaitFinal {
            if await_since.is_none() {
                await_since = Some(Instant::now());
            }
        } else {
            await_since = None;
        }

        if !o.dry && !practice_utterance && !user_interrupted && stage != Stage::Idle {
            let rel_tick = tail.as_ref().map(|t| t.start_tick).unwrap_or(released_tick);
            let simulated = diag_key_after.is_some_and(|ms| {
                rel_tick != 0 && hotkey::input_clock_ms() >= rel_tick.saturating_add(ms)
            });
            if hotkey::user_epoch() != press_epoch || simulated {
                user_interrupted = true;
                wr.abandon();
                ov_hide(&o.overlay);
                eprintln!("[inject] 已检测到手工编辑，停止改写");
            }
        }
        side.drain(&mut buf);
        let mut post_msgs: Vec<PostRewriteMsg> = Vec::new();
        let mut turn_msgs: Vec<Msg> = Vec::with_capacity(buf.len());
        for m in buf.drain(..) {
            match m {
                Msg::PostRewrite {
                    post_id,
                    base,
                    text,
                    cloud_spans,
                    changed,
                    status,
                    ms,
                } => post_msgs.push(PostRewriteMsg {
                    post_id,
                    base,
                    text,
                    cloud_spans,
                    changed,
                    status,
                    ms,
                }),
                other => turn_msgs.push(other),
            }
        }
        for m in turn.accept_batch(turn_msgs, stage == Stage::AwaitFinal) {
            if stage == Stage::Idle {
                continue;
            }
            if cap_fired && matches!(&m, Msg::Partial { .. }) {
                continue;
            }
            // Pause markers are not a user release. Keep one field binding
            // and aggregate all segments, including a trailing empty finish.
            let segment = matches!(&m,Msg::Final {reason,..} if reason=="endpoint");
            if let Msg::Partial {
                text,
                raw,
                cloud_spans,
                ..
            } = &m
            {
                last_text_at = Instant::now();
                if !text.is_empty() {
                    last_partial = Some((text.clone(), raw.clone(), cloud_spans.clone()));
                    last_sent = None;
                }
            }
            let Some(m) = delivery.next(m) else { continue; };
            if segment && delivery.release {
                last_partial = None;
                cap_fired = false;
                await_since = None;
            }
            let is_error = matches!(&m, Msg::Error { .. });
            let is_final_finish = matches!(&m, Msg::Final { reason, .. } if reason == "finish");
            let is_final_endpoint = matches!(&m, Msg::Final { reason, .. } if reason == "endpoint");

            turn_sensitive |= !o.dry && is_sensitive_target(guard_hwnd, &o.cfg);
            let sensitive = practice_utterance || turn_sensitive;
            let ui = Ui {
                log: o.log.as_ref(),
                dry: o.dry,
                max_bs: o.max_backspace,
                t0,
                focus_ok: !focus_lost,
                user_ok: !user_interrupted,
                practice: practice_utterance,
                sensitive,
            };
            // Deliver before optional disk I/O, never after a slow corpus flush.
            let nonempty_final = matches!(&m,Msg::Final{text,..} if !text.is_empty());
            let uncertain = wr.mode() == inject::KeyMode::Tsf;
            let failed = handle_msg(m.clone(), &mut wr, &ui);
            let cur_post_id = if is_final_finish {
                let id = next_post_id;
                next_post_id = next_post_id.wrapping_add(1).max(1);
                Some(id)
            } else {
                None
            };
            let mut finish_receipt: Option<DeliveryReceipt> = None;
            if is_final_finish {
                let delivered_snap = if !failed && !wr.stopped() && !o.dry && !practice_utterance && !sensitive {
                    let s = wr.injected().trim().to_string();
                    (!s.is_empty()).then_some(s)
                } else {
                    None
                };
                finish_receipt = complete_delivery(
                    &mut delivery,
                    &wr,
                    &ui,
                    &o,
                    guard_hwnd,
                    failed,
                    sensitive,
                    cur_post_id,
                    &mut recovered,
                );
                pending_snap = if o.cfg.auto_learn && !sensitive {
                    delivered_snap.map(|del_txt| {
                        (
                            guard_hwnd,
                            del_txt,
                            hotkey::user_epoch(),
                            Instant::now() + Duration::from_millis(120),
                            cur_post_id,
                        )
                    })
                } else {
                    None
                };
            }
            // 上下文偏置：定稿时记下这句的**原文**（不是渲染后的文本 ——
            // 渲染层做过标点/空格整形，拿来抽术语反而更脏）。要在 handle_msg 之前取。
            if !practice_utterance
                && !o.dry
                && !sensitive
                && onboarding::capture_mode() != ObCapture::SpeechPractice
            {
                if let Msg::Final { text, raw, reason, .. } = &m {
                    // cap 是"先打上屏的那一版",不是这一句的终稿:别让它进上下文偏置历史
                    // (否则同一句会进两次,抽术语时算重)。
                    if reason != "cap" {
                        let rec = if raw.is_empty() {
                            text.as_str()
                        } else {
                            raw.as_str()
                        };
                        history.push_with_id(cur_post_id, rec);
                    }
                    // 语料:一句一份(音频在 send_frame 那边攒好了,这里收口)。
                    // 只在真定稿(`finish`)时写 —— cap 那次不是终稿,写了就会一句两份。
                    if reason == "finish" {
                        // 松键时刻:正常情况下尾巴收完时就记下了(`released_at`);
                        // 但**定稿可能赶在尾巴收完之前到**(sidecar 自己判到端点、或假侧车按脚本吐),
                        // 那就直接从还活着的尾巴上取 —— 两种都要算得出"松键→出字",
                        // 否则语料里这一列会莫名其妙是 null(2026-10-31 实测踩到)。
                        let rel = released_at.or_else(|| tail.as_ref().map(|t| t.start));
                        let wait_ms = rel.map(|r| r.elapsed().as_millis() as u64);
                        let row = serde_json::json!({
                            "text": text,
                            "raw": raw,
                            "reason": reason,
                            // 松键→出字(用户实际等待);cap 触发过就再记一笔上限等了多久
                            "wait_ms": wait_ms,
                            "cap_waited_ms": cap_waited,
                            "dropped_frames": dropped_now(&cap),
                        });
                        if let Some(p) = corpus.finish(row) {
                            if let Some(l) = o.log.as_ref() {
                                l.line(&format!(
                                    "C 语料 {p}  ({} 句 / {})",
                                    corpus.written(),
                                    corpus.limits()
                                ));
                            }
                        }
                    }
                }
            }
            if failed && uncertain {
                // A lost acknowledgement may have applied. Never replay via a second channel.
                tsf_fallback = true;
            }
            if is_error {
                recording = false;
                tail = None;
                stage = Stage::Idle;
                wr.abandon();
                ov_hide(&o.overlay);
                if !o.dry && !practice_utterance && !sensitive {
                    if let Some((text, raw, _)) = last_partial.take().filter(|_| delivery.can_copy) {
                        recovered = Some((Instant::now(), delivery.preview(&text), false, None));
                        let _ = corpus
                            .finish(serde_json::json!({"text":text,"raw":raw,"reason":"error"}));
                    }
                    notify_writer(&o, "识别中止，未重发；可在托盘复制最近识别稿");
                } else {
                    last_partial = None;
                }
                practice_utterance = false;
                turn_sensitive = false;
            } else if is_final_finish || is_final_endpoint {
                if !o.dry
                    && !practice_utterance
                    && !wr.stopped()
                    && (nonempty_final || !wr.injected().is_empty())
                {
                    let chars = wr.injected().chars().count();
                    last_gap = wr.injected().ends_with(char::is_whitespace)
                        .then_some((guard_hwnd, press_epoch));
                    if chars > 0 && !wr.mode().is_compose() && guard_hwnd != 0 {
                        last_sent = Some((
                            Instant::now(),
                            guard_hwnd,
                            wr.mode(),
                            chars,
                            hotkey::key_epoch(),
                            cur_post_id,
                        ));
                    }
                }
                last_partial = None;
                if is_final_endpoint {
                    // An endpoint is a segment boundary, not an acknowledgement of finish.
                    // Do not transfer a failed/abandoned field to the next segment.
                    if !wr.stopped() && !focus_lost && !user_interrupted {
                        wr.abandon();
                        reset_writer(&mut wr);
                        begin_writer(
                            &mut wr,
                            &o,
                            &policy,
                            guard_hwnd,
                            press_epoch,
                            practice_utterance,
                            last_gap.take() == Some((guard_hwnd, press_epoch)),
                        );
                        utterance_pre_sel = None;
                    }
                    cap_fired = false;
                    await_since = None;
                } else {
                    let prev_delivery_for_same_hwnd_recent = last_delivered_target
                        .is_some_and(|(h, at)| h == guard_hwnd && at.elapsed() < Duration::from_millis(100));
                    if let (Some(pid), Some(rcpt)) = (cur_post_id, finish_receipt.take()) {
                        if rcpt.written && guard_hwnd != 0 {
                            last_delivered_target = Some((guard_hwnd, Instant::now()));
                        }
                        let post_allowed = can_request_post_rewrite(
                            o.dry,
                            practice_utterance,
                            sensitive,
                            failed,
                            wr.stopped(),
                            rcpt.written,
                            onboarding::capture_mode() == ObCapture::Off,
                            side.sequenced,
                            side_dead,
                            guard_hwnd,
                            o.streaming,
                            delivery.release,
                            &o.cfg,
                            &rcpt.base_hud,
                        );
                        if post_allowed {
                            let cls = inject::target_class(guard_hwnd);
                            let expected_sel_end = if rcpt.mode == inject::KeyMode::Keys
                                && !prev_delivery_for_same_hwnd_recent
                                && caretctx::supports_context(&cls)
                            {
                                utterance_pre_sel.and_then(|pre| {
                                    let rich = !cls.eq_ignore_ascii_case("edit");
                                    let add = caretctx::utf16_len_in_control(&rcpt.base_injected, rich) as u32;
                                    pre.checked_add(add)
                                })
                            } else {
                                None
                            };
                            let now = Instant::now();
                            let not_before = if matches!(rcpt.mode, inject::KeyMode::WmChar(_)) {
                                now + Duration::from_millis(60)
                            } else {
                                now
                            };
                            let expires_at = now + Duration::from_millis(o.cfg.post_rewrite_window_ms);
                            let ctx_key = format!(
                                "{:#x}:{}:{}",
                                guard_hwnd,
                                inject::target_pid(guard_hwnd),
                                cls
                            );
                            let base_hud_send = rcpt.base_hud.clone();
                            pending_post = Some(PendingPostRewrite {
                                post_id: pid,
                                hwnd: guard_hwnd,
                                mode: rcpt.mode,
                                base_hud: rcpt.base_hud,
                                base_injected: rcpt.base_injected,
                                prefix: rcpt.prefix,
                                trailing_space: rcpt.trailing_space,
                                user_epoch: hotkey::user_epoch(),
                                key_epoch: hotkey::key_epoch(),
                                trigger_epoch: hotkey::trigger_epoch(),
                                expected_sel_end,
                                not_before,
                                expires_at,
                                deferred_msg: None,
                            });
                            if let Err(e) = side.rewrite_after_commit(pid, &base_hud_send, &ctx_key) {
                                pending_post = None;
                                eprintln!("[asr] 发送 rewrite_after_commit 失败: {e}");
                            }
                        }
                    }
                    wr.abandon();
                    reset_writer(&mut wr);
                    if !o.dry && !practice_utterance && last_sent.is_some() {
                        diag_undo_at = diag_undo_ms
                            .and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
                    }
                    stage = Stage::Idle;
                    practice_utterance = false;
                    turn_sensitive = false;
                }
            }
        }
        for pm in post_msgs {
            let matches_pending = pending_post
                .as_ref()
                .is_some_and(|p| p.post_id == pm.post_id && p.base_hud == pm.base);
            if !matches_pending {
                if let Some(l) = &o.log {
                    let cur_pid = pending_post.as_ref().map(|p| p.post_id).unwrap_or(0);
                    l.line(&format!(
                        "P post_id={} tier=none status=late_drop cur_pending={} remote_status={} changed={} ms={:.1}",
                        pm.post_id, cur_pid, pm.status, pm.changed, pm.ms
                    ));
                }
                continue;
            }
            if pm.status != "ok" || !pm.changed || pm.text == pm.base {
                if let Some(p) = pending_post.take() {
                    if let Some(l) = &o.log {
                        l.line(&format!(
                            "P post_id={} tier=none status={} changed=false ms={:.1}",
                            p.post_id, pm.status, pm.ms
                        ));
                    }
                }
                continue;
            }
            if let Some(p) = pending_post.as_mut() {
                if Instant::now() < p.not_before {
                    p.deferred_msg = Some(pm);
                    continue;
                }
            }
            if let Some(ready_p) = pending_post.take() {
                if let Some(rev) = apply_post_rewrite(
                    ready_p,
                    pm,
                    &o,
                    stage,
                    recording,
                    tail.is_some(),
                    &mut recovered,
                    &mut last_sent,
                    &mut last_gap,
                    &mut pending_snap,
                    &mut pending_edit,
                    &mut history,
                    &mut pending_learn,
                ) {
                    set_last_revert(&mut last_revert, Some(rev));
                    diag_revert_at = diag_revert_ms
                        .and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
                }
            }
        }
        // Only the ASR sidecar produces wire finals. Decide on a provisional
        // handoff after consuming that turn's queued events, not before.
        if let Some((waited, text, raw, cloud_spans)) = cap_due(
            stage,
            cap_fired,
            final_wait_ms,
            await_since.map(|t| t.elapsed().as_millis()),
            last_partial.as_ref(),
        ) {
            // A timeout is not a final; keep the HUD live, don't commit a
            // partial or change the clipboard before the actual finish.
            if delivery.release {
                cap_waited = Some(waited);
                continue;
            }
            cap_fired = true;
            cap_waited = Some(waited);
            turn_sensitive |= !o.dry && is_sensitive_target(guard_hwnd, &o.cfg);
            let cap_sensitive = practice_utterance || turn_sensitive;
            let ui = Ui {
                log: o.log.as_ref(),
                dry: o.dry,
                max_bs: o.max_backspace,
                t0,
                focus_ok: !focus_lost,
                user_ok: !user_interrupted,
                practice: practice_utterance,
                sensitive: cap_sensitive,
            };
            if !o.dry && !practice_utterance && delivery.can_copy && !cap_sensitive {
                recovered = Some((Instant::now(), text.clone(), false, None));
            }
            handle_msg(
                Msg::Final {
                    text,
                    raw,
                    reason: "cap".into(),
                    cloud_spans,
                },
                &mut wr,
                &ui,
            );
        }
    }
}

fn cap_due(
    stage: Stage,
    already: bool,
    limit: u128,
    elapsed: Option<u128>,
    best: Option<&PartialBest>,
) -> Option<CapTrigger> {
    let waited = elapsed?;
    if stage != Stage::AwaitFinal || already || limit == 0 || waited < limit {
        return None;
    }
    let (text, raw, cloud_spans) = best?;
    if text.is_empty() {
        return None;
    }
    Some((waited, text.clone(), raw.clone(), cloud_spans.clone()))
}

/// 尾巴参数（run 和 config 都用它，保证两边说的是一回事）。
fn tail_of(a: &Args) -> Result<TailCfg> {
    // The bundled X-ASR 160 still improves with ~800 ms of right context.
    // This is synthetic audio decoded immediately, not a longer mic recording.
    let model = a
        .s("model_dir", "--model-dir")
        .unwrap_or_else(|| DEFAULT_MODEL.to_string());
    let pad_default = if Path::new(&model).file_name() == Some(std::ffi::OsStr::new(DEFAULT_MODEL))
    {
        800
    } else {
        480
    };
    Ok(TailCfg {
        min_ms: a.u("tail_ms", "--tail-ms", 200)? as u32,
        max_ms: a.u("tail_max_ms", "--tail-max-ms", 1200)? as u32,
        quiet_ms: a.u("tail_quiet_ms", "--tail-quiet-ms", 250)? as u32,
        pad_ms: a.u("tail_pad_ms", "--tail-pad-ms", pad_default)? as u32,
        rms: a.f("tail_rms", "--tail-rms", 0.012)? as f32,
    })
}

/// 拉起进程外看门狗(见 `cmd_guard`)。失败只告警 —— 它只是"硬崩时的最后一道保险",
/// 拉不起来不该拖累正常运行。
fn spawn_key_guard() {
    use std::os::windows::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // 绝对路径 + **单一日志文件**:看门狗是另起的进程,它的 CWD 未必是仓库根;
    // 而每次启动留一个 `guard-<pid>.log` 会攒出一堆一次性文件 —— 统一写 `logs/guard.log`,
    // 每行带 `parent=<pid>`,谁是谁一眼看得出。
    let log = find_root().join("logs").join("guard.log");
    let pid = std::process::id().to_string();
    // CREATE_NO_WINDOW:别给用户弹第二个黑窗口
    let spawned = std::process::Command::new(exe)
        .args(["guard", "--parent", &pid, "--log"])
        .arg(&log)
        .creation_flags(0x0800_0000)
        .spawn();
    match spawned {
        Ok(_) => eprintln!("[ouuutput] 键看门狗已就位(硬崩时补发抬起): {}", log.display()),
        Err(e) => eprintln!("[ouuutput] 键看门狗没起来({e});硬崩时按键可能残留,可手动 ouuutput release-keys"),
    }
}

/// 进程外看门狗(T6.7):**硬崩**之后把抬起补上。
///
/// 进程内那条路(`uninstall()` / 每拍失同步自检)只在"还有机会跑代码"时有效;
/// 段错误、被任务管理器结束、断点卡死这些情况下什么都没跑,系统那边(以及被我们
/// 的钩子吃掉了抬起的那一方)就永久闩着 —— 用户表现是"整个鼠标点不活"、
/// "空格打不出",2026-10-28 真卡了 20 分钟。
///
/// 这个进程由引擎在装钩子时拉起,只做三件事:等父进程退出 → 读共享标志 → 该补就补。
/// 补的动作复用 `panic_release()`:本进程里没有钩子,注入就是"先卸钩子再注入"
/// 那条正确顺序(见 hotkey.rs 里 `release-keys` 的说明)。
fn cmd_guard(a: &Args) -> Result<()> {
    let parent = a.u("parent", "--parent", 0)? as u32;
    let log = a.s("log", "--log");
    if parent == 0 {
        anyhow::bail!("guard 需要 --parent <pid>");
    }
    // 每行都带 `parent=<pid>`:单文件里要能分清是哪次引擎的看门狗写的
    // (测试也靠它做机检判据,所以这行格式别随手改)。
    let note = |msg: &str| {
        if let Some(p) = &log {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "parent={parent} {msg}");
            }
        }
    };
    // ⚠️ 顺序要紧:**先把共享视图拿到手再等父进程死**。命名内核对象在最后一个句柄
    // 关掉时消失,父进程一死它的句柄就没了 —— 那时再 OpenFileMapping 只会失败,
    // 于是"标志为 1"永远读不到(第一版就这么写的,回归逮住了)。
    let mut view = 0isize;
    for _ in 0..20 {
        view = hotkey::open_guard_view_held();
        if view != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    // 等父进程退出(句柄没了就直接往下走 —— 结果一样是"读标志")
    let h = unsafe { OpenProcess(0x0010_0000 /* SYNCHRONIZE */, 0, parent) };
    if h != 0 {
        unsafe {
            WaitForSingleObject(h, u32::MAX);
            CloseHandle(h);
        }
    }
    // 认领:块里记的 pid 必须就是我守的那个,否则视为"不是我的"(可能是上一轮残留)
    let owner = hotkey::read_guard_pid(view);
    let mine = view != 0 && (owner == 0 || owner == parent);
    match (mine, hotkey::read_flag_at(view)) {
        (true, 1) => {
            hotkey::panic_release();
            note("VIOLENT-EXIT: 父进程死在钩子活着的时候 → 已补发全部抬起");
        }
        (true, _) => note("CLEAN: 父进程正常退出(标志已归零),无需补发"),
        (false, _) => note("NO-STATE: 没有属于这个父进程的共享标志,无需补发"),
    }
    Ok(())
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn WaitForSingleObject(h: isize, ms: u32) -> u32;
    fn CloseHandle(h: isize) -> i32;
}
fn hotkey_idx_of(conf: &str) -> usize {
    tray::HOTKEY_CANDIDATES
        .iter()
        .position(|(c, _)| *c == conf)
        .unwrap_or(2) // rightctrl
}

fn dir_has_onnx(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            e.path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("onnx"))
        })
}

/// 带超时的子进程执行，防止探测或安装下载任务永久挂死。
fn run_cmd_timeout(mut cmd: std::process::Command, timeout: Duration) -> Result<std::process::Output> {
    use std::io::Read;
    use std::process::Stdio;

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stdout_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let t_err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stderr_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = t_out.join();
            let _ = t_err.join();
            anyhow::bail!("子进程执行超时（超过 {} 秒）", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    Ok(std::process::Output { status, stdout, stderr })
}

/// 首次启动向导用的环境体检：Python、sherpa-onnx/numpy、中英模型、麦克风。
fn probe_env(
    root: &Path,
    model_override: Option<&str>,
    punct_override: Option<&str>,
    py_override: Option<&str>,
) -> EnvCheck {
    let mut out = EnvCheck::default();
    let py_res = match py_override {
        Some(p) if !p.trim().is_empty() => Ok(p.trim().to_string()),
        _ => resolve_python(),
    };
    match py_res {
        Ok(py) => {
            out.python_ok = true;
            let p_path = Path::new(&py);
            let bundled = p_path
                .parent()
                .and_then(|d| d.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("runtime"));
            out.python_detail = if bundled {
                "内置 runtime\\python.exe".into()
            } else {
                py.clone()
            };

            let mut cmd = std::process::Command::new(&py);
            cmd.args([
                "-c",
                "import numpy, sherpa_onnx; print(sherpa_onnx.__version__)",
            ]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            match run_cmd_timeout(cmd, Duration::from_secs(15)) {
                Ok(o) if o.status.success() => {
                    let ver = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    out.deps_ok = true;
                    out.deps_detail = if ver.is_empty() {
                        "sherpa-onnx 与 numpy 已就绪".into()
                    } else {
                        format!("sherpa-onnx {ver} · numpy 就绪")
                    };
                }
                _ => {
                    out.deps_ok = false;
                    out.deps_detail = "缺少 sherpa-onnx 或 numpy，可点下方一键安装".into();
                    out.can_install_deps = true;
                }
            }
        }
        Err(_) => {
            out.python_ok = false;
            out.python_detail = "未找到可用的 64 位 Python 3.11+（请使用绿色便携包或安装 Python）".into();
            out.deps_ok = false;
            out.deps_detail = "需先安装 Python".into();
        }
    }

    let asr_dir = resolve_path(
        root,
        model_override.unwrap_or(&format!("models/{DEFAULT_MODEL}")),
    );
    let asr_is_default = model_override.is_none();
    let asr_files_ok = if asr_is_default {
        let has_enc = std::fs::read_dir(&asr_dir).ok().into_iter().flatten().flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.starts_with("encoder") && n.ends_with(".onnx")
        });
        let has_dec = std::fs::read_dir(&asr_dir).ok().into_iter().flatten().flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.starts_with("decoder") && n.ends_with(".onnx")
        });
        let has_join = std::fs::read_dir(&asr_dir).ok().into_iter().flatten().flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.starts_with("joiner") && n.ends_with(".onnx")
        });
        asr_dir.is_dir() && asr_dir.join("tokens.txt").is_file() && has_enc && has_dec && has_join
    } else {
        asr_dir.is_dir() && asr_dir.join("tokens.txt").is_file() && dir_has_onnx(&asr_dir)
    };
    let punct_dir = resolve_path(
        root,
        punct_override.unwrap_or(&format!("models/{DEFAULT_PUNCT}")),
    );
    let punct_ok = punct_dir.is_dir() && dir_has_onnx(&punct_dir);
    let asr_label = if asr_is_default {
        "x-asr-160ms（中英流式）".to_string()
    } else {
        asr_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("自定义 ASR 模型")
            .to_string()
    };
    out.model_ok = asr_files_ok;
    out.can_fetch_models = root.join("scripts").join("fetch_models.ps1").is_file();
    out.model_detail = if asr_files_ok && punct_ok {
        format!("{asr_label} + CT-Transformer 标点 已就绪")
    } else if asr_files_ok {
        format!("{asr_label} 已就绪（未装标点模型，不影响基本听写）")
    } else if out.can_fetch_models {
        "缺少默认中英识别模型，点下方一键自动下载（约 200 MB）".into()
    } else {
        format!("缺少默认模型目录：{}（请重新解压完整绿色包）", asr_dir.display())
    };

    match audio::list_mics() {
        Ok(mics) => {
            if let Some(m) = mics.iter().find(|m| m.is_default && m.channels > 0)
                .or_else(|| mics.iter().find(|m| m.channels > 0))
            {
                out.mic_ok = true;
                out.mic_detail = format!("当前默认设备：{}", m.name);
            } else {
                out.mic_ok = false;
                out.mic_detail = "未检测到可用麦克风，请插入后点「重新检测」".into();
            }
        }
        Err(_) => {
            out.mic_ok = false;
            out.mic_detail = "音频设备枚举失败，请检查系统麦克风权限后重试".into();
        }
    }
    out
}

/// 一键补齐缺失的 Python 依赖与本地模型（在向导后台线程调用）。
fn repair_env(
    root: &Path,
    model_override: Option<&str>,
    punct_override: Option<&str>,
    py_override: Option<&str>,
    progress: &dyn Fn(bool, &str),
) -> EnvCheck {
    let mut err_notes: Vec<String> = Vec::new();
    let mut ok_notes: Vec<String> = Vec::new();
    let cur = probe_env(root, model_override, punct_override, py_override);
    if cur.python_ok && !cur.deps_ok {
        if let Ok(py) = py_override
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .ok_or(())
            .or_else(|_| resolve_python().map_err(|_| ()))
        {
            progress(true, "正在安装 sherpa-onnx 与 numpy，请稍候…");
            let mut cmd = std::process::Command::new(&py);
            let req = root.join("requirements.txt");
            if req.is_file() {
                cmd.args(["-m", "pip", "install", "-r"]).arg(&req);
            } else {
                cmd.args(["-m", "pip", "install", "sherpa-onnx", "numpy"]);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            match run_cmd_timeout(cmd, Duration::from_secs(300)) {
                Ok(o) if o.status.success() => {
                    ok_notes.push("Python 依赖安装完成".into());
                }
                Ok(o) => {
                    let err = String::from_utf8_lossy(&o.stderr);
                    let first = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("pip 返回错误");
                    err_notes.push(format!("依赖安装失败：{first}"));
                }
                Err(e) => err_notes.push(format!("依赖安装失败：{e}")),
            }
        }
    }
    if !cur.model_ok {
        let script = root.join("scripts").join("fetch_models.ps1");
        if script.is_file() {
            progress(true, "正在下载默认中英流式与标点模型（约 200 MB）…");
            let mut cmd = std::process::Command::new("powershell");
            cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&script)
                .current_dir(root);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            match run_cmd_timeout(cmd, Duration::from_secs(600)) {
                Ok(o) if o.status.success() => {
                    ok_notes.push("默认中英模型下载完成".into());
                }
                Ok(_) => {
                    err_notes.push("模型下载失败，请检查网络连接后重试".into());
                }
                Err(e) => err_notes.push(format!("模型下载失败：{e}")),
            }
        }
    }
    let mut after = probe_env(root, model_override, punct_override, py_override);
    after.repairing = false;
    if after.core_ready() {
        after.repair_note = "✓ 缺失项已全部补齐，点右下角继续设置快捷键".into();
    } else if !err_notes.is_empty() {
        after.repair_note = err_notes.join("；");
    } else if !ok_notes.is_empty() {
        after.repair_note = ok_notes.join("；");
    }
    after
}

fn preview_current_overlay() {
    match overlay_mode() {
        4 => halo_demo(),
        5 => ring_demo(),
        2 => orb_demo(),
        _ => {}
    }
}

fn cmd_run(args: &[String], a: &Args) -> Result<()> {
    // 单实例：两个 ouuutput 同时跑会各挂一个全局钩子，说一句话屏幕上打两遍。
    // 后启动的接管：先让旧实例退出（优先托盘退出，退不掉才硬杀），再自己拿锁。
    // 这样每次重新构建后双击一次，跑的一定是最新二进制，也不会留下旧进程。
    let Some(_guard) = single::acquire_or_take_over() else {
        let msg = "旧实例退不掉（可能以管理员权限在跑）—— 请先右键托盘退出旧实例后再启动。";
        println!("[ouuutput] {msg}");
        if is_headless_interactive(args) {
            show_error_dialog("ouuutput 启动失败", msg);
        } else {
            std::thread::sleep(Duration::from_secs(6));
        }
        return Ok(());
    };

    let root = find_root();
    let py_ov = a.s("python", "--python");
    let md_ov = a.s("model_dir", "--model-dir");
    let pd_ov = a.s("punct_dir", "--punct-dir");
    let automated = flag(args, "--dry-run")
        || flag(args, "--feed")
        || flag(args, "--no-tray")
        || std::env::var_os("OUUUTPUT_SINGLE_NS").is_some()
        || std::env::var_os("OUUUTPUT_DIAG_AUTOSTART").is_some()
        || std::env::var_os("FAKE_ASR_SCRIPT").is_some();
    let force_onboard = flag(args, "--onboard");
    let skip_onboard = flag(args, "--no-onboard");
    let already_onboarded = a.b("onboarded", "--onboarded", "--not-onboarded", false);
    let mut need_onboard = force_onboard || (!skip_onboard && !automated && !already_onboarded);
    let mut onboard_start_step = 0usize;
    let mut prechecked_env: Option<EnvCheck> = None;

    if need_onboard {
        let env_now = probe_env(&root, md_ov.as_deref(), pd_ov.as_deref(), py_ov.as_deref());
        if !env_now.core_ready() {
            let hk_init = a.s("hotkey", "--hotkey").unwrap_or_else(|| "rightctrl".to_string());
            let init = OnboardInit {
                step: 0,
                preflight_only: true,
                env: env_now,
                hotkey_idx: hotkey_idx_of(&hk_init),
                overlay_mode: 4,
                halo_tint: 0,
                autostart: autostart::is_enabled(),
                version: format!("v{}", env!("CARGO_PKG_VERSION")),
            };
            let (r1, m1, p1, py1) = (root.clone(), md_ov.clone(), pd_ov.clone(), py_ov.clone());
            let (r2, m2, p2, py2) = (root.clone(), md_ov.clone(), pd_ov.clone(), py_ov.clone());
            match onboarding::run_preflight_blocking(
                init,
                move || probe_env(&r1, m1.as_deref(), p1.as_deref(), py1.as_deref()),
                move |prog| repair_env(&r2, m2.as_deref(), p2.as_deref(), py2.as_deref(), &*prog),
            ) {
                onboarding::PreflightOutcome::Abort => return Ok(()),
                onboarding::PreflightOutcome::ContinueWizard => {
                    onboard_start_step = 1;
                    prechecked_env = onboarding::latest_env();
                }
                onboarding::PreflightOutcome::Skipped => {
                    let conf_p = root.join(CONF_NAME);
                    if a.s("overlay_mode", "--overlay-mode").is_none() && !flag(args, "--no-overlay") {
                        let _ = config::save_key(&conf_p, "overlay_mode", "halo");
                    }
                    let _ = config::save_key(&conf_p, "onboarded", "true");
                    need_onboard = false;
                }
            }
        } else {
            prechecked_env = Some(env_now);
        }
    }

    let mut c = cfg(a)?;
    if c.script == root.join("tools").join("asr_sidecar.py")
        && !a.b("dry_run", "--dry-run", "--no-dry-run", false)
    {
        let path = root.join(ouuutput_core::vocabulary::FILE);
        let tray = a.b("tray", "--tray", "--no-tray", true);
        if tray || path.is_file() {
            c.personal_words = Some(path);
        }
        // 启动时上下文关闭也要能在托盘中热开启。关着时不读旧文件。
        if tray && c.hotwords_extra.is_none() {
            c.hotwords_extra = Some(a.s("ctx_hotwords", "--ctx-hotwords")
                .map(|p| resolve_path(&root, &p))
                .unwrap_or_else(|| root.join(".ctx_hotwords.txt")));
        }
    }
    // 之后托盘菜单改一次就更新一次，worker 每句读它 → 改了立刻生效。
    let verbose_ctx_init = a.b("verbose_ctx", "--verbose-ctx", "--quiet-ctx", false);
    // 前置空格:默认开(用户明确要「光标前有字就插空格」)
    let leading_space_init = a.b("leading_space", "--leading-space", "--no-leading-space", true);
    // 句尾空格:默认开(用户要「后面也自动加空格」;只补一个)
    let trailing_space_init =
        a.b("trailing_space", "--trailing-space", "--no-trailing-space", true);
    // 悬浮条默认**关**：文字已经逐字上屏，再显示一遍是重复信息（用户指出）。
    // 悬浮显示方式：配置里 `overlay` 兼容老写法（true=流光、false=关），
    // 新增 `overlay_mode = halo|ring|orb|off` 表达四态。
    let overlay_mode_init: u32 = if flag(args, "--no-overlay") {
        0
    } else {
        match a.s("overlay_mode", "--overlay-mode").as_deref() {
            // Some("bar") => 1,  // 细条已注释停用
            Some("orb") => 2,
            // Some("edge") => 3, // 边缘光已注释停用
            Some("halo") => 4,
            Some("ring") => 5,
            Some("off") => 0,
            _ => {
                if a.b("overlay", "--overlay", "--no-overlay", true) {
                    4
                } else {
                    0
                }
            }
        }
    };
    let overlay_on = overlay_mode_init != 0;
    // 当前热键的配置写法（托盘打勾用）。命令行/conf 传什么就记什么；
    // 若它是候选表里的一项，就原样匹配，否则托盘里不打勾。
    let hk_arg = a.s("hotkey", "--hotkey").unwrap_or_else(|| "rightctrl".to_string());
    let cur_hotkey_conf: &'static str = tray::HOTKEY_CANDIDATES
        .iter()
        .find(|(conf, _)| *conf == hk_arg)
        .map(|(conf, _)| *conf)
        .unwrap_or("rightctrl");
    if let Ok(mut g) = CUR_HOTKEY.lock() {
        *g = cur_hotkey_conf;
    }
    {
        use std::sync::atomic::Ordering as O;
        PUNCT_SPACE.store(c.punct_mode == "space", O::Relaxed);
        MERGE_TERMS.store(c.merge_terms, O::Relaxed);
        CTX_BIAS.store(c.ctx_bias, O::Relaxed);
        VERBOSE_CTX.store(verbose_ctx_init, O::Relaxed);
        LEADING_SPACE.store(leading_space_init, O::Relaxed);
        TRAILING_SPACE.store(trailing_space_init, O::Relaxed);
        FIX_CASE.store(c.fix_case, O::Relaxed);
        SILENCE_SEC.store(c.rule2.round() as u32, O::Relaxed);
        OVERLAY_MODE.store(overlay_mode_init, O::Relaxed);
        AUTO_LEARN.store(c.auto_learn, O::Relaxed);
        ASR_ENGINE_IDX.store(if c.asr_engine == "tinyasr" { 1 } else { 0 }, O::Relaxed);
        REWRITE_MODE_IDX.store(rewrite_mode_idx_of(&c.rewrite_mode), O::Relaxed);
        POST_REWRITE_IDX.store(post_rewrite_idx_of(&c.post_rewrite), O::Relaxed);
        // 光色从配置读；没配就白
        let tint = EdgeTint::from_conf(
            &a.s("edge_tint", "--edge-tint").unwrap_or_else(|| "white".to_string()),
        );
        ouuutput_core::overlay::set_edge_tint(tint);
        // 边缘光的带宽/亮度/速度:配置给初值,托盘现场改。越界在 set_* 里夹住。
        ouuutput_core::overlay::set_edge_spread(a.u("edge_spread", "--edge-spread", 56)? as i32);
        ouuutput_core::overlay::set_edge_peak(a.f("edge_peak", "--edge-peak", 0.42)? as f32);
        ouuutput_core::overlay::set_edge_speed(a.f("edge_speed", "--edge-speed", 1.0)? as f32);
        ouuutput_core::overlay::set_edge_fps(a.u("edge_fps", "--edge-fps", 60)? as u32);
        let h_tint = HaloTint::from_conf(&a.s("halo_tint", "--halo-tint").unwrap_or_else(|| "blue".into()));
        ouuutput_core::overlay::set_halo_tint(h_tint);
        ouuutput_core::overlay::set_halo_config(halo_cfg_of(a)?);
        ouuutput_core::overlay::set_orb_size(parse_size_preset(a.s("orb_size", "--orb-size")));
        ouuutput_core::overlay::set_ring_size(parse_size_preset(a.s("ring_size", "--ring-size")));
        ouuutput_core::overlay::set_ring_sens(parse_ring_sens(a.s("ring_sens", "--ring-sens")));
        if let Some(raw_pos) = a.s("orb_pos", "--orb-pos") {
            let parsed = raw_pos
                .split_once(',')
                .and_then(|(xs, ys)| Some((xs.trim().parse::<i32>().ok()?, ys.trim().parse::<i32>().ok()?)));
            ouuutput_core::overlay::set_orb_pos(parsed);
        }
        tray::set_flags(current_tray_flags(
            c.rule2.round() as u32,
            ASR_ENGINE_IDX.load(O::Relaxed),
            REWRITE_MODE_IDX.load(O::Relaxed),
        ));
    }
    // Live recognition/HUD is always incremental; by default the target sees
    // one final after release. Explicit --stream keeps verified live revision.
    let streaming = a.b("stream", "--stream", "--no-stream", false);
    let max_bs = a.u("max_backspace", "--max-backspace", 8)?;
    let device = a.s("device", "--device");
    let vk_name = a.s("hotkey", "--hotkey").unwrap_or_else(|| "rightctrl".to_string());
    // 热键可以是键盘键，也可以是**鼠标键**（侧键 X1/X2、中键）—— 见 hotkey::Trigger。
    let trigger = hotkey::parse_trigger(&vk_name)?;
    if let hotkey::Trigger::Key(_) = trigger {
        // 键盘键保持原样；鼠标键走另一条钩子，不需要这里校验
    }
    let toggle = a.b("toggle", "--toggle", "--hold", false);
    let lazy_mic = a.b("lazy_mic", "--lazy-mic", "--warm-mic", false);
    // 尾巴参数:实测默认值见 README「尾巴」一节(都是拿真机麦克风量出来的)
    let tail = tail_of(a)?;
    // 2026-11-01 回退:这里曾有一段"二遍模式下把尾巴收紧到 400ms、不补底噪"的改动
    // (理由:那段等待只为让流式模型吐字,而它的定稿会被二遍覆盖 = 白等)。
    // 现在整段去掉 —— 默认不开二遍之后它本来也不会生效,但**不留这种"顺手改用户手感"的代码**:
    // 尾巴参数是拿真机麦克风一句句量出来的,不是我能顺手改的。
    if tail.rms > 0.0 {
        println!(
            "[ouuutput] 尾巴: 松键后最少收 {}ms（上限 {}ms / 安静 {}ms 即收工）+ 补 {}ms 底噪（静音阈值 RMS {:.3}）",
            tail.min_ms, tail.max_ms, tail.quiet_ms, tail.pad_ms, tail.rms
        );
    }

    // 先把控制台标题改掉：默认标题是那串 exe 路径，任务栏里根本认不出是什么程序。
    // 控制台标题也带版本号 —— 用户开着黑窗口时一眼就知道跑的是哪版。
    tray::set_console_title(&format!(
        "ouuutput 输入法 v{} —— 按住{}说话",
        env!("CARGO_PKG_VERSION"),
        trigger.label()
    ));

    // 横幅按显示宽度补齐：热键名长短不一，硬编码空格会让右边框歪掉。
    const BOX_W: usize = 73;
    let rule = "─".repeat(BOX_W);
    println!("┌{rule}┐");
    println!("│{}│", pad_display("  ouuutput 输入法 · 本地优先", BOX_W));
    println!(
        "│{}│",
        pad_display(&format!("  按住【{}】说话，松开即上屏", trigger.label()), BOX_W)
    );
    println!("│{}│", pad_display("  光标放进要打字的窗口再说话", BOX_W));
    println!("└{rule}┘");

    c.describe();

    let overlay = if overlay_on {
        let ov = Overlay::start();
        match &ov {
            Some(o) => {
                o.show_bar("正在加载模型…");
                println!(
                    "[ouuutput] 悬浮显示: {}",
                    match overlay_mode_init {
                        2 => "悬浮声波",
                        // 3 => "屏幕边缘光",
                        4 => "流光光晕",
                        5 => "纯白流体圆环",
                        _ => "已开启",
                    }
                );
            }
            None => eprintln!("[ouuutput] 悬浮窗起不来（不影响语音输入）"),
        }
        ov
    } else {
        None
    };

    ov_put(overlay.clone());
    let side = c.spawn(streaming)?;
    println!("[ouuutput] ASR 就绪: {} ({})", side.model, side.decoding);
    if let Some(ov) = &overlay {
        ov.show("就绪 · 按住热键说话", "");
        ov.hide_after(1500);
    }

    // 托盘图标：双击之后只留一个黑窗口太容易让人以为「没启动」。
    // 有了托盘，用户随时看得见它在不在跑，也能右键退出。
    // 菜单第一行带**版本号** —— 用户要看得出自己跑的是哪一版，不然改了也不知道生效没。
    let tray_on = a.b("tray", "--tray", "--no-tray", true);
    let tray_title = format!(
        "ouuutput 输入法 v{} · 按住{}说话",
        env!("CARGO_PKG_VERSION"),
        trigger.label()
    );
    tray::set_title(&tray_title);
    let tray = if tray_on {
        Tray::start(&tray_title)
    } else {
        None
    };
    match &tray {
        Some(t) => {
            println!("[ouuutput] 托盘图标: 开（右键菜单可退出，也能直接开关键盘：标点/英文/偏置）");
            t.balloon(
                &format!("ouuutput 输入法 v{} 已就绪", env!("CARGO_PKG_VERSION")),
                &format!(
                    "按住【{}】说话，松开上屏。右键托盘图标可以退出或改开关。",
                    trigger.label()
                ),
            );
        }
        None => {
            if tray_on {
                eprintln!("[ouuutput] 托盘图标没起来（不影响录音，可用 --no-tray 关掉这条提示）");
            }
        }
    }

    // 测试用：喂到第几秒音频自动松键（配合 --feed 做吞字回归）
    let feed_release = a.f("feed_release_at", "--feed-release-at", 0.0)?;
    let feed_release = if feed_release > 0.0 { Some(feed_release) } else { None };

    let feed = match a.s("feed", "--feed") {
        Some(p) => {
            let path = resolve_path(&find_root(), &p);
            let spath = path.display().to_string();
            let data = wav::read_as_pcm16_mono_16k(&spath)
                .with_context(|| format!("读取 --feed WAV 失败: {spath}"))?;
            println!("[ouuutput] feed 模式：{} ({:.2}s)", path.display(), data.len() as f64 / audio::TARGET_RATE as f64);
            Some(data)
        }
        None => None,
    };

    let log = if a.b("log", "--log", "--no-log", true) {
        let dir = resolve_path(
            &find_root(),
            &a.s("log_dir", "--log-dir").unwrap_or_else(|| "logs".to_string()),
        );
        let l = Logger::open(&dir);
        match &l {
            Some(x) => println!("[ouuutput] 会话日志: {}", x.path()),
            None => eprintln!("[ouuutput] 会话日志建不了（不影响使用）"),
        }
        l
    } else {
        None
    };
    if let Some(l) = &log {
        l.line(&format!(
            "=== ouuutput {} 启动 | 模型 {} | 节流 {}ms | 尾巴 {}/{}/{}ms+补{} rms={} | rule1={} rule2={} rule3={} ===",
            env!("CARGO_PKG_VERSION"),
            c.model_dir.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default(),
            c.throttle_ms,
            tail.min_ms, tail.max_ms, tail.quiet_ms, tail.pad_ms, tail.rms,
            c.rule1, c.rule2, c.rule3
        ));
    }

    // 日志文件路径:托盘「显示日志」要用。
    // 必须在 log 被 move 进 RunOpts **之前**取。
    let log_path: Option<std::path::PathBuf> =
        log.as_ref().map(|l| std::path::PathBuf::from(l.path()));

    // worker → 主线程的提示通道(现在是「sidecar 死了 / 重启了」)。
    // worker 手里没有 `Tray` 句柄,弹气泡只能借主线程那次 tick。
    let (notify_tx, notify_rx) = mpsc::channel::<String>();

    let rw_local_mdl = c.rewrite_local_model.clone();
    let rw_local_srv = c.rewrite_local_server.clone();
    let rw_cloud_ready = !c.rewrite_cloud_url.trim().is_empty() && !c.rewrite_cloud_model.trim().is_empty();

    let opts = RunOpts {
        feed,
        log,
        streaming,
        max_backspace: max_bs,
        device,
        toggle,
        lazy_mic,
        overlay,
        tail,
        feed_release,
        ctx_hotwords: c.hotwords_extra.clone(),
        ime_wmchar: c.ime_wmchar.clone(),
        feed_restart: a.b("feed_restart", "--feed-restart", "--no-feed-restart", false),
        dry: a.b("dry_run", "--dry-run", "--no-dry-run", false),
        focus_guard: c.focus_guard,
        conf_path: Some(find_root().join(CONF_NAME)),
        notify: Some(notify_tx),
        // 注意:必须放在最后 —— 上面几项都在读 `c` 的字段(结构体字面量按书写顺序求值,
        // 这里 move 了就不能再借了)。
        cfg: c,
    };
    // 托盘开关要送到 worker 手里的 sidecar（side 被 worker 独占，主线程够不着）。
    // 主线程点菜单 → 这条 channel → worker 每拍取走并 send_set 给 sidecar。
    let (side_ctl_tx, side_ctl_rx) = mpsc::channel::<String>();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if let Err(e) = worker(rx, side, opts, side_ctl_rx) {
            eprintln!("[ouuutput] worker 退出: {e}");
        }
    });

    Tray::note_main_thread();
    // 【诊断/回归专用】`OUUUTPUT_DIAG_AUTOSTART=<ms>`:无人值守地反复"按下热键 → 松开",
    // 让整条按句链路自己跑起来。配合 `run --feed <wav> --feed-restart --dry-run`,
    // 就能在一个进程里复现 N 句话的完整路径(采集/侧车/上屏/悬浮层/日志),
    // 不需要麦克风、也不需要真的往谁窗口里打字 —— 这是定位
    // 「每说一句留一块 32 MB」那类泄漏时唯一可复现的口径(见 CHANGELOG 2026-10-30)。
    // 默认关闭:不设这个环境变量时这段完全不生效。
    if let Some(ms) = std::env::var("OUUUTPUT_DIAG_AUTOSTART")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms >= 500)
    {
        let press_tx = tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            loop {
                let _ = press_tx.send(hotkey::HookEvent::Down{epoch:hotkey::user_epoch()});
                std::thread::sleep(Duration::from_millis(ms));
                let _ = press_tx.send(hotkey::HookEvent::Up);
                std::thread::sleep(Duration::from_millis(1500));
            }
        });
        println!("[ouuutput] 【诊断】自动热键已开启:按住 {ms}ms / 间隔 1500ms");
    }
    hotkey::install(trigger, tx)?;
    spawn_key_guard();
    println!(
        "[ouuutput] ✅ 就绪。{} [{}] {}。",
        if toggle { "按一下" } else { "按住" },
        trigger.label(),
        if toggle { "开始/结束录音" } else { "说话，松开上屏" }
    );
    if tray.is_some() {
        println!("[ouuutput] 退出方式：右键托盘图标 → 退出 ouuutput 输入法");
    } else {
        println!("[ouuutput] 退出方式：在这个窗口按 Ctrl+C");
    }

    // 托盘起来了就把控制台收起来，省得一直占着屏幕；右键退出时会自动还原。
    let hide_console = a.b("hide_console", "--hide-console", "--show-console", false);
    if hide_console && tray.is_some() {
        std::thread::sleep(Duration::from_millis(if need_onboard { 250 } else { 900 }));
        tray::set_console_visible(false);
    }

    // 首次使用或显式 --onboard：拉起原生新手引导向导（默认选中流光光晕）。
    let make_onboard_init = |step: usize, env: EnvCheck| -> OnboardInit {
        let cur_hk = CUR_HOTKEY.lock().map(|g| *g).unwrap_or("rightctrl");
        OnboardInit {
            step,
            preflight_only: false,
            env,
            hotkey_idx: hotkey_idx_of(cur_hk),
            overlay_mode: overlay_mode() as usize,
            halo_tint: halo_tint_code_of(),
            autostart: autostart::is_enabled(),
            version: format!("v{}", env!("CARGO_PKG_VERSION")),
        }
    };
    if need_onboard {
        let async_probe = prechecked_env.is_none();
        let env_ready = prechecked_env.unwrap_or_default();
        onboarding::open(make_onboard_init(onboard_start_step, env_ready));
        if async_probe {
            let (r, m, p, py) = (root.clone(), md_ov.clone(), pd_ov.clone(), py_ov.clone());
            std::thread::spawn(move || {
                onboarding::set_env_check(probe_env(&r, m.as_deref(), p.as_deref(), py.as_deref()));
            });
        }
    }

    // 托盘菜单点出来的开关：主线程每拍收一次 —— 落盘（下次启动仍生效）+ 推给托盘画勾 +
    // 通知 sidecar 立刻改用新策略（不用重开程序）。
    let conf_path = root.join(CONF_NAME);
    let conf_path_drag = conf_path.clone();
    let conf_path_ob = conf_path.clone();
    let root_ob = root.clone();
    let (md_ob, pd_ob, py_ob) = (md_ov.clone(), pd_ov.clone(), py_ov.clone());
    let root_tg = root.clone();
    let (md_tg, pd_tg, py_tg) = (md_ov.clone(), pd_ov.clone(), py_ov.clone());
    let side_tx = side_ctl_tx;
    // 返回值里的 `human` 是归自己所有的 String（避免泄漏动态串）。
    let settings_tray = tray.clone();
    let apply_toggle = move |t: tray::TrayToggle| {
        use std::sync::atomic::Ordering as O;
        let (key, val, human): (&'static str, &'static str, String) = match t {
            tray::TrayToggle::PunctToSpace => {
                let v = !PUNCT_SPACE.load(O::Relaxed);
                PUNCT_SPACE.store(v, O::Relaxed);
                ("punct_mode", if v { "space" } else { "keep" },
                 if v { "标点转空格:开(问号保留)" } else { "标点策略:原样" }.to_string())
            }
            tray::TrayToggle::MergeTerms => {
                let v = !MERGE_TERMS.load(O::Relaxed);
                MERGE_TERMS.store(v, O::Relaxed);
                ("merge_terms", if v { "true" } else { "false" },
                 if v { "英文连写(R E A → REA):开" } else { "英文连写:关" }.to_string())
            }
            tray::TrayToggle::CtxBias => {
                let v = !CTX_BIAS.load(O::Relaxed);
                CTX_BIAS.store(v, O::Relaxed);
                ("ctx_bias", if v { "true" } else { "false" },
                 if v { "上下文偏置:开" } else { "上下文偏置:关" }.to_string())
            }
            tray::TrayToggle::CtxVerbose => {
                let v = !VERBOSE_CTX.load(O::Relaxed);
                VERBOSE_CTX.store(v, O::Relaxed);
                ("verbose_ctx", if v { "true" } else { "false" },
                 if v { "偏置提示:开" } else { "偏置提示:关" }.to_string())
            }
            tray::TrayToggle::SetSilence(sec) => {
                SILENCE_SEC.store(sec, O::Relaxed);
                // 静音断句门槛是 sidecar 的 live 值，这里只负责把新值送过去（下面的 side_tx）。
                // 0 = 不断句（只认松手）。
                let human: &'static str = match sec {
                    5 => "断句门槛：5 秒",
                    10 => "断句门槛：10 秒",
                    15 => "断句门槛：15 秒",
                    30 => "断句门槛：30 秒",
                    _ => "断句门槛：不断句（只认松手）",
                };
                println!("[ouuutput] 托盘开关 → {human}");
                // 单独发（不走下面统一的 key/val 落盘路径，因为它要存成 rule2）
                let _ = side_tx.send(format!("silence_sec:{sec}"));
                // 落盘到 rule2，下次启动仍生效
                if let Err(e) = config::save_key(&conf_path, "rule2", &sec.to_string()) {
                    eprintln!("[ouuutput] rule2 写回失败（本次仍生效）: {e}");
                }
                tray::set_flags(current_tray_flags(
                    sec,
                    ASR_ENGINE_IDX.load(O::Relaxed),
                    REWRITE_MODE_IDX.load(O::Relaxed),
                ));
                return;
            }
            tray::TrayToggle::FixCase => {
                let v = !FIX_CASE.load(O::Relaxed);
                FIX_CASE.store(v, O::Relaxed);
                ("fix_case", if v { "true" } else { "false" },
                 if v { "英文默认小写:开" } else { "英文默认小写:关" }.to_string())
            }
            tray::TrayToggle::SetOverlayMode(m) => {
                let m = m as u32;
                OVERLAY_MODE.store(m, O::Relaxed);
                // 需要窗口时**现在**建起来 —— 窗口原本只在启动时按模式创建，
                // 运行时只改原子量等于什么都没发生，用户点了开关却看不到东西。
                if m != 0 {
                    if ov_get().is_none() {
                        match Overlay::ensure() {
                            Some(o) => {
                                ov_put(Some(o));
                                println!("[ouuutput] 悬浮窗已启动");
                            }
                            None => eprintln!("[ouuutput] 悬浮窗起不来（不影响语音输入）"),
                        }
                    }
                    // 立刻给一个可见的回执，让用户知道点的这一下生效了
                    if ov_get().is_some() {
                        if m == 2 {
                            orb_demo();
                        } else if m == 5 {
                            ring_demo();
                        } else if m == 4 {
                            halo_demo();
                        }
                        // 细条(1)与边缘光(3)已按需求停用
                    }
                } else if let Some(o) = ov_get() {
                    o.hide();
                }
                let human = match m {
                    // 1 => "悬浮显示:细条".to_string(),
                    2 => "悬浮显示:悬浮声波".to_string(),
                    // 3 => "悬浮显示:屏幕边缘光".to_string(),
                    4 => "悬浮显示:流光光晕".to_string(),
                    5 => "悬浮显示:纯白流体圆环".to_string(),
                    _ => "悬浮显示:不显示".to_string(),
                };
                ("overlay_mode",
                 match m { 2 => "orb", 4 => "halo", 5 => "ring", _ => "off" },
                 human)
            }
            tray::TrayToggle::LeadingSpace => {
                let v = !LEADING_SPACE.load(O::Relaxed);
                LEADING_SPACE.store(v, O::Relaxed);
                ("leading_space", if v { "true" } else { "false" },
                 if v { "前面自动加空格:开" } else { "前面自动加空格:关" }.to_string())
            }
            tray::TrayToggle::TrailingSpace => {
                let v = !TRAILING_SPACE.load(O::Relaxed);
                TRAILING_SPACE.store(v, O::Relaxed);
                ("trailing_space", if v { "true" } else { "false" },
                 if v { "后面自动加空格:开(只补一个)" } else { "后面自动加空格:关" }.to_string())
            }
            tray::TrayToggle::PersonalWords => {
                WORDS_REQUEST.store(true, std::sync::atomic::Ordering::SeqCst);
                return;
            }
            tray::TrayToggle::CopyRecovered => {
                COPY_REQUEST.store(true,std::sync::atomic::Ordering::SeqCst);
                return;
            }
            tray::TrayToggle::UndoLast => {
                // 只是置位:真正的退格在 worker 里做(它才持有写入器与上一句的记账)
                UNDO_REQUEST.store(true, std::sync::atomic::Ordering::SeqCst);
                println!("[ouuutput] 托盘 → 收回上一句(交给 worker 执行)");
                // 动作型:与"释放卡住的键"同款 —— 不写配置、不进开关表,直接返回
                return;
            }
            tray::TrayToggle::RevertRewrite => {
                REVERT_REWRITE_REQUEST.store(true, std::sync::atomic::Ordering::SeqCst);
                println!("[ouuutput] 托盘 → 还原上一句 AI 改写(交给 worker 执行)");
                return;
            }
            tray::TrayToggle::AutoLearn => {
                let v = !AUTO_LEARN.load(O::Relaxed);
                AUTO_LEARN.store(v, O::Relaxed);
                ("auto_learn", if v { "true" } else { "false" },
                 if v { "自动学习纠错词:开" } else { "自动学习纠错词:关" }.to_string())
            }
            tray::TrayToggle::SetPostRewrite(i) => {
                let Some(&conf) = tray::POST_REWRITE_CONF.get(i) else { return; };
                POST_REWRITE_IDX.store(i, O::Relaxed);
                let _ = side_tx.send(format!("post_rewrite:{conf}"));
                let name = tray::POST_REWRITE_NAMES[i];
                if let Err(e) = config::save_key(&conf_path, "post_rewrite", conf) {
                    eprintln!("[ouuutput] post_rewrite 写回失败（本次仍生效）: {e}");
                } else {
                    println!("[ouuutput] 托盘切换贴后改写 → {name}（已写入 ouuutput.conf）");
                }
                tray::set_flags(current_tray_flags(
                    SILENCE_SEC.load(O::Relaxed),
                    ASR_ENGINE_IDX.load(O::Relaxed),
                    REWRITE_MODE_IDX.load(O::Relaxed),
                ));
                return;
            }
            tray::TrayToggle::ReleaseKeys => {
                // 键盘失灵时的自救：把可能卡在「按下」的修饰键全部补 keyup。
                //
                // 什么时候会卡：钩子吃掉了 keydown，而 keyup 没能送达
                // （进程被强杀 / 崩溃 / 拔电源）。系统就认为那个键一直按着。
                hotkey::panic_release();
                println!("[ouuutput] 托盘 → 已释放所有修饰键");
                return;
            }
            tray::TrayToggle::ShowConsole => {
                // 控制台已经 FreeConsole 释放了（Windows Terminal 承载下 ShowWindow
                // 藏不掉窗口，只能真正分离），不可恢复。
                // 这一项改成**打开日志文件** —— 用户点它本来就是为了看日志/报错。
                match log_path.clone() {
                    Some(p) if p.exists() => {
                        // 走 ShellExecuteW,不经任何 shell(见 open_with_shell 的注释:
                        // 原来的 `cmd /c start "" <path>` 会被路径里的 `&` 注入,报告 §4.1)
                        open_with_shell(&p);
                    }
                    _ => {
                        eprintln!("[ouuutput] 托盘 → 找不到日志文件");
                    }
                }
                return;
            }
            tray::TrayToggle::AutoStart => {
                let on = !autostart::is_enabled();
                let exe = std::env::current_exe().unwrap_or_default();
                let r = if on { autostart::enable(&exe) } else { autostart::disable() };
                match r {
                    Ok(()) => println!(
                        "[ouuutput] 托盘 → 开机自启：{}",
                        if on { "开" } else { "关" }
                    ),
                    Err(e) => eprintln!("[ouuutput] 开机自启设置失败: {e}"),
                }
                // 自启是注册表状态，不落 ouuutput.conf；重推一次勾选即可
                tray::set_flags(current_tray_flags(
                    SILENCE_SEC.load(O::Relaxed),
                    ASR_ENGINE_IDX.load(O::Relaxed),
                    REWRITE_MODE_IDX.load(O::Relaxed),
                ));
                onboarding::sync_external(
                    hotkey_idx_of(CUR_HOTKEY.lock().map(|g| *g).unwrap_or("rightctrl")),
                    overlay_mode() as usize,
                    halo_tint_code_of(),
                    autostart::is_enabled(),
                );
                return;
            }
            tray::TrayToggle::OpenOnboard => {
                // 低级键盘/鼠标钩子所在线程绝不阻塞同步探测，先瞬时弹出向导再后台异步体检。
                onboarding::open(make_onboard_init(0, EnvCheck::default()));
                let (r, m, p, py) = (root_tg.clone(), md_tg.clone(), pd_tg.clone(), py_tg.clone());
                std::thread::spawn(move || {
                    onboarding::set_env_check(probe_env(&r, m.as_deref(), p.as_deref(), py.as_deref()));
                });
                return;
            }
            tray::TrayToggle::SetEdgeTint(i) => {
                let tints = [
                    EdgeTint::White,
                    EdgeTint::Rainbow,
                    EdgeTint::Amber,
                    EdgeTint::Cyan,
                    EdgeTint::Aurora,
                ];
                let Some(t) = tints.get(i).copied() else {
                    return;
                };
                ouuutput_core::overlay::set_edge_tint(t);
                edge_demo();
                println!("[ouuutput] 边缘光颜色 → {}", t.label());
                ("edge_tint", t.as_conf(),
                 format!("边缘光颜色:{}", t.label()))
            }
            tray::TrayToggle::SetHaloTint(i) => {
                let tints = [
                    HaloTint::Blue,
                    HaloTint::Cyan,
                    HaloTint::Violet,
                    HaloTint::Siri,
                    HaloTint::Rainbow,
                    HaloTint::Cyberpunk,
                    HaloTint::Emerald,
                    HaloTint::Sunset,
                ];
                let Some(t) = tints.get(i).copied() else { return; };
                ouuutput_core::overlay::set_halo_tint(t);
                if overlay_mode() == 2 {
                    orb_demo();
                    println!("[ouuutput] 悬浮声波配色 → {}", t.label());
                    ("halo_tint", t.as_conf(), format!("悬浮声波配色:{}", t.label()))
                } else {
                    halo_demo();
                    println!("[ouuutput] 流光光晕配色 → {}", t.label());
                    ("halo_tint", t.as_conf(), format!("流光光晕配色:{}", t.label()))
                }
            }
            tray::TrayToggle::ResetOrbPos => {
                ouuutput_core::overlay::reset_orb_pos();
                let _ = ouuutput_core::overlay::take_orb_pos_dirty();
                if overlay_mode() == 5 {
                    ring_demo();
                    println!("[ouuutput] 纯白流体圆环已归位至任务栏上方居中");
                    ("orb_pos", "auto", "纯白流体圆环位置:归位".to_string())
                } else {
                    orb_demo();
                    println!("[ouuutput] 悬浮声波已归位至任务栏上方居中");
                    ("orb_pos", "auto", "悬浮声波位置:归位".to_string())
                }
            }
            tray::TrayToggle::SetOrbSize(i) => {
                let sz = ouuutput_core::overlay::IndicatorSize::from_idx(i);
                let idx = sz.idx();
                ouuutput_core::overlay::set_orb_size(sz);
                orb_demo();
                println!("[ouuutput] 悬浮声波大小 → {}", tray::INDICATOR_SIZE_NAMES[idx]);
                ("orb_size", tray::INDICATOR_SIZE_CONF[idx], format!("悬浮声波大小:{}", tray::INDICATOR_SIZE_NAMES[idx]))
            }
            tray::TrayToggle::SetRingSize(i) => {
                let sz = ouuutput_core::overlay::IndicatorSize::from_idx(i);
                let idx = sz.idx();
                ouuutput_core::overlay::set_ring_size(sz);
                ring_demo();
                println!("[ouuutput] 纯白流体圆环大小 → {}", tray::INDICATOR_SIZE_NAMES[idx]);
                ("ring_size", tray::INDICATOR_SIZE_CONF[idx], format!("纯白流体圆环大小:{}", tray::INDICATOR_SIZE_NAMES[idx]))
            }
            tray::TrayToggle::SetRingSens(i) => {
                let sens = ouuutput_core::overlay::RingSens::from_idx(i);
                let idx = sens.idx();
                ouuutput_core::overlay::set_ring_sens(sens);
                ring_demo();
                println!("[ouuutput] 纯白流体圆环灵敏度 → {}", tray::RING_SENS_NAMES[idx]);
                ("ring_sens", tray::RING_SENS_CONF[idx], format!("纯白流体圆环灵敏度:{}", tray::RING_SENS_NAMES[idx]))
            }
            tray::TrayToggle::SetHaloSpread(i) => {
                let Some(&(blur, peak, valley)) = tray::HALO_SPREAD_CHOICES.get(i) else {
                    return;
                };
                let mut cfg = ouuutput_core::overlay::halo_config();
                cfg.blur_radius = blur;
                cfg.peak_thickness = peak;
                cfg.valley_thickness = valley;
                ouuutput_core::overlay::set_halo_config(cfg);
                halo_demo();
                for (k, v) in [
                    ("halo_blur", tray::HALO_BLUR_CONF[i]),
                    ("halo_peak", tray::HALO_PEAK_CONF[i]),
                    ("halo_valley", tray::HALO_VALLEY_CONF[i]),
                ] {
                    if let Err(e) = config::save_key(&conf_path, k, v) {
                        eprintln!("[ouuutput] 写入 {k} 失败（本次仍生效）: {e}");
                    }
                }
                println!("[ouuutput] 流光范围 → {} (模糊 {blur}px / 波峰 {peak}px / 波谷 {valley}px)", tray::HALO_SPREAD_SHORT[i]);
                tray::set_flags(current_tray_flags(
                    SILENCE_SEC.load(O::Relaxed),
                    ASR_ENGINE_IDX.load(O::Relaxed),
                    REWRITE_MODE_IDX.load(O::Relaxed),
                ));
                return;
            }
            tray::TrayToggle::SetHaloSpeed(i) => {
                let Some(&v) = tray::HALO_SPEED_CHOICES.get(i) else { return; };
                let mut cfg = ouuutput_core::overlay::halo_config();
                cfg.flow_speed = v;
                ouuutput_core::overlay::set_halo_config(cfg);
                halo_demo();
                println!("[ouuutput] 流光流速 → {} ({v:.2}×)", tray::HALO_SPEED_NAMES[i]);
                ("halo_speed", tray::HALO_SPEED_CONF[i], format!("流光流速:{:.2}×", v))
            }
            tray::TrayToggle::SetHaloOpacity(i) => {
                let Some(&v) = tray::HALO_OPACITY_CHOICES.get(i) else { return; };
                let mut cfg = ouuutput_core::overlay::halo_config();
                cfg.opacity = v;
                ouuutput_core::overlay::set_halo_config(cfg);
                halo_demo();
                println!("[ouuutput] 流光浓淡 → {} ({v:.2})", tray::HALO_OPACITY_NAMES[i]);
                ("halo_opacity", tray::HALO_OPACITY_CONF[i], format!("流光浓淡:{:.2}", v))
            }
            tray::TrayToggle::SetEdgeSpread(i) => {
                let Some(px) = tray::EDGE_SPREAD_CHOICES.get(i).copied() else {
                    return;
                };
                ouuutput_core::overlay::set_edge_spread(px);
                edge_demo();
                println!("[ouuutput] 边缘光带宽 → {px}px");
                ("edge_spread", tray::EDGE_SPREAD_CONF[i], format!("边缘光带宽:{px}px"))
            }
            tray::TrayToggle::SetEdgeFps(i) => {
                let Some(v) = tray::EDGE_FPS_CHOICES.get(i).copied() else {
                    return;
                };
                ouuutput_core::overlay::set_edge_fps(v);
                if overlay_mode() == 4 {
                    halo_demo();
                } else {
                    edge_demo();
                }
                println!("[ouuutput] 边缘光帧率 → {v}fps");
                ("edge_fps", tray::EDGE_FPS_CONF[i], format!("边缘光帧率:{v}fps"))
            }
            tray::TrayToggle::SetEdgePeak(i) => {
                let Some(v) = tray::EDGE_PEAK_CHOICES.get(i).copied() else {
                    return;
                };
                ouuutput_core::overlay::set_edge_peak(v);
                edge_demo();
                println!("[ouuutput] 边缘光亮度 → {v:.2}");
                ("edge_peak", tray::EDGE_PEAK_CONF[i], format!("边缘光亮度:{v:.2}"))
            }
            tray::TrayToggle::SetEdgeSpeed(i) => {
                let Some(v) = tray::EDGE_SPEED_CHOICES.get(i).copied() else {
                    return;
                };
                ouuutput_core::overlay::set_edge_speed(v);
                edge_demo();
                println!("[ouuutput] 边缘光速度 → {v:.1}×");
                ("edge_speed", tray::EDGE_SPEED_CONF[i], format!("边缘光速度:{v:.1}×"))
            }
            tray::TrayToggle::SetAsrEngine(i) => {
                let Some(&conf) = tray::ASR_ENGINE_CONF.get(i) else { return; };
                if conf == "tinyasr" {
                    let dll = root_tg.join("tools").join("tinyasr.dll");
                    let dir = root_tg.join("models").join("tinyasr-zh");
                    if !tinyasr_ready(&dll, &dir) {
                        eprintln!("[ouuutput] 缺少 TinyASR 文件，无法切换");
                        if let Some(t) = settings_tray.as_ref() {
                            t.balloon("缺少 TinyASR 文件", "请确认 tools\\tinyasr.dll 与 models\\tinyasr-zh\\ 存在");
                        }
                        tray::set_flags(current_tray_flags(
                            SILENCE_SEC.load(O::Relaxed),
                            ASR_ENGINE_IDX.load(O::Relaxed),
                            REWRITE_MODE_IDX.load(O::Relaxed),
                        ));
                        return;
                    }
                }
                let name = tray::ASR_ENGINE_NAMES[i];
                println!("[ouuutput] 正在后台切换识别模型 → {name}（成功后写入 ouuutput.conf）");
                let _ = side_tx.send(format!("asr_engine:{conf}"));
                return;
            }
            tray::TrayToggle::SetRewriteMode(i) => {
                let Some(&conf) = tray::REWRITE_MODE_CONF.get(i) else { return; };
                if conf == "local" && !rewrite_local_ready(&rw_local_mdl, &rw_local_srv) {
                    eprintln!(
                        "[ouuutput] 缺少本地纠错模型或 llama-server（{}），无法切换本地纠错",
                        rw_local_mdl.display()
                    );
                    if let Some(t) = settings_tray.as_ref() {
                        t.balloon(
                            "缺少本地纠错模型",
                            "请确认 models\\rewrite\\chinese-text-correction-1.5b.Q4_K_M.gguf 与 llama-server.exe 存在",
                        );
                    }
                    tray::set_flags(current_tray_flags(
                        SILENCE_SEC.load(O::Relaxed),
                        ASR_ENGINE_IDX.load(O::Relaxed),
                        REWRITE_MODE_IDX.load(O::Relaxed),
                    ));
                    return;
                }
                if conf == "cloud" && !rw_cloud_ready {
                    eprintln!("[ouuutput] 未配置 rewrite_cloud_url / rewrite_cloud_model，无法切换云端纠错");
                    if let Some(t) = settings_tray.as_ref() {
                        t.balloon(
                            "云端纠错未配置",
                            "请在 ouuutput.conf 配置 rewrite_cloud_url 与 rewrite_cloud_model",
                        );
                    }
                    tray::set_flags(current_tray_flags(
                        SILENCE_SEC.load(O::Relaxed),
                        ASR_ENGINE_IDX.load(O::Relaxed),
                        REWRITE_MODE_IDX.load(O::Relaxed),
                    ));
                    return;
                }
                REWRITE_MODE_IDX.store(i, O::Relaxed);
                let _ = side_tx.send(format!("rewrite_mode:{conf}"));
                let name = tray::REWRITE_MODE_NAMES[i];
                if let Err(e) = config::save_key(&conf_path, "rewrite_mode", conf) {
                    eprintln!("[ouuutput] rewrite_mode 写回失败（本次仍生效）: {e}");
                } else {
                    println!("[ouuutput] 托盘切换语义纠错 → {name}（已写入 ouuutput.conf）");
                }
                tray::set_flags(current_tray_flags(
                    SILENCE_SEC.load(O::Relaxed),
                    ASR_ENGINE_IDX.load(O::Relaxed),
                    i,
                ));
                return;
            }
            tray::TrayToggle::SetHotkey(i) => {
                let Some((conf, _)) = tray::HOTKEY_CANDIDATES.get(i) else {
                    return;
                };
                // 立刻换键（原子量，不用重装钩子、不用重启）+ 重画托盘标题
                match hotkey::parse_trigger(conf) {
                    Ok(t) => {
                        hotkey::set_trigger(t);
                        let new_title = format!(
                            "ouuutput 输入法 v{} · 按住{}说话",
                            env!("CARGO_PKG_VERSION"),
                            t.label()
                        );
                        tray::set_title(&new_title);
                        tray::set_console_title(&format!(
                            "ouuutput 输入法 v{} —— 按住{}说话",
                            env!("CARGO_PKG_VERSION"),
                            t.label()
                        ));
                        // 记下当前热键写法给托盘打勾用（候选表里是 &'static str，直接存）
                        if let Ok(mut g) = CUR_HOTKEY.lock() {
                            *g = conf;
                        }
                        println!("[ouuutput] 托盘换热键 → {}(已写入 ouuutput.conf,立刻生效)", t.label());
                        ("hotkey", *conf, String::new())
                    }
                    Err(e) => {
                        eprintln!("[ouuutput] 热键切换失败: {e}");
                        return;
                    }
                }
            }
        };
        // 落盘：失败不致命（本次仍生效，只是下次启动回到文件里的值）
        if let Err(e) = config::save_key(&conf_path, key, val) {
            eprintln!("[ouuutput] 开关写回 ouuutput.conf 失败（本次仍生效）: {e}");
            if let Some(t) = settings_tray.as_ref() {
                t.balloon("设置未保存", "本次已生效，但配置文件不可写或不是 UTF-8。请检查后重试。");
            }
        } else if !human.is_empty() {
            println!("[ouuutput] 托盘开关 → {human}（已写入 ouuutput.conf）");
        }
        // 通知 sidecar 立刻改用新策略
        let _ = side_tx.send(key.to_string());
        // 推当前状态给托盘，让菜单里的勾跟上
        tray::set_flags(current_tray_flags(
            SILENCE_SEC.load(O::Relaxed),
            ASR_ENGINE_IDX.load(O::Relaxed),
            REWRITE_MODE_IDX.load(O::Relaxed),
        ));
        onboarding::sync_external(
            hotkey_idx_of(CUR_HOTKEY.lock().map(|g| *g).unwrap_or("rightctrl")),
            overlay_mode() as usize,
            halo_tint_code_of(),
            autostart::is_enabled(),
        );
    };

    // 50ms 的超时只是"多久检查一次托盘开关",**不是**鼠标事件的等待时间 ——
    // 见 run_message_loop_with_tick 的注释(用 sleep 等消息会让鼠标卡成幻灯片)。
    hotkey::run_message_loop_with_tick(50, || {
        while let Some(t) = tray::take_toggle() {
            apply_toggle(t);
        }
        while let Some(ev) = onboarding::take_event() {
            match ev {
                OnboardEvent::SelectHotkey(i) => apply_toggle(tray::TrayToggle::SetHotkey(i)),
                OnboardEvent::SelectOverlayMode(m) => {
                    apply_toggle(tray::TrayToggle::SetOverlayMode(m));
                }
                OnboardEvent::SelectHaloTint(i) => apply_toggle(tray::TrayToggle::SetHaloTint(i)),
                OnboardEvent::PreviewOverlay => preview_current_overlay(),
                OnboardEvent::SetAutostart(want) => {
                    if autostart::is_enabled() != want {
                        apply_toggle(tray::TrayToggle::AutoStart);
                    }
                }
                OnboardEvent::RecheckEnv => {
                    let (r, m, p, py) = (root_ob.clone(), md_ob.clone(), pd_ob.clone(), py_ob.clone());
                    std::thread::spawn(move || {
                        onboarding::set_env_check(probe_env(&r, m.as_deref(), p.as_deref(), py.as_deref()));
                    });
                }
                OnboardEvent::RepairEnv => {
                    let (r, m, p, py) = (root_ob.clone(), md_ob.clone(), pd_ob.clone(), py_ob.clone());
                    std::thread::spawn(move || {
                        let rep = repair_env(&r, m.as_deref(), p.as_deref(), py.as_deref(), &|running, msg| {
                            onboarding::set_repair_status(running, msg);
                        });
                        onboarding::set_env_check(rep);
                    });
                }
                OnboardEvent::Finish { mark_onboarded } => {
                    if mark_onboarded {
                        let mode_str = match overlay_mode() {
                            0 => "off",
                            2 => "orb",
                            5 => "ring",
                            _ => "halo",
                        };
                        let _ = config::save_key(&conf_path_ob, "overlay_mode", mode_str);
                        let _ = config::save_key(&conf_path_ob, "onboarded", "true");
                        if let Some(t) = &tray {
                            let cur_hk = CUR_HOTKEY.lock().map(|g| *g).unwrap_or("rightctrl");
                            t.balloon(
                                "ouuutput 配置完成",
                                &format!(
                                    "按住【{}】即可在任意窗口说话上屏，右键托盘图标可随时调整设置。",
                                    hotkey_label(cur_hk)
                                ),
                            );
                        }
                    }
                }
                OnboardEvent::Dismissed => {
                    println!("[ouuutput] 新手引导已关闭");
                }
            }
        }
        if let Some(dirty_pos) = ouuutput_core::overlay::take_orb_pos_dirty() {
            let val = match dirty_pos {
                Some((x, y)) => format!("{x},{y}"),
                None => "auto".to_string(),
            };
            if let Err(e) = config::save_key(&conf_path_drag, "orb_pos", &val) {
                eprintln!("[ouuutput] 悬浮声波位置写入 ouuutput.conf 失败（本次仍生效）: {e}");
            }
        }
        // 隐藏控制台之后,那是唯一**用户看得见**的提示通道(体检报告 §2)。
        while let Ok(msg) = notify_rx.try_recv() {
            if let Some(t) = &tray {
                t.balloon("ouuutput", &msg);
            }
        }
    });
    onboarding::close();
    hotkey::uninstall();
    Ok(())
}


// ------------------------------------------------------ overlay-demo
/// 预览光标旁的状态条(调试/验收用,不影响正常录音)。
///
/// `--cycles N`:把一轮生命周期重复 N 次。**它是找内存泄漏的关键工具** ——
/// 「每说一句留一块 32 MB」这类 bug 只有在**同一个进程里反复走这条路径**时才看得见
/// (进程一退,攒下的东西随地址空间一起消失,所以短命进程永远看着"干净")。
/// 三种可对比的口径:
///   · `--mode edge`     —— 边缘光:整屏、尺寸恒定、不画文字
///   · `--mode bar`      —— 细条:小面板、尺寸随文字变、画 DirectWrite 文字
///   · `--mode sentence` —— 边缘光→细条:一次听写的真实生命周期(尺寸从整屏变到小面板)
/// 2026-10-30 用它定位到:泄漏跟着 **尺寸变化** 走(edge 恒定尺寸循环不涨,
/// sentence 循环每轮涨一块 32 MB),与 show/hide、整屏绘制本身无关。
fn cmd_overlay_demo(a: &Args) -> Result<()> {
    let secs = a.u("seconds", "--seconds", 10)? as u64;
    let cycles = a.u("cycles", "--cycles", 1)?.max(1);
    let ov = Overlay::start().ok_or_else(|| anyhow::anyhow!("悬浮窗起不来"))?;
    let mode = a.s("mode", "--mode").unwrap_or_else(|| "halo".to_string());

    // 预览也吃大小/灵敏度档:显式给了才覆盖,没给就保持默认(中)。
    if mode == "ring" || mode == "orb" {
        if let Some(v) = a.s("orb_size", "--orb-size") {
            ouuutput_core::overlay::set_orb_size(parse_size_preset(Some(v)));
        }
        if let Some(v) = a.s("ring_size", "--ring-size") {
            ouuutput_core::overlay::set_ring_size(parse_size_preset(Some(v)));
        }
        if let Some(v) = a.s("ring_sens", "--ring-sens") {
            ouuutput_core::overlay::set_ring_sens(parse_ring_sens(Some(v)));
        }
    }

    // 细条:只显示文字,逐段变长(宽度会变 → 尺寸变化)
    let frames: [&str; 4] = [
        "今天下午",
        "今天下午三点十五分开会",
        "今天下午三点十五分开会,讨论一下这个方案",
        "今天下午3点15分开会,讨论一下这个方案,顺便把合同带过来。",
    ];

    match mode.as_str() {
        "edge" => {
            // 边缘光的带宽/亮度/速度:配置给初值,托盘现场改。越界在 set_* 里夹住。
            ouuutput_core::overlay::set_edge_spread(a.u("edge_spread", "--edge-spread", 56)? as i32);
            ouuutput_core::overlay::set_edge_peak(a.f("edge_peak", "--edge-peak", 0.42)? as f32);
            ouuutput_core::overlay::set_edge_speed(a.f("edge_speed", "--edge-speed", 1.0)? as f32);
            if let Some(t) = a.s("tint", "--tint") {
                let tint = EdgeTint::from_conf(&t);
                ouuutput_core::overlay::set_edge_tint(tint);
                println!("[ouuutput] overlay-demo: 边缘光 · {} ×{cycles} 轮", tint.label());
            } else {
                println!("[ouuutput] overlay-demo: 屏幕边缘光 ×{cycles} 轮(尺寸恒定)");
            }
        }
        "halo" => {
            let tint = HaloTint::from_conf(
                &a.s("tint", "--tint").or_else(|| a.s("halo_tint", "--halo-tint")).unwrap_or_else(|| "blue".into()),
            );
            ouuutput_core::overlay::set_halo_tint(tint);
            ouuutput_core::overlay::set_halo_config(halo_cfg_of(a)?);
            println!("[ouuutput] overlay-demo: 流光光晕 · {} ({secs}s)×{cycles} 轮", tint.label());
        }
        "sentence" => println!(
            "[ouuutput] overlay-demo: 边缘光→细条 ×{cycles} 轮(一次听写的完整生命周期)"
        ),
        "orb" => println!("[ouuutput] overlay-demo: 悬浮声波(模拟音量,{secs}s)×{cycles} 轮"),
        "ring" => println!("[ouuutput] overlay-demo: 纯白流体圆环(模拟音量,{secs}s)×{cycles} 轮"),
        _ => println!("[ouuutput] overlay-demo: 细条(只显示文字,{secs}s)×{cycles} 轮"),
    }

    let step = (secs * 1000 / frames.len() as u64).max(400);
    for _ in 0..cycles {
        match mode.as_str() {
            "edge" => {
                // 亮 2.5 秒 → 淡出:窗口一直铺满整屏,尺寸不变
                ov.show_edge();
                std::thread::sleep(Duration::from_millis(2500));
                ov.fade_edge();
                std::thread::sleep(Duration::from_millis(1200));
                ov.hide();
            }
            "halo" => {
                let hold_ms = (secs * 1000).saturating_sub(800).max(1500);
                ov.show_halo();
                std::thread::sleep(Duration::from_millis(hold_ms));
                ov.fade_halo();
                std::thread::sleep(Duration::from_millis(1200));
                ov.hide();
            }
            "sentence" => {
                // 按下:亮起边缘光
                ov.show_edge();
                std::thread::sleep(Duration::from_millis(1200));
                ov.fade_edge();
                // 定稿前后逐段上屏:整屏 → 小面板(尺寸变化就发生在这一步)
                for tx in frames {
                    ov.show_bar(tx);
                    std::thread::sleep(Duration::from_millis(300));
                }
                ov.hide();
            }
            "orb" => {
                ov.show_orb();
                let step = (secs * 1000 / 60).max(40);
                for i in 0..60u32 {
                    // 用一个正弦包络模拟说话起伏,明显能看出波形在变
                    let t = i as f32 / 60.0;
                    let env = (t * std::f32::consts::PI * 3.0).sin().abs();
                    // 叠一点随机,别看起来像机器
                    let jitter = ((i * 7919) % 100) as f32 / 100.0 * 0.25;
                    ov.push_level((env * 0.75 + jitter).min(1.0));
                    std::thread::sleep(Duration::from_millis(step));
                }
                ov.hide();
            }
            "ring" => {
                ov.show_ring();
                let step = (secs * 1000 / 60).max(40);
                for i in 0..60u32 {
                    let t = i as f32 / 60.0;
                    let env = (t * std::f32::consts::PI * 3.0).sin().abs();
                    let jitter = ((i * 7919) % 100) as f32 / 100.0 * 0.22;
                    ov.push_level((env * 0.78 + jitter).min(1.0));
                    std::thread::sleep(Duration::from_millis(step));
                }
                ov.fade_ring();
                std::thread::sleep(Duration::from_millis(450));
                ov.hide();
            }
            _ => {
                for tx in frames {
                    ov.show_bar(tx);
                    std::thread::sleep(Duration::from_millis(step));
                }
                ov.hide();
            }
        }
        // 轮间隔:让窗口线程把"隐藏"这一帧推完
        std::thread::sleep(Duration::from_millis(400));
    }
    println!("[ouuutput] overlay-demo 结束({cycles} 轮)");
    Ok(())
}

// ---------------------------------------------------------------- selftest
fn cmd_selftest(args: &[String]) -> Result<()> {
    match args.first().map(|s| s.as_str()) {
        Some("inject") => {
            let text = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| "ouuutput 上屏自检 ABC 123".to_string());
            println!("[selftest] 3 秒后把下面的文本打进**当前焦点窗口**：");
            println!("           {text}");
            for i in (1..=3).rev() {
                println!("           {i}…");
                std::thread::sleep(Duration::from_secs(1));
            }
            inject::type_text(&text)?;
            println!("[selftest] SendInput 已接受全部事件（目标窗口是否显示取决于它是否接受注入）");
            Ok(())
        }
        Some("compose") => {
            // 确定性入口(测试床 T0.3):**不走麦克风、不走热键**,直接把文本喂给上屏器
            // (`StreamWriter`)—— 回归脚本靠它驱动真实的上屏算术(前缀/退格/补打),
            // 靶子是跑在私有桌面上的 `ouuutput-tsf-host`(见 tools/hdesk.py)。
            let text = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| "ouuutput 上屏自检 ABC 123".to_string());
            let hwnd = match opt(args, "--hwnd") {
                Some(v) => {
                    let v = v.trim().to_string();
                    match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
                        Some(h) => isize::from_str_radix(h, 16)
                            .with_context(|| format!("--hwnd 不是十六进制: {v}"))?,
                        None => v
                            .parse::<isize>()
                            .with_context(|| format!("--hwnd 不是数字: {v}"))?,
                    }
                }
                None => 0,
            };
            let mode = match opt(args, "--mode").as_deref() {
                Some("keys") | None => inject::KeyMode::Keys,
                Some("wmchar") => inject::KeyMode::WmChar(hwnd),
                Some("wmchar-final") => inject::KeyMode::WmCharFinal(hwnd),
                Some("tsf") => inject::KeyMode::Tsf,
                Some(other) => anyhow::bail!(
                    "--mode 只支持 keys / wmchar / wmchar-final / tsf,收到 {other}"
                ),
            };
            if mode.is_wmchar() && hwnd == 0 {
                anyhow::bail!("消息通道模式必须给 --hwnd 0x…(SendInput 到不了别的桌面)");
            }
            if mode.is_compose() && hwnd == 0 {
                anyhow::bail!("组合态模式必须给 --hwnd 0x…(目标进程的 pid 按它算)");
            }
            let prefix = match opt(args, "--prefix").as_deref() {
                Some("space") => " ".to_string(),
                Some(other) => other.to_string(),
                None => String::new(),
            };
            let frames: usize = opt(args, "--frames")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(1)
                .max(1);
            let max_bs: usize = opt(args, "--max-backspace")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(usize::MAX);

            let mut w = inject::StreamWriter::new(max_bs, true);
            w.set_mode(mode);
            if !mode.is_compose() {
                w.bind(inject::focused_window(), hotkey::user_epoch())?;
            }
            if mode == inject::KeyMode::Tsf {
                // `--pid` 是**测试床用**的显式目标:窗口在别的桌面上时
                // `GetWindowThreadProcessId` 会返回 0(句柄是桌面作用域的),
                // 那时只能由调用方把 pid 直接给出来。生产路径永远从焦点窗口推。
                let pid = match opt(args, "--pid").and_then(|v| v.trim().parse::<u32>().ok()) {
                    Some(p) => p,
                    None => ouuutput_core::tsf::pid_of_window(hwnd),
                };
                if !ouuutput_core::tsf::available(pid) {
                    anyhow::bail!("pid {pid} 没有我们的 TSF 薄壳端点(那台进程里 TIP 没被激活)");
                }
                w.set_composer(Some(Box::new(ouuutput_core::tsf::TsfComposer::new(pid))));
            }
            if !prefix.is_empty() {
                w.set_prefix(&prefix);
            }
            // `--pre`:先投递一个**错的**版本,再定稿成正确的 —— 走的是退格改写那段算术
            // (识别结果回头改字就是这条路),也是回归里最容易踩坏的一段。
            if let Some(pre) = opt(args, "--pre") {
                w.update(&pre)?;
            }
            // 模拟流式:把文本切成 `frames` 段逐段 update,最后 finalize 定稿。
            let chars: Vec<char> = text.chars().collect();
            if frames > 1 && !chars.is_empty() {
                for f in 1..frames {
                    let upto = chars.len() * f / frames;
                    let partial: String = chars[..upto].iter().collect();
                    w.update(&partial)?;
                }
            }
            // `--hold-ms`:投完流式帧先停这么久再定稿。回归用 —— 在**定稿之前**
            // 读目标窗口,才能看见「流式阶段有没有把屏幕冻住」(2026-11-02 那个 bug
            // 恰恰是定稿会把尾巴补上,只看定稿后等于什么都没验)。
            let hold_ms: u64 = opt(args, "--hold-ms")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            if hold_ms > 0 {
                println!("[selftest] 停 {hold_ms}ms 再定稿(回归:读中途的屏幕)");
                std::thread::sleep(Duration::from_millis(hold_ms));
            }
            w.finalize(&text, max_bs)?;
            println!(
                "[selftest] compose 已投递 mode={} frames={frames}",
                inject::describe_target(w.mode())
            );
            println!("           text={text:?} prefix={prefix:?}");
            println!(
                "           typed_chars={} backspaces={}",
                w.typed_chars, w.backspaces
            );
            Ok(())
        }
        _ => {
            println!("用法:");
            println!("  ouuutput selftest inject <text>              # 3 秒后打进当前焦点窗口");
            println!("  ouuutput selftest compose <text> [选项]      # 确定性入口,直接喂 composer");
            println!("      --hwnd 0x…          目标窗口(消息通道必给;SendInput 到不了别的桌面)");
            println!("      --mode keys|wmchar|wmchar-final|tsf");
            println!("      --prefix space      句首补一个空格(进同一条退格算术)");
            println!("      --frames N          模拟流式:切成 N 段逐段 update");
            println!("      --pre <文本>        先投一个错的版本再定稿(走退格改写算术)");
            println!("      --hold-ms N         投完流式帧停 N 毫秒再定稿(回归:读定稿前的屏幕)");
            println!("      --pid N             TSF 模式:显式目标进程(测试用;跨桌面时窗口句柄推不出 pid)");
            Ok(())
        }
    }
}

#[cfg(windows)]
fn console_process_count() -> u32 {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    }
    let mut buf = [0u32; 4];
    unsafe { GetConsoleProcessList(buf.as_mut_ptr(), buf.len() as u32) }
}

#[cfg(not(windows))]
fn console_process_count() -> u32 {
    2
}

#[cfg(windows)]
fn show_error_dialog(title: &str, body: &str) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
    }
    let t: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
    let c: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_SETFOREGROUND: u32 = 0x0001_0000;
    unsafe {
        MessageBoxW(0, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    }
}

#[cfg(not(windows))]
fn show_error_dialog(_title: &str, _body: &str) {}

/// 是否处于「无控制台可见的真实用户启动」路径（双击 exe / start.bat / 自启）。
/// 排除自动化测试与诊断入口，避免弹窗阻塞无人值守回归。
fn is_headless_interactive(args: &[String]) -> bool {
    let headless = flag(args, "--hide-console") || console_process_count() == 0;
    let automated = flag(args, "--dry-run")
        || flag(args, "--feed")
        || flag(args, "--no-tray")
        || std::env::var_os("OUUUTPUT_SINGLE_NS").is_some()
        || std::env::var_os("OUUUTPUT_DIAG_AUTOSTART").is_some()
        || std::env::var_os("FAKE_ASR_SCRIPT").is_some();
    headless && !automated
}

fn run_and_report(body: &[String], a: &Args) -> Result<()> {
    let res = cmd_run(body, a);
    if let Err(e) = &res {
        if is_headless_interactive(body) {
            show_error_dialog("ouuutput 启动失败", &format!("{e:#}"));
        }
    }
    res
}

/// 无参数启动（最常见场景：用户在资源管理器里直接双击 `ouuutput.exe`）。
///
/// 三种形态分流：
/// - 独占控制台（`count == 1`，资源管理器双击 / 快捷方式）：以 `CREATE_NO_WINDOW`
///   拉起 `ouuutput.exe run --hide-console` 后立刻退出，让系统（含 Windows 11 Terminal）
///   当场收掉这个空白控制台窗口，子进程安静驻留托盘；
/// - 本就无控制台（`count == 0`，静默拉起）：直接原地进入 `run --hide-console`；
/// - 依附在已有终端里（`count >= 2`，cmd / PowerShell / `run.bat`）：前台常驻，保留日志窗口。
fn cmd_default_launch(st: &Settings) -> Result<()> {
    let count = console_process_count();
    #[cfg(windows)]
    if count == 1 {
        if let Ok(exe) = std::env::current_exe() {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            if std::process::Command::new(&exe)
                .args(["run", "--hide-console"])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
        }
    }
    let body: Vec<String> = if count <= 1 {
        vec!["--hide-console".to_string()]
    } else {
        Vec::new()
    };
    let a = Args { cli: &body, st };
    run_and_report(&body, &a)
}

fn main() -> Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let (st, root) = args_of();
    if argv.is_empty() {
        return cmd_default_launch(&st);
    }
    let cmd = argv[0].as_str();
    // 子命令之后的参数才参与「选项」解析
    let body: Vec<String> = argv[1..].to_vec();
    let a = Args { cli: &body, st: &st };

    match cmd {
        "help" | "--help" | "-h" => {
            usage();
            Ok(())
        }
        "devices" => cmd_devices(),
        "record" => cmd_record(&body, &a),
        "probe" => cmd_probe(&a),
        "replay" => cmd_replay(&body, &a),
        "render" => cmd_render(&body, &a),
        "config" => cmd_config(&a, &root),
        "export-diag" => diag::cmd_export_diag(&body, &root),
        "overlay-demo" => cmd_overlay_demo(&a),
        "guard" => cmd_guard(&a),
        "release-keys" => {
            // 救命命令：进程被强杀后，热键可能卡在「按下」状态，
            // 表现为空格打不出 / 滚轮变缩放 / 整个键盘失灵。
            // 这条命令给所有修饰键补发 keyup。
            hotkey::panic_release();
            println!("[ouuutput] 已释放所有修饰键（Ctrl/Alt/Shift/Win 等）");
            Ok(())
        }
        "onboard" => {
            let mut b = body;
            if !b.iter().any(|x| x == "--onboard") {
                b.push("--onboard".to_string());
            }
            let a2 = Args { cli: &b, st: &st };
            run_and_report(&b, &a2)
        }
        "run" => run_and_report(&body, &a),
        "selftest" => cmd_selftest(&body),
        other => {
            eprintln!("未知子命令: {other}\n");
            usage();
            std::process::exit(2);
        }
    }
}
#[cfg(test)]
#[path = "revision_tests.rs"]
mod revision_tests;

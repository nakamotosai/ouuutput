//! 前置空格仅参考本句绑定的 Edit / RichEdit。浏览器、终端及读不到的情况
//! 一律视作未知，并尊重用户的开关。绝不跨进程查询 UIA 或猜测哪个子控件在输入。

/// 光标左边是什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftContext {
    /// 明确没有字（行首，或左边只有空白）→ 不补空格
    AtStart,
    /// 明确有字 → 补空格
    HasText,
    /// 读不出来（不是标准控件 / 消息失败）→ 按"有字"处理，补空格
    Unknown,
}

impl LeftContext {
    /// 该不该在前面补空格。
    ///
    /// 已有空格或明确在行首时不重复加；未知时默认遵循开关。
    pub fn wants_leading_space(self) -> bool {
        !matches!(self, LeftContext::AtStart)
    }
}

pub const POST_REWRITE_MAX_CHARS: usize = 16384;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditSnapshot {
    pub text: String,
    pub sel_start: u32,
    pub sel_end: u32,
    pub rich: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditPatchOutcome {
    /// 替换并回读校验一致。
    Patched,
    /// 在发出 EM_SETSEL 之前校验失败/不匹配/超长/超时，窗口未改动。
    VerifyFailed,
    /// EM_SETSEL 已发出后失败/超时或回读不一致，不重试、不盲恢复旧光标。
    Uncertain,
}

pub fn supports_context(class: &str) -> bool {
    class.eq_ignore_ascii_case("edit") || class.to_ascii_lowercase().starts_with("richedit")
}

/// 将控件选区坐标（RichEdit 下 `\r\n` 计为 1）映射为 `WM_GETTEXT` UTF-16 切片下标。
pub fn sel_offset_to_utf16_index(units: &[u16], sel: usize, rich: bool) -> Option<usize> {
    if sel == 0 {
        return Some(0);
    }
    let mut offset = 0usize;
    let mut prev = 0u16;
    for (idx, &u) in units.iter().enumerate() {
        if rich && prev == 13 && u == 10 {
            prev = u;
            continue;
        }
        offset += 1;
        if offset == sel {
            return Some(idx + 1);
        }
        prev = u;
    }
    None
}

/// 将 `WM_GETTEXT` UTF-16 切片下标反向映射为控件选区坐标。
pub fn utf16_index_to_sel_offset(units: &[u16], idx: usize, rich: bool) -> usize {
    let end = idx.min(units.len());
    let mut offset = 0usize;
    let mut prev = 0u16;
    for &u in &units[..end] {
        if rich && prev == 13 && u == 10 {
            prev = u;
            continue;
        }
        offset += 1;
        prev = u;
    }
    offset
}

/// 计算字符串在目标控件选区坐标系中占据的单位数。
pub fn utf16_len_in_control(s: &str, rich: bool) -> usize {
    let units: Vec<u16> = s.encode_utf16().collect();
    utf16_index_to_sel_offset(&units, units.len(), rich)
}

/// 校验并定位 `EM_SETSEL` 待替换区间，防范选区非空、错位与同框重复句歧义。
///
/// 返回 `Some((start_sel, end_sel, start_u16, end_u16))`。
pub fn locate_replace_range(
    units: &[u16],
    sel_start: u32,
    sel_end: u32,
    rich: bool,
    base_injected: &str,
    expected_sel_end: Option<u32>,
) -> Option<(u32, u32, usize, usize)> {
    if sel_start != sel_end || base_injected.is_empty() {
        return None;
    }
    if let Some(exp) = expected_sel_end {
        if sel_end != exp {
            return None;
        }
    }
    let end_u16 = sel_offset_to_utf16_index(units, sel_end as usize, rich)?;
    let base_u16: Vec<u16> = base_injected.encode_utf16().collect();
    if base_u16.is_empty() || end_u16 < base_u16.len() {
        return None;
    }
    let start_u16 = end_u16 - base_u16.len();
    if units[start_u16..end_u16] != base_u16[..] {
        return None;
    }
    if expected_sel_end.is_none() {
        let matches = units
            .windows(base_u16.len())
            .filter(|w| *w == base_u16.as_slice())
            .count();
        if matches != 1 {
            return None;
        }
    }
    let start_sel = utf16_index_to_sel_offset(units, start_u16, rich) as u32;
    Some((start_sel, sel_end, start_u16, end_u16))
}

/// 校验替换后回读的 UTF-16 内容与预期整段结果完全一致（总长、前缀、替换区、后缀）。
pub fn verify_replaced_units(
    after_units: &[u16],
    orig_units: &[u16],
    start_u16: usize,
    end_u16: usize,
    target_injected: &str,
) -> bool {
    if start_u16 > end_u16 || end_u16 > orig_units.len() {
        return false;
    }
    let target_u16: Vec<u16> = target_injected.encode_utf16().collect();
    let expected_len = match orig_units
        .len()
        .checked_sub(end_u16 - start_u16)
        .and_then(|n| n.checked_add(target_u16.len()))
    {
        Some(n) => n,
        None => return false,
    };
    if after_units.len() != expected_len {
        return false;
    }
    let mid_end = start_u16 + target_u16.len();
    after_units[..start_u16] == orig_units[..start_u16]
        && after_units[start_u16..mid_end] == target_u16[..]
        && after_units[mid_end..] == orig_units[end_u16..]
}

/// EM_GETSEL 的坐标是 UTF-16 单元，不是 Rust char 的下标。
/// RichEdit 用一个 CR 表示换行，但 WM_GETTEXT 可能返回 CRLF。
fn preceding(units: &[u16], caret: usize, rich: bool) -> LeftContext {
    if caret == 0 {
        return LeftContext::AtStart;
    }
    let mut offset = 0;
    let mut prev = 0;
    for &u in units {
        if rich && prev == 13 && u == 10 {
            prev = u;
            continue;
        }
        offset += 1;
        if offset == caret {
            return if char::from_u32(u32::from(u)).is_some_and(char::is_whitespace) {
                LeftContext::AtStart
            } else {
                LeftContext::HasText
            };
        }
        prev = u;
    }
    // 截断或控件给出矛盾的光标位置时，不能拿已读区间的末字冒充左邻。
    LeftContext::Unknown
}

#[cfg(windows)]
mod win {
    use std::time::{Duration, Instant};

    use super::{
        locate_replace_range, preceding, supports_context, verify_replaced_units,
        EditPatchOutcome, EditSnapshot, LeftContext, POST_REWRITE_MAX_CHARS,
    };

    const WM_GETTEXT: u32 = 0x000D;
    const WM_GETTEXTLENGTH: u32 = 0x000E;
    const EM_GETSEL: u32 = 0x00B0;
    const EM_SETSEL: u32 = 0x00B1;
    const EM_REPLACESEL: u32 = 0x00C2;
    const ES_PASSWORD: i32 = 0x0020;
    const ES_READONLY: i32 = 0x0800;
    const GWL_STYLE: i32 = -16;
    const MAX_READ_CHARS: usize = 4096;

    #[link(name = "user32")]
    extern "system" {
        fn IsWindow(hwnd: isize) -> i32;
        fn IsWindowEnabled(hwnd: isize) -> i32;
        fn IsWindowUnicode(hwnd: isize) -> i32;
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn SendMessageTimeoutW(
            hwnd: isize,
            msg: u32,
            wp: usize,
            lp: isize,
            flags: u32,
            timeout: u32,
            result: *mut usize,
        ) -> isize;
    }

    unsafe fn send_timeout_ms(
        hwnd: isize,
        msg: u32,
        wp: usize,
        lp: isize,
        timeout_ms: u32,
    ) -> Option<usize> {
        const SMTO_BLOCK: u32 = 0x0001;
        const SMTO_ABORTIFHUNG: u32 = 0x0002;
        let mut out: usize = 0;
        let ok = SendMessageTimeoutW(
            hwnd,
            msg,
            wp,
            lp,
            SMTO_BLOCK | SMTO_ABORTIFHUNG,
            timeout_ms.max(10),
            &mut out,
        );
        (ok != 0).then_some(out)
    }

    /// 问控件的「光标位置」和「光标前一个字」。
    unsafe fn send_timeout(hwnd: isize, msg: u32, wp: usize, lp: isize) -> Option<usize> {
        send_timeout_ms(hwnd, msg, wp, lp, 30)
    }

    unsafe fn em_getsel_32(hwnd: isize, timeout_ms: u32) -> Option<(u32, u32)> {
        let mut s: u32 = 0;
        let mut e: u32 = 0;
        send_timeout_ms(
            hwnd,
            EM_GETSEL,
            (&mut s as *mut u32) as usize,
            (&mut e as *mut u32) as isize,
            timeout_ms,
        )?;
        Some((s, e))
    }

    fn read_units_and_sel(hwnd: isize, budget_ms: u64) -> Option<(Vec<u16>, u32, u32, bool)> {
        if hwnd == 0 {
            return None;
        }
        let class = crate::inject::target_class(hwnd);
        if !supports_context(&class) {
            return None;
        }
        if unsafe { IsWindow(hwnd) } == 0 || unsafe { IsWindowUnicode(hwnd) } == 0 {
            return None;
        }
        let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
        if style & ES_PASSWORD != 0 {
            return None;
        }
        let deadline = Instant::now() + Duration::from_millis(budget_ms);
        let rem_ms = |dl: Instant| -> Option<u32> {
            let now = Instant::now();
            if now >= dl {
                return None;
            }
            Some((dl.duration_since(now).as_millis() as u32).max(10))
        };

        let len = unsafe { send_timeout_ms(hwnd, WM_GETTEXTLENGTH, 0, 0, rem_ms(deadline)?) }?;
        if len > POST_REWRITE_MAX_CHARS {
            return None;
        }
        let (sel_start, sel_end) = unsafe { em_getsel_32(hwnd, rem_ms(deadline)?) }?;
        let rich = !class.eq_ignore_ascii_case("edit");
        // RichEdit internally uses CR while WM_GETTEXT may expand newlines to CRLF.
        let cap = if rich {
            (len.saturating_mul(2) + 4).min(POST_REWRITE_MAX_CHARS * 2 + 4)
        } else {
            len + 4
        };
        let mut buf = vec![0u16; cap];
        let got = unsafe {
            send_timeout_ms(
                hwnd,
                WM_GETTEXT,
                buf.len(),
                buf.as_mut_ptr() as isize,
                rem_ms(deadline)?,
            )
        }?;
        // Detect truncation: if WM_GETTEXT fills to the NUL slot, refuse to trust partial buffer.
        if got >= buf.len().saturating_sub(1) {
            return None;
        }
        buf.truncate(got);
        Some((buf, sel_start, sel_end, rich))
    }

    pub fn pre_sel_start(hwnd: isize) -> Option<u32> {
        if hwnd == 0 {
            return None;
        }
        let class = crate::inject::target_class(hwnd);
        if !supports_context(&class) {
            return None;
        }
        if unsafe { IsWindow(hwnd) } == 0
            || unsafe { IsWindowEnabled(hwnd) } == 0
            || unsafe { IsWindowUnicode(hwnd) } == 0
        {
            return None;
        }
        let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
        if style & (ES_PASSWORD | ES_READONLY) != 0 {
            return None;
        }
        let (s, e) = unsafe { em_getsel_32(hwnd, 30) }?;
        Some(s.min(e))
    }

    pub fn read_text_and_sel(hwnd: isize) -> Option<EditSnapshot> {
        let (units, sel_start, sel_end, rich) = read_units_and_sel(hwnd, 90)?;
        Some(EditSnapshot {
            text: String::from_utf16_lossy(&units),
            sel_start,
            sel_end,
            rich,
        })
    }

    pub fn replace_edit_range(
        hwnd: isize,
        base_injected: &str,
        target_injected: &str,
        expected_sel_end: Option<u32>,
    ) -> EditPatchOutcome {
        if hwnd == 0 || !crate::inject::valid_text(target_injected) {
            return EditPatchOutcome::VerifyFailed;
        }
        let class = crate::inject::target_class(hwnd);
        if !supports_context(&class) {
            return EditPatchOutcome::VerifyFailed;
        }
        if unsafe { IsWindow(hwnd) } == 0
            || unsafe { IsWindowEnabled(hwnd) } == 0
            || unsafe { IsWindowUnicode(hwnd) } == 0
        {
            return EditPatchOutcome::VerifyFailed;
        }
        let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
        if style & (ES_PASSWORD | ES_READONLY) != 0 {
            return EditPatchOutcome::VerifyFailed;
        }

        let Some((units, sel_start, sel_end, rich)) = read_units_and_sel(hwnd, 90) else {
            return EditPatchOutcome::VerifyFailed;
        };
        let Some((start_sel, end_sel, start_u16, end_u16)) =
            locate_replace_range(&units, sel_start, sel_end, rich, base_injected, expected_sel_end)
        else {
            return EditPatchOutcome::VerifyFailed;
        };

        // Point of no return: never retry or blindly restore caret after EM_SETSEL is dispatched.
        let wide: Vec<u16> = target_injected.encode_utf16().chain(std::iter::once(0)).collect();
        if unsafe { send_timeout_ms(hwnd, EM_SETSEL, start_sel as usize, end_sel as isize, 50) }
            .is_none()
        {
            return EditPatchOutcome::Uncertain;
        }
        if unsafe {
            send_timeout_ms(hwnd, EM_REPLACESEL, 1, wide.as_ptr() as isize, 50)
        }
        .is_none()
        {
            return EditPatchOutcome::Uncertain;
        }

        match read_units_and_sel(hwnd, 70) {
            Some((after_units, _, _, _))
                if verify_replaced_units(&after_units, &units, start_u16, end_u16, target_injected) =>
            {
                EditPatchOutcome::Patched
            }
            _ => EditPatchOutcome::Uncertain,
        }
    }

    pub fn read_window_text(hwnd: isize) -> Option<String> {
        read_text_and_sel(hwnd).map(|snap| snap.text)
    }

    pub fn left_context(hwnd: isize) -> LeftContext {
        let class = crate::inject::target_class(hwnd);
        if hwnd == 0 || !supports_context(&class) {
            return LeftContext::Unknown;
        }
        // 不读取原生密码编辑框的内容。
        if unsafe { GetWindowLongW(hwnd, GWL_STYLE) } & ES_PASSWORD != 0 {
            return LeftContext::Unknown;
        }
        let Some((sel_s, _sel_e)) = (unsafe { em_getsel_32(hwnd, 30) }) else {
            return LeftContext::Unknown;
        };
        let caret = sel_s as usize;
        if caret > MAX_READ_CHARS {
            return LeftContext::Unknown;
        }
        if caret == 0 {
            return LeftContext::AtStart;
        }
        let rich = !class.eq_ignore_ascii_case("Edit");
        let count = if rich { (caret * 2).min(MAX_READ_CHARS) } else { caret };
        let mut buf = vec![0u16; count + 1];
        let Some(got) = (unsafe {
            send_timeout(hwnd, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize)
        }) else {
            return LeftContext::Unknown;
        };
        preceding(&buf[..got.min(count)], caret, rich)
    }
}

/// 不重新定位焦点；只允许使用这一句已经选定的窗口。
#[cfg(windows)]
pub fn left_context_for(hwnd: isize) -> LeftContext {
    win::left_context(hwnd)
}

#[cfg(not(windows))]
pub fn left_context_for(_hwnd: isize) -> LeftContext {
    LeftContext::Unknown
}

/// 按下热键时采样 Unicode Edit/RichEdit 的起始选区位置（用于贴后改写精确锚定）。
#[cfg(windows)]
pub fn pre_sel_start_for(hwnd: isize) -> Option<u32> {
    win::pre_sel_start(hwnd)
}

#[cfg(not(windows))]
pub fn pre_sel_start_for(_hwnd: isize) -> Option<u32> {
    None
}

/// 统一读取原生 Unicode Edit / RichEdit 文本与 32 位选区（16384 上限、防 RichEdit CRLF 截断、绝不读密码框）。
#[cfg(windows)]
pub fn read_text_and_sel_for(hwnd: isize) -> Option<EditSnapshot> {
    win::read_text_and_sel(hwnd)
}

#[cfg(not(windows))]
pub fn read_text_and_sel_for(_hwnd: isize) -> Option<EditSnapshot> {
    None
}

/// Tier 1 原地替换：校验光标锚定与文本后调用 EM_SETSEL + EM_REPLACESEL 并回读验证。
#[cfg(windows)]
pub fn replace_edit_range(
    hwnd: isize,
    base_injected: &str,
    target_injected: &str,
    expected_sel_end: Option<u32>,
) -> EditPatchOutcome {
    win::replace_edit_range(hwnd, base_injected, target_injected, expected_sel_end)
}

#[cfg(not(windows))]
pub fn replace_edit_range(
    _hwnd: isize,
    _base_injected: &str,
    _target_injected: &str,
    _expected_sel_end: Option<u32>,
) -> EditPatchOutcome {
    EditPatchOutcome::VerifyFailed
}

/// 非阻塞读取原生 Edit / RichEdit 的文本（统一 16384 上限与截断检测，绝不读密码框、绝不走 UIA COM）。
/// 非原生控件（如 Electron/Chrome/WeChat）返回 None。
#[cfg(windows)]
pub fn read_text_for(hwnd: isize) -> Option<String> {
    win::read_window_text(hwnd)
}

#[cfg(not(windows))]
pub fn read_text_for(_hwnd: isize) -> Option<String> {
    None
}

/// 从两次原生编辑框快照中提取用户对 `delivered` 做的局部修改。
/// 使用共同前后缀定位改动区间，并在存在多处重复句时拒绝提取，避免污染学习结果。
pub fn extract_edited_segment(before: &str, delivered: &str, after: &str) -> Option<String> {
    let del = delivered.trim();
    if del.chars().count() < 2 || before == after || after.is_empty() {
        return None;
    }
    if before.matches(del).count() != 1 {
        return None;
    }
    let b_pos = before.find(del)?;
    let prefix: String = before[..b_pos]
        .chars()
        .rev()
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let suffix: String = before[b_pos + del.len()..].chars().take(12).collect();

    let start = if prefix.is_empty() {
        0
    } else {
        after.find(&prefix).map(|i| i + prefix.len())?
    };
    let tail = &after[start..];
    let end_rel = if suffix.is_empty() {
        tail.len()
    } else {
        tail.find(&suffix)?
    };
    let edited = tail[..end_rel].trim();
    if edited.is_empty() || edited == del {
        return None;
    }
    let d_len = del.chars().count();
    let e_len = edited.chars().count();
    // 排除用户整段删除或大段粘贴改写的情况
    if e_len < d_len.saturating_sub(4).max(2) || e_len > d_len + 8 {
        return None;
    }
    Some(edited.to_string())
}

pub fn left_context() -> LeftContext {
    left_context_for(crate::inject::focused_window())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_names_and_utf16_caret_offsets() {
        assert!(supports_context("EDIT"));
        assert!(supports_context("RICHEDIT50W"));
        assert!(supports_context("RichEditD2DPT"));
        assert!(!supports_context("Chrome_RenderWidgetHostHWND"));
        let s: Vec<u16> = "甲🦜 乙".encode_utf16().collect();
        assert_eq!(preceding(&s, 3, false), LeftContext::HasText);
        assert_eq!(preceding(&s, 4, false), LeftContext::AtStart);
        assert_eq!(preceding(&s[..3], 4, false), LeftContext::Unknown);
        let s: Vec<u16> = "A\r\nB ".encode_utf16().collect();
        assert_eq!(preceding(&s, 3, false), LeftContext::AtStart);
        assert_eq!(preceding(&s, 3, true), LeftContext::HasText);
        assert_eq!(preceding(&s, 4, true), LeftContext::AtStart);
    }

    #[test]
    fn at_start_means_no_space() {
        assert!(!LeftContext::AtStart.wants_leading_space());
    }

    #[test]
    fn has_text_and_unknown_both_want_space() {
        // 保守方向：读不出来也要补，宁多勿缺
        assert!(LeftContext::HasText.wants_leading_space());
        assert!(LeftContext::Unknown.wants_leading_space());
    }

    #[test]
    fn extracts_local_manual_edit_around_anchors() {
        let before = "前面一点文字，这个上品很慢，后面还有内容。";
        let after = "前面一点文字，这个上屏很慢，后面还有内容。";
        assert_eq!(
            extract_edited_segment(before, "这个上品很慢", after).as_deref(),
            Some("这个上屏很慢")
        );
        // Unchanged text or huge rewrite must return None.
        assert_eq!(extract_edited_segment(before, "这个上品很慢", before), None);
        assert_eq!(
            extract_edited_segment(before, "这个上品很慢", "前面一点文字，，后面还有内容。"),
            None
        );
        // Duplicate delivered text in same document must be refused to prevent mis-anchoring.
        let dup = "这个上品很慢，后来又说这个上品很慢。";
        let dup_after = "这个上屏很慢，后来又说这个上品很慢。";
        assert_eq!(extract_edited_segment(dup, "这个上品很慢", dup_after), None);
    }

    #[test]
    fn locate_replace_range_handles_richedit_crlf_and_duplicates() {
        // RichEdit CRLF: "第一行\r\n因为流逝输出" -> "第一行"(3) + CR(1) + "因为流逝输出"(6) = sel 10
        let units: Vec<u16> = "第一行\r\n因为流逝输出".encode_utf16().collect();
        let loc = locate_replace_range(&units, 10, 10, true, "因为流逝输出", Some(10))
            .expect("anchored RichEdit range should match");
        assert_eq!(loc.0, 4);
        assert_eq!(loc.1, 10);
        assert_eq!(loc.2, 5);
        assert_eq!(loc.3, 11);

        // Non-empty selection must be refused.
        assert_eq!(
            locate_replace_range(&units, 4, 10, true, "因为流逝输出", Some(10)),
            None
        );
        // Mismatched expected_sel_end must be refused.
        assert_eq!(
            locate_replace_range(&units, 10, 10, true, "因为流逝输出", Some(9)),
            None
        );
        // Duplicate sentence without expected_sel_end anchor must be refused.
        let dup: Vec<u16> = "因为流逝输出，因为流逝输出".encode_utf16().collect();
        let end = dup.len() as u32;
        assert_eq!(
            locate_replace_range(&dup, end, end, false, "因为流逝输出", None),
            None
        );
        // With expected_sel_end anchor, duplicate sentence at exact caret succeeds.
        assert!(locate_replace_range(&dup, end, end, false, "因为流逝输出", Some(end)).is_some());

        // verify_replaced_units check (full length, prefix, replacement, suffix)
        let after: Vec<u16> = "第一行\r\n因为流式输出".encode_utf16().collect();
        assert!(verify_replaced_units(&after, &units, loc.2, loc.3, "因为流式输出"));
        assert!(!verify_replaced_units(&after, &units, loc.2, loc.3, "因为流逝输出"));

        // Prefix-shortening false-positive guard: "你好吗" -> "你好"
        let orig: Vec<u16> = "前你好吗后".encode_utf16().collect();
        assert!(!verify_replaced_units(&orig, &orig, 1, 4, "你好"));
        let good: Vec<u16> = "前你好后".encode_utf16().collect();
        assert!(verify_replaced_units(&good, &orig, 1, 4, "你好"));
        let bad_tail: Vec<u16> = "前你好X".encode_utf16().collect();
        assert!(!verify_replaced_units(&bad_tail, &orig, 1, 4, "你好"));
        let bad_head: Vec<u16> = "X你好后".encode_utf16().collect();
        assert!(!verify_replaced_units(&bad_head, &orig, 1, 4, "你好"));
    }
}

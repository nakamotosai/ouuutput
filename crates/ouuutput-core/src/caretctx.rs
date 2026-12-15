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

fn supports_context(class: &str) -> bool {
    class.eq_ignore_ascii_case("edit") || class.to_ascii_lowercase().starts_with("richedit")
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
    use super::{preceding, supports_context, LeftContext};

    const WM_GETTEXT: u32 = 0x000D;
    const EM_GETSEL: u32 = 0x00B0;
    const MAX_READ_CHARS: usize = 4096;

    #[link(name = "user32")]
    extern "system" {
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

    /// 问控件的「光标位置」和「光标前一个字」。
    unsafe fn send_timeout(hwnd: isize, msg: u32, wp: usize, lp: isize) -> Option<usize> {
        const SMTO_BLOCK: u32 = 0x0001;
        const SMTO_ABORTIFHUNG: u32 = 0x0002;
        const TIMEOUT_MS: u32 = 30;
        let mut out: usize = 0;
        let ok = SendMessageTimeoutW(
            hwnd,
            msg,
            wp,
            lp,
            SMTO_BLOCK | SMTO_ABORTIFHUNG,
            TIMEOUT_MS,
            &mut out,
        );
        (ok != 0).then_some(out)
    }

    pub fn left_context(hwnd: isize) -> LeftContext {
        let class = crate::inject::target_class(hwnd);
        if hwnd == 0 || !supports_context(&class) {
            return LeftContext::Unknown;
        }
        // 不读取原生密码编辑框的内容。
        if unsafe { GetWindowLongW(hwnd, -16) } & 0x20 != 0 {
            return LeftContext::Unknown;
        }
        let Some(sel) = (unsafe { send_timeout(hwnd, EM_GETSEL, 0, 0) }) else {
            return LeftContext::Unknown;
        };
        let caret = sel & 0xffff;
        if sel as u32 == u32::MAX || caret > MAX_READ_CHARS {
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
}

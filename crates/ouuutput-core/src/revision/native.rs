//! Win32 classic edit controls. Use only SYSTEM messages (< WM_USER) and
//! unambiguous UTF-16 offsets. No child searches, blind keystrokes or clipboard.
use super::{Editor, Snapshot, LIMIT};
use anyhow::{ensure, Result};
use std::ffi::c_void;

#[link(name = "user32")]
extern "system" {
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
    fn GetClassNameW(hwnd: isize, buf: *mut u16, max: i32) -> i32;
    fn IsWindowEnabled(hwnd: isize) -> i32;
    fn IsWindowUnicode(hwnd: isize) -> i32;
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
#[link(name = "imm32")]
extern "system" {
    fn ImmGetContext(hwnd: isize) -> isize;
    fn ImmReleaseContext(hwnd: isize, himc: isize) -> i32;
    fn ImmGetCompositionStringW(h: isize, index: u32, data: *mut c_void, len: u32) -> i32;
}

fn class(hwnd: isize) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), 128) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize]).to_ascii_lowercase()
}

pub(super) fn supports(hwnd: isize) -> bool {
    matches!(
        class(hwnd).as_str(),
        "edit" | "richedit20w" | "richedit50w" | "richeditd2dpt"
    )
}

fn send(hwnd: isize, id: u32, wp: usize, lp: isize) -> Result<usize> {
    let mut result = 0;
    // SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT. A timeout is an unknown outcome, not a retry.
    let ok = unsafe { SendMessageTimeoutW(hwnd, id, wp, lp, 0x22, 80, &mut result) };
    ensure!(ok != 0, "控件未确认写入或已超时");
    Ok(result)
}

pub(super) fn no_ime(hwnd: isize) -> bool {
    // Foreign IME states are not universally observable (especially TSF);
    // a null context is not proof that composition is impossible.
    unsafe {
        let h = ImmGetContext(hwnd);
        if h == 0 {
            return true;
        }
        let size = ImmGetCompositionStringW(h, 8, std::ptr::null_mut(), 0);
        ImmReleaseContext(hwnd, h);
        size == 0 || size == -1
    }
}

fn owner(hwnd: isize) -> (u32, u32) {
    let mut pid = 0;
    let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    (pid, tid)
}

pub(super) struct WinEdit {
    hwnd: isize,
    id: (u32, u32),
    class: String,
    #[cfg(test)]
    fixture: bool,
}

impl WinEdit {
    pub(super) fn focused(hwnd: isize) -> Result<Self> {
        let editor = Self {
            hwnd,
            id: owner(hwnd),
            class: class(hwnd),
            #[cfg(test)]
            fixture: false,
        };
        editor.check()?;
        Ok(editor)
    }

    fn check(&self) -> Result<()> {
        let h = self.hwnd;
        #[cfg(test)]
        let is_fixture = self.fixture;
        #[cfg(not(test))]
        let is_fixture = false;
        ensure!(
            is_fixture || h == crate::inject::focused_window(),
            "输入目标已改变"
        );
        ensure!(
            h != 0
                && self.id.0 != 0
                && self.id.1 != 0
                && owner(h) == self.id
                && class(h) == self.class
                && supports(h),
            "控件身份已改变"
        );
        let style = unsafe { GetWindowLongW(h, -16) };
        ensure!(
            unsafe { IsWindowEnabled(h) != 0 && IsWindowUnicode(h) != 0 }
                && style & (0x20 | 0x800 | 0x2000 | 0x8 | 0x10) == 0,
            "受保护或自动变换的编辑框"
        );
        ensure!(send(h, 0xd2, 0, 0)? == 0, "不向密码框写入");
        ensure!(no_ime(h), "输入法正在组字");
        Ok(())
    }

    fn selection(&self) -> Result<(usize, usize)> {
        let sel = send(self.hwnd, 0xb0, 0, 0)? as u32;
        ensure!(sel != u32::MAX, "无法核验选区");
        Ok(((sel & 0xffff) as usize, (sel >> 16) as usize))
    }
}

impl Editor for WinEdit {
    fn read(&self) -> Result<Snapshot> {
        self.check()?;
        let (a, b) = self.selection()?;
        let n = send(self.hwnd, 0xe, 0, 0)?;
        ensure!(a <= b && b <= n && n <= LIMIT, "控件长度或选区异常");
        let mut data = vec![0u16; n + 2];
        let got = send(self.hwnd, 0xd, data.len(), data.as_mut_ptr() as isize)?;
        ensure!(
            got == n && self.selection()? == (a, b),
            "读回期间文案或选区改变"
        );
        // Rich Edit counts CRLF differently in EM_GETSEL and WM_GETTEXT;
        // exclude multi-paragraph controls rather than applying shifted offsets.
        ensure!(
            self.class == "edit" || !data[..n].iter().any(|c| matches!(*c, 10 | 13 | 0xfffc)),
            "富文本段落位置不明确"
        );
        Ok(Snapshot {
            left: String::from_utf16(&data[..a])?,
            selected: String::from_utf16(&data[a..b])?,
            right: String::from_utf16(&data[b..n])?,
        })
    }
    fn select(&self, previous: &Snapshot, tail: &str) -> Result<()> {
        ensure!(self.read()? == *previous, "原文已改变");
        let end = previous.left.encode_utf16().count();
        let start = end
            .checked_sub(tail.encode_utf16().count())
            .ok_or_else(|| anyhow::anyhow!("编辑范围超界"))?;
        self.check()?;
        send(self.hwnd, 0xb1, start, end as isize)?;
        Ok(())
    }
    fn can_fit(&self, units: usize) -> Result<()> {
        let limit = send(self.hwnd, 0xd5, 0, 0)?; // EM_GETLIMITTEXT, before selecting
        ensure!(limit > 0 && units <= limit, "文字超出控件长度上限");
        Ok(())
    }
    fn replace(&self, text: &str, epoch: u64, expected: &Snapshot) -> Result<()> {
        let utf16 = text.encode_utf16().chain([0]).collect::<Vec<_>>();
        ensure!(
            &self.read()? == expected && crate::hotkey::user_epoch() == epoch,
            "提交前选区或输入状态已变化"
        );
        send(self.hwnd, 0xc2, 1, utf16.as_ptr() as isize)?;
        Ok(())
    }
    fn can_erase(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::revision::Span;
    #[link(name = "user32")]
    extern "system" {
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
            instance: isize,
            data: isize,
        ) -> isize;
        fn DestroyWindow(hwnd: isize) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(name: *const u16) -> isize;
        fn FreeLibrary(handle: isize) -> i32;
    }
    fn wide(x: &str) -> Vec<u16> {
        x.encode_utf16().chain([0]).collect()
    }
    struct Window(isize);
    impl Drop for Window {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }
    fn fixture(cls: &str, text: &str, style: u32) -> (Window, WinEdit) {
        // Unshown child of HWND_MESSAGE. No focus, hooks, keyboard, clipboard,
        // system input simulation or interaction with other applications.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                wide(cls).as_ptr(),
                wide(text).as_ptr(),
                0x40000000 | style,
                0,
                0,
                200,
                32,
                -3,
                0,
                0,
                0,
            )
        };
        assert_ne!(hwnd, 0, "failed to create local fixture");
        let control = WinEdit {
            hwnd,
            id: owner(hwnd),
            class: class(hwnd),
            fixture: true,
        };
        (Window(hwnd), control)
    }
    fn exercise(cls: &str) {
        let (window, field) = fixture(cls, "原🦜文尾", 0);
        send(window.0, 0xb1, 3, 3).unwrap(); // after 原🦜; 3 UTF-16 units
        let mut a = Span::from_editor(Box::new(field), crate::hotkey::user_epoch()).unwrap();
        for t in [
            "春夏秋冬",
            "春夏秋冬 review",
            "春夏秋冬 review 🧑🏻‍💻",
            "春夏秋冬",
        ] {
            a.revise(t).unwrap();
            let s = a.editor.read().unwrap();
            assert_eq!(s.left, format!("原🦜{t}"));
            assert_eq!(s.right, "文尾");
        }
        let field = WinEdit {
            hwnd: window.0,
            id: owner(window.0),
            class: class(window.0),
            fixture: true,
        };
        let mut b = Span::from_editor(Box::new(field), crate::hotkey::user_epoch()).unwrap();
        b.revise("再见").unwrap();
        b.undo("再见").unwrap();
        let s = b.editor.read().unwrap();
        assert_eq!(s.left, "原🦜春夏秋冬");
        assert_eq!(s.right, "文尾");
        // Simulated manual selection in this private control.
        send(window.0, 0xb1, 0, 1).unwrap();
        assert!(a.revise("不许替换").is_err());
        assert_eq!(a.editor.read().unwrap().selected, "原");
    }
    #[test]
    fn hidden_win32_edit_utf16_and_undo() {
        exercise("EDIT");
    }
    #[test]
    fn hidden_richedit_utf16_and_undo() {
        let dll = unsafe { LoadLibraryW(wide("Msftedit.dll").as_ptr()) };
        assert_ne!(dll, 0);
        exercise("RICHEDIT50W");
        unsafe {
            FreeLibrary(dll);
        }
    }
    #[test]
    fn block_password_readonly_and_selection() {
        for style in [0x20, 0x800, 0x2000] {
            let (_window, field) = fixture("Edit", "", style);
            assert!(field.read().is_err());
        }
        let (window, field) = fixture("Edit", "不能覆盖", 0);
        send(window.0, 0xb1, 0, 2).unwrap();
        assert!(Span::from_editor(Box::new(field), crate::hotkey::user_epoch()).is_err());
    }

    #[test]
    fn length_limit_does_not_truncate_or_select_old_text() {
        let (window, field) = fixture("Edit", "原文", 0);
        send(window.0, 0xb1, 2, 2).unwrap();
        send(window.0, 0xc5, 6, 0).unwrap(); // EM_SETLIMITTEXT
        let mut span = Span::from_editor(Box::new(field), crate::hotkey::user_epoch()).unwrap();
        span.revise("⚡").unwrap();
        assert!(span.revise("不能截到一半").is_err());
        let s = span.editor.read().unwrap();
        assert_eq!(s.left, "原文⚡");
        assert!(s.selected.is_empty());
    }

    #[test]
    fn hidden_uia_text_ranges_and_selection() {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, PeekMessageW, MSG, PM_REMOVE,
        };
        let (window, field) = fixture("Edit", "API🦜三点一起 API尾注", 0);
        let pos = "API🦜三点一起 API".encode_utf16().count();
        send(window.0, 0xb1, pos, pos as isize).unwrap();
        let h = window.0;
        let task = std::thread::spawn(move || crate::revision::uia::hidden_range_probe(h));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(7);
        while !task.is_finished() {
            assert!(std::time::Instant::now() < deadline, "provider timed out");
            let mut msg = MSG::default();
            unsafe {
                while PeekMessageW(&mut msg, HWND(0), 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        task.join().unwrap().unwrap();
        let observed = field.read().unwrap();
        assert_eq!(observed.selected, "一起 API");
        assert_eq!(observed.left, "API🦜三点");
        assert_eq!(observed.right, "尾注");
    }
}

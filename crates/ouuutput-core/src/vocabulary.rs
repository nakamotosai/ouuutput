//! Explicit, editable hints. No observation of another app's edits, clipboard,
//! or history. The previous final is read-only and is never saved for the user.
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const FILE: &str = "personal-words.txt";
static OPEN: AtomicBool = AtomicBool::new(false);
const REFERENCE: i32 = 101;
const WORDS: i32 = 102;
const STATUS: i32 = 103;

fn normalize(text: &str) -> Result<String, &'static str> {
    let mut words = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let word = line.trim();
        if word.is_empty() {
            continue;
        }
        if !(2..=32).contains(&word.chars().count())
            || !word.chars().all(|c| {
                c.is_ascii_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(&c) || c == ' '
            })
        {
            return Err("每行 2 至 32 个字符，只能使用汉字、英文字母、数字和空格。");
        }
        if !words.iter().any(|w: &&str| w.eq_ignore_ascii_case(word)) {
            words.push(word);
        }
        if words.len() > 64 {
            return Err("最多可保存 64 条。请删去不常用的词再保存。");
        }
    }
    Ok(words.join("\r\n"))
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(m) if m.len() > 16_384 => Err(io::Error::other("vocabulary too large")),
        Ok(_) => fs::read_to_string(path).map(Some),
    }
}

struct Editor {
    path: PathBuf,
    initial: Option<String>,
    reference: String,
}

impl Editor {
    fn save(&self, words: &str) -> Result<(), &'static str> {
        let clean = normalize(words)?;
        let tmp = self.path.with_extension("txt.tmp");
        let error = "无法写入词库。请检查文件夹权限和临时文件。";
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|_| error)?;
        let result = file
            .write_all(clean.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        let saved = if read(&self.path).as_ref().ok() != Some(&self.initial) {
            Err("文件已在外部改变。请取消并重新打开词库。")
        } else {
            result
                .and_then(|()| fs::rename(&tmp, &self.path))
                .map_err(|_| error)
        };
        if saved.is_err() {
            let _ = fs::remove_file(tmp);
        }
        saved
    }
}

// Standard dialog template, DWORD aligned. System font, DPI and keyboard navigation.
// Keep this on its own message loop so that the recognizer stays responsive.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn template() -> Vec<u32> {
    let style = WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | (DS_SETFONT | DS_CENTER) as u32;
    let mut v = vec![
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        7,
        0,
        0,
        296,
        232,
        0,
        0,
    ];
    v.extend(wide("自定义热词 · ouuutput"));
    v.push(9);
    v.extend(wide("Microsoft YaHei UI"));
    let mut add = |class: u16, id: i32, style: u32, rect: [u16; 4], text: &str| {
        if v.len() % 2 != 0 {
            v.push(0);
        }
        let st = WS_CHILD.0 | WS_VISIBLE.0 | style;
        v.extend([st as u16, (st >> 16) as u16, 0, 0]);
        v.extend(rect);
        v.extend([id as u16, 0xffff, class]);
        v.extend(wide(text));
        v.push(0);
    };
    const LABEL: u16 = 0x82;
    const EDIT: u16 = 0x81;
    const BUTTON: u16 = 0x80;
    let edit = WS_BORDER.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_AUTOVSCROLL) as u32;
    add(
        LABEL,
        -1,
        0,
        [10, 8, 276, 11],
        "最近两分钟的识别终稿（仅供对照，不会自动加入词库）",
    );
    add(
        EDIT,
        REFERENCE,
        edit | ES_READONLY as u32,
        [10, 21, 276, 31],
        "",
    );
    add(
        LABEL,
        -1,
        0,
        [10, 59, 276, 13],
        "输入正确写法（如 Claude、人名、术语），一行一个。下句生效。",
    );
    add(
        EDIT,
        WORDS,
        edit | WS_TABSTOP.0 | ES_WANTRETURN as u32,
        [10, 74, 276, 97],
        "",
    );
    add(
        LABEL,
        STATUS,
        0,
        [10, 177, 276, 22],
        "仅本机识别提示，不强制替换；最多 64 条。删行或清空后保存即可撤回。",
    );
    add(
        BUTTON,
        IDOK.0,
        WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
        [159, 203, 64, 19],
        "保存热词",
    );
    add(BUTTON, IDCANCEL.0, WS_TABSTOP.0, [229, 203, 57, 19], "取消");
    if v.len() % 2 != 0 {
        v.push(0);
    }
    v.chunks_exact(2)
        .map(|c| c[0] as u32 | ((c[1] as u32) << 16))
        .collect()
}

unsafe fn set_text(hwnd: HWND, id: i32, value: &str) {
    let _ = SetDlgItemTextW(hwnd, id, PCWSTR(wide(value).as_ptr()));
}

unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, l.0);
            // 'editor' lives on the thread's stack until DialogBox returns.
            let editor = &*(l.0 as *const Editor);
            set_text(hwnd, REFERENCE, &editor.reference);
            let text = editor
                .initial
                .as_deref()
                .unwrap_or("")
                .trim_start_matches('\u{feff}');
            set_text(hwnd, WORDS, &text.lines().collect::<Vec<_>>().join("\r\n"));
            1
        }
        WM_COMMAND if (w.0 & 0xffff) as i32 == IDOK.0 => {
            let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Editor;
            if state.is_null() {
                return 0;
            }
            let mut text = vec![0u16; 16_386];
            let n = GetDlgItemTextW(hwnd, WORDS, &mut text) as usize;
            let result = if n >= text.len() - 1 {
                Err("输入过长，请精简后保存。")
            } else {
                (*state).save(&String::from_utf16_lossy(&text[..n]))
            };
            match result {
                Ok(()) => {
                    let _ = EndDialog(hwnd, 1);
                }
                Err(message) => set_text(hwnd, STATUS, message),
            }
            1
        }
        WM_CLOSE | WM_COMMAND if msg == WM_CLOSE || (w.0 & 0xffff) as i32 == IDCANCEL.0 => {
            let _ = EndDialog(hwnd, 0);
            1
        }
        _ => 0,
    }
}

pub fn open(path: PathBuf, recent: Option<String>) {
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let thread = std::thread::Builder::new()
        .name("personal-words".into())
        .spawn(move || {
            let result = read(&path).map(|initial| {
                let editor = Editor {
                    path,
                    initial,
                    reference: recent.unwrap_or_else(|| "暂无可供对照的终稿".into()),
                };
                let spec = template();
                unsafe {
                    DialogBoxIndirectParamW(
                        HINSTANCE::default(),
                        spec.as_ptr().cast(),
                        HWND::default(),
                        Some(dialog),
                        LPARAM(&editor as *const Editor as isize),
                    )
                }
            });
            if matches!(result, Err(_) | Ok(-1)) {
                unsafe {
                    MessageBoxW(
                        HWND::default(),
                        windows::core::w!(
                            "无法打开词库。请检查 personal-words.txt 的大小、权限和 UTF-8 编码。"
                        ),
                        windows::core::w!("自定义热词 · ouuutput"),
                        MB_OK | MB_ICONERROR,
                    );
                }
            }
            OPEN.store(false, Ordering::SeqCst);
        });
    if thread.is_err() {
        OPEN.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_words_only() {
        assert_eq!(
            normalize(" \n ABC\nabc\n 语音输入  \r\n").unwrap(),
            "ABC\r\n语音输入"
        );
        assert_eq!(normalize("").unwrap(), "");
        for s in ["free:3", "bad/word", "abc # extra", "一", &"文".repeat(33)] {
            assert!(normalize(s).is_err());
        }
        assert!(normalize(&(0..65).map(|i| format!("tt{i}\n")).collect::<String>()).is_err());
    }
    #[test]
    fn edits_never_persist_the_reference_or_clobber_a_newer_copy() {
        let path = std::env::temp_dir().join(format!("ouuutput-words-{}.txt", std::process::id()));
        let e = Editor {
            path: path.clone(),
            initial: None,
            reference: "not in the file".into(),
        };
        assert!(!path.exists());
        e.save("词库").unwrap();
        assert!(e.save("覆盖").is_err());
        assert_eq!(read(&path).unwrap().unwrap(), "词库");
        let e = Editor {
            initial: read(&path).unwrap(),
            ..e
        };
        e.save("").unwrap();
        assert_eq!(read(&path).unwrap().unwrap(), "");
        fs::remove_file(path).unwrap();
    }
}

//! A rolling ASR hypothesis is not evidence of what a widget actually accepted.
//! Compare the focused editor, both selection endpoints, the owned text and its
//! surroundings before each edit. After an uncertain result NEVER replay the edit.
use anyhow::{ensure, Result};
use std::hash::{BuildHasher, RandomState};
use unicode_segmentation::UnicodeSegmentation;

#[cfg(windows)]
mod native;
#[cfg(windows)]
mod uia;

const LIMIT: usize = 8192; // UTF-16 units. Never fetch history or entire documents.

pub(crate) fn shared_prefix(a: &str, b: &str) -> usize {
    a.graphemes(true)
        .zip(b.graphemes(true))
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len())
        .sum()
}

pub(crate) fn valid(s: &str) -> bool {
    !s.chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        && s.encode_utf16().count() <= LIMIT
}

#[derive(Clone, PartialEq, Eq)]
struct Snapshot {
    left: String,
    selected: String,
    right: String,
}

impl Snapshot {
    fn caret(left: impl Into<String>, right: impl Into<String>) -> Self {
        Self {
            left: left.into(),
            selected: String::new(),
            right: right.into(),
        }
    }

    fn boundaries(&self, owned: &str) -> bool {
        let doc = format!("{}{}{}", self.left, owned, self.right);
        let start = self.left.len();
        let end = start + owned.len();
        let boundary = |p| p == doc.len() || doc.grapheme_indices(true).any(|(i, _)| i == p);
        boundary(start) && boundary(end) && doc.encode_utf16().count() <= LIMIT
    }
}

trait Editor {
    /// Must fail closed on changed focus/element identity, foreign composition,
    /// unreadable text, multiple selections, password or read-only state.
    fn read(&self) -> Result<Snapshot>;
    /// Select exactly the suffix of the previous hypothesis, never a preceding character.
    fn select(&self, previous: &Snapshot, tail: &str) -> Result<()>;
    /// Replace the verified selection, not by emulating Delete/Backspace.
    fn can_fit(&self, _units: usize) -> Result<()> {
        Ok(())
    }
    fn replace(&self, text: &str, epoch: u64, expected: &Snapshot) -> Result<()>;
    fn can_erase(&self) -> bool {
        false
    }
    fn delayed_echo(&self) -> bool {
        false
    }
}

pub(crate) struct Span {
    editor: Box<dyn Editor>,
    key: RandomState,
    sides: (u64, u64),
    epoch: u64,
    key_epoch: u64,
    owned: String,
    sealed: bool,
    leading_space: bool,
}

impl Span {
    #[cfg(windows)]
    pub(crate) fn capture(hwnd: isize, mode: crate::inject::KeyMode, epoch: u64) -> Result<Self> {
        ensure!(hwnd != 0, "没有可验证的焦点窗口");
        let editor: Box<dyn Editor> = if native::supports(hwnd) {
            Box::new(native::WinEdit::focused(hwnd)?)
        } else {
            Box::new(uia::AccessibleEdit::focused(hwnd, mode)?)
        };
        Self::from_editor(editor, epoch)
    }

    #[cfg(not(windows))]
    pub(crate) fn capture(_: isize, _: crate::inject::KeyMode, _: u64) -> Result<Self> {
        anyhow::bail!("此平台未提供编辑器回读")
    }

    fn from_editor(editor: Box<dyn Editor>, epoch: u64) -> Result<Self> {
        let s = editor.read()?;
        ensure!(epoch == crate::hotkey::user_epoch(), "检测到手工编辑");
        ensure!(
            s.selected.is_empty() && s.boundaries(""),
            "有选区或光标不在字素边界"
        );
        let key = RandomState::new();
        // Keep salted fingerprints instead of retaining somebody else's draft.
        let sides = (key.hash_one(&s.left), key.hash_one(&s.right));
        Ok(Self {
            editor,
            key,
            sides,
            epoch,
            key_epoch: crate::hotkey::key_epoch(),
            owned: String::new(),
            sealed: false,
            leading_space: s
                .left
                .chars()
                .next_back()
                .is_some_and(|x| !x.is_whitespace()),
        })
    }

    pub(crate) fn wants_space(&self) -> bool {
        self.leading_space
    }

    pub(crate) fn undoable(&self) -> bool {
        !self.sealed && self.editor.can_erase() && !self.owned.is_empty()
    }

    fn check_epoch(&self) -> Result<()> {
        ensure!(crate::hotkey::user_epoch() == self.epoch, "检测到手工编辑");
        Ok(())
    }

    fn baseline(&self) -> Result<Snapshot> {
        self.check_epoch()?;
        let current = self.editor.read()?;
        self.check_epoch()?;
        ensure!(current.selected.is_empty(), "请保留原光标，已取消本次改写");
        let Some(left) = current.left.strip_suffix(&self.owned) else {
            anyhow::bail!("上次写入已改变")
        };
        ensure!(
            (self.key.hash_one(left), self.key.hash_one(&current.right)) == self.sides,
            "目标文案或光标位置改变"
        );
        let original = Snapshot::caret(left, current.right);
        ensure!(original.boundaries(&self.owned), "目标字素边界改变");
        Ok(original)
    }

    pub(crate) fn revise(&mut self, next: &str) -> Result<()> {
        ensure!(!self.sealed, "本句已停止写入");
        // An API failure, timeout or wrong read-back may have applied part or
        // all of this operation. Never turn it into an append/retry.
        self.sealed = true;
        ensure!(valid(next), "存在控制符或过长文本");
        let base = self.baseline()?;
        ensure!(base.boundaries(next), "不能跨越原有字素边界");
        if self.owned != next {
            let total = base.left.encode_utf16().count()
                + base.right.encode_utf16().count()
                + next.encode_utf16().count();
            self.editor.can_fit(total)?;
            let mut cut = shared_prefix(&self.owned, next);
            // If replacement is a pure contraction and the provider cannot
            // delete, re-select one *owned* grapheme so the insert is nonempty.
            if cut == next.len() && !self.editor.can_erase() {
                cut = next
                    .grapheme_indices(true)
                    .next_back()
                    .map(|(pos, _)| pos)
                    .ok_or_else(|| anyhow::anyhow!("该控件不能安全清空"))?;
            }
            let tail = &self.owned[cut..];
            let mut verified = base.clone();
            verified.left.push_str(&self.owned[..cut]);
            verified.selected.push_str(tail);
            if !tail.is_empty() {
                let prior =
                    Snapshot::caret(format!("{}{}", base.left, self.owned), base.right.clone());
                self.check_epoch()?;
                self.editor.select(&prior, tail)?;
            }
            // Never modify a newly-created user selection, even within the same HWND.
            ensure!(self.editor.read()? == verified, "选区已改变，未提交");
            self.check_epoch()?;
            self.editor.replace(&next[cut..], self.epoch, &verified)?;
            let expected = Snapshot::caret(format!("{}{}", base.left, next), base.right);
            let start = std::time::Instant::now();
            loop {
                self.check_epoch()?;
                let observed = self.editor.read()?;
                if observed == expected {
                    break;
                }
                ensure!(
                    self.editor.delayed_echo() && start.elapsed().as_millis() < 160,
                    "控件回读与预期不符，已停止，未重复投递"
                );
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        }
        self.check_epoch()?;
        self.owned = next.to_owned();
        self.sealed = false;
        Ok(())
    }

    pub(crate) fn undo(&mut self, exact: &str) -> Result<()> {
        ensure!(
            self.undoable() && self.owned == exact,
            "没有可核验的撤回范围"
        );
        // The tray click itself is a physical input. Re-check the full field,
        // caret, exact owned suffix and HWND before allowing this single edit.
        self.epoch = crate::hotkey::user_epoch();
        ensure!(
            self.key_epoch == crate::hotkey::key_epoch(),
            "上次听写后有手工按键，不能撤回"
        );
        self.revise("")?;
        self.sealed = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[derive(Clone)]
    struct Field {
        value: Rc<RefCell<Snapshot>>,
        focused: Rc<Cell<bool>>,
        composing: Rc<Cell<bool>>,
        sabotage_selection: Rc<Cell<bool>>,
        swallow: Rc<Cell<bool>>,
        ambiguous: Rc<Cell<bool>>,
        commits: Rc<Cell<usize>>,
        trace: Rc<RefCell<Vec<serde_json::Value>>>,
        range_delete: bool,
    }
    impl Field {
        fn new(left: &str, right: &str) -> Self {
            Self {
                value: Rc::new(RefCell::new(Snapshot::caret(left, right))),
                focused: Rc::new(Cell::new(true)),
                composing: Rc::new(Cell::new(false)),
                sabotage_selection: Rc::default(),
                swallow: Rc::default(),
                ambiguous: Rc::default(),
                trace: Rc::default(),
                commits: Rc::default(),
                range_delete: false,
            }
        }
        fn bind(&self) -> Result<Span> {
            Span::from_editor(Box::new(self.clone()), crate::hotkey::user_epoch())
        }
    }
    impl Editor for Field {
        fn read(&self) -> Result<Snapshot> {
            ensure!(self.focused.get() && !self.composing.get(), "field changed");
            Ok(self.value.borrow().clone())
        }
        fn select(&self, prev: &Snapshot, tail: &str) -> Result<()> {
            let mut s = self.value.borrow_mut();
            assert!(*s == *prev);
            s.left = s.left.strip_suffix(tail).unwrap().into();
            s.selected = tail.into();
            if self.sabotage_selection.get() {
                s.selected.push_str("用户选区");
            }
            Ok(())
        }
        fn replace(&self, text: &str, epoch: u64, expected: &Snapshot) -> Result<()> {
            ensure!(
                crate::hotkey::user_epoch() == epoch && &self.read()? == expected,
                "stale selection"
            );
            self.trace.borrow_mut().push(
                serde_json::json!({"from":expected.left.encode_utf16().count(),
                "remove":expected.selected,"insert":text}),
            );
            self.commits.set(self.commits.get() + 1);
            if !self.swallow.get() {
                let mut s = self.value.borrow_mut();
                assert!(!text.is_empty() || self.range_delete);
                s.selected.clear();
                s.left.push_str(text);
            }
            ensure!(!self.ambiguous.get(), "ack lost");
            Ok(())
        }
        fn can_erase(&self) -> bool {
            self.range_delete
        }
    }

    #[test]
    fn grapheme_safe_common_prefix() {
        for (a, b, expected) in [
            ("a\u{301}", "a\u{300}", ""),
            ("前👨‍👩‍👧‍👦", "前👨‍💻", "前"),
            ("👍🏻 ok", "👍🏿 ok", ""),
            ("🇯🇵Tokyo", "🇯🇴Amman", ""),
            ("a\r\nb", "a\r\nc", "a\r\n"),
            ("中英混说API", "中英混说Apple", "中英混说A"),
        ] {
            assert_eq!(&a[..shared_prefix(a, b)], expected);
        }
    }

    #[test]
    fn rewrite_and_shorten_only_our_graphemes() {
        let field = Field::new("原文🙋🏼", "。原有右边");
        let mut span = field.bind().unwrap();
        for t in [
            "三点一",
            "三点一起",
            "三点一起 review 了",
            "3点一起 review 了",
            "3点一起 review",
            "3点一起 re",
            "3点",
            "3点🙋🏿",
            "3点🙋🏻",
            "明天好",
        ] {
            span.revise(t).unwrap();
            assert_eq!(field.value.borrow().left, format!("原文🙋🏼{t}"));
            assert_eq!(field.value.borrow().right, "。原有右边");
        }
        let count = field.commits.get();
        span.revise("明天好").unwrap();
        assert_eq!(count, field.commits.get());
        assert!(span.undo("明天好").is_err(), "no synthetic deletion");
    }

    #[test]
    fn rejects_partial_surrogate_clusters_and_control_inputs() {
        for bad in ["\u{301}x", "\r", "\n", "\t", "\u{8}", "\u{2028}", "\u{0}"] {
            let f = Field::new("e", "");
            let mut s = f.bind().unwrap();
            assert!(s.revise(bad).is_err());
            assert_eq!(f.commits.get(), 0);
        }
        assert!(Field::new("a", "\u{301}b").bind().is_err());
        assert!(Field::new(&"a".repeat(LIMIT + 1), "").bind().is_err());
    }

    #[test]
    fn selection_focus_ime_cursor_paste_and_external_changes_are_terminal() {
        for i in 0..8 {
            let f = Field::new("原文", "右边");
            let mut s = f.bind().unwrap();
            s.revise("词组").unwrap();
            match i {
                0 => f.focused.set(false),
                1 => f.composing.set(true),
                2 => f.value.borrow_mut().selected = "用户选区".into(),
                3 => f.value.borrow_mut().left = "原文词组用户粘贴".into(),
                4 => f.value.borrow_mut().left = "别处词组".into(),
                5 => f.value.borrow_mut().right = "改了后文".into(),
                6 => f.sabotage_selection.set(true),
                7 => f.value.borrow_mut().left = "原".into(),
                _ => unreachable!(),
            }
            assert!(s.revise("修改词组").is_err());
            f.focused.set(true);
            f.composing.set(false);
            assert!(s.revise("迟到最终版").is_err());
            assert_eq!(f.commits.get(), 1);
        }
        let f = Field::new("原文", "原尾");
        f.value.borrow_mut().selected = "禁止覆盖".into();
        assert!(f.bind().is_err());
        let f = Field::new("", "");
        f.composing.set(true);
        assert!(f.bind().is_err());
    }

    #[test]
    fn no_second_write_after_failure_or_lost_acknowledgement() {
        for swallow in [true, false] {
            let f = Field::new("", "");
            let mut s = f.bind().unwrap();
            f.swallow.set(swallow);
            f.ambiguous.set(!swallow);
            assert!(s.revise("一次").is_err());
            assert!(s.revise("一次，更正").is_err());
            assert_eq!(f.commits.get(), 1);
            assert_eq!(f.value.borrow().left, if swallow { "" } else { "一次" });
        }
    }

    #[test]
    fn new_sentence_only_undo_when_exact() {
        let mut f = Field::new("草稿", "后文");
        f.range_delete = true;
        let mut a = f.bind().unwrap();
        a.revise("春夏秋冬").unwrap();
        let mut b = f.bind().unwrap();
        b.revise("再见").unwrap();
        assert!(!a.undo("春夏秋冬").is_ok());
        assert!(b.undo("春夏秋冬再见").is_err());
        b.undo("再见").unwrap();
        assert!(b.undo("再见").is_err());
        assert_eq!(f.value.borrow().left, "草稿春夏秋冬");
        assert_eq!(f.value.borrow().right, "后文");
    }

    #[test]
    fn export_dom_replay_from_real_edit_transactions() {
        let left = "会议🦜：";
        let right = "｜保留尾注";
        let field = Field::new(left, right);
        let mut span = field.bind().unwrap();
        let mut trace = vec![];
        for next in [
            "三点一",
            "三点一起",
            "三点一起 review 啦",
            "3点一起 review 啦",
            "3点一起 review",
            "3点一起 review 👍🏼",
            "3点一起 review 👍🏿",
            "3点一起 review 👩🏾‍💻",
            "3点一起 review API",
            "明天3点一起 review API。",
        ] {
            span.revise(next).unwrap();
            let mut op = field.trace.borrow_mut().pop().unwrap();
            op["next"] = serde_json::json!(next);
            trace.push(op);
            assert_eq!(field.read().unwrap().left, format!("{left}{next}"));
            assert_eq!(field.read().unwrap().right, right);
        }
        // Optional local test evidence. Production never exports a focused field.
        if let Some(dest) = std::env::var_os("OUUUTPUT_TEST_TRACE") {
            std::fs::write(
                dest,
                serde_json::to_vec(&serde_json::json!({
                    "left":left,"right":right,"steps":trace
                }))
                .unwrap(),
            )
            .unwrap();
        }
    }

    #[test]
    fn undo_rejects_manually_retyped_identical_text() {
        let mut field = Field::new("原文", "后记");
        field.range_delete = true;
        let mut span = field.bind().unwrap();
        span.revise("相同文本").unwrap();
        span.key_epoch = span.key_epoch.wrapping_sub(1);
        assert!(span.undo("相同文本").is_err());
        assert_eq!(field.read().unwrap().left, "原文相同文本");
    }
}

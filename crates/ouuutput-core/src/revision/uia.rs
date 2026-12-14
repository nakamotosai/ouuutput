//! Optional edit-range support for Chromium, Electron and accessible text inputs.
//! Never read a document/page just because it contains an input. Limit queries
//! to a focused, enabled, non-password Edit exposing one exact TextPattern range.
use super::{native, Editor, Snapshot, LIMIT};
use crate::inject::{self, KeyMode};
use anyhow::{ensure, Result};
use windows::core::BSTR;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationTextEditPattern,
    IUIAutomationTextPattern, IUIAutomationTextRange, IUIAutomationValuePattern,
    TextPatternRangeEndpoint_End as End, TextPatternRangeEndpoint_Start as Start,
    UIA_EditControlTypeId, UIA_TextEditPatternId, UIA_TextPatternId, UIA_ValuePatternId,
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

pub(super) struct AccessibleEdit {
    hwnd: isize,
    mode: KeyMode,
    element: IUIAutomationElement,
    client: IUIAutomation2,
    // COM objects above must be dropped on this worker first.
    _apartment: Apartment,
}

impl AccessibleEdit {
    pub(super) fn focused(hwnd: isize, mode: KeyMode) -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let apartment = Apartment;
            let client: IUIAutomation2 =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            client.SetConnectionTimeout(150)?;
            client.SetTransactionTimeout(100)?;
            let element = client.GetFocusedElement()?;
            let field = Self {
                hwnd,
                mode,
                element,
                client,
                _apartment: apartment,
            };
            field.check()?;
            Ok(field)
        }
    }

    fn check(&self) -> Result<()> {
        ensure!(
            self.hwnd == inject::focused_window() && native::no_ime(self.hwnd),
            "焦点变化或输入法正在组字"
        );
        unsafe {
            let e = self.client.GetFocusedElement()?;
            ensure!(
                self.client.CompareElements(&e, &self.element)?.as_bool()
                    && e.CurrentControlType()? == UIA_EditControlTypeId
                    && e.CurrentHasKeyboardFocus()?.as_bool()
                    && e.CurrentIsEnabled()?.as_bool()
                    && !e.CurrentIsPassword()?.as_bool(),
                "无法核验当前输入框"
            );
            if let Ok(value) =
                e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            {
                ensure!(!value.CurrentIsReadOnly()?.as_bool(), "只读输入框");
            }
            if let Ok(edit) =
                e.GetCurrentPatternAs::<IUIAutomationTextEditPattern>(UIA_TextEditPatternId)
            {
                // A provider normally returns S_OK + null when not composing;
                // windows-rs maps null COM interfaces to E_POINTER.
                match edit.GetActiveComposition() {
                    Ok(_) => anyhow::bail!("其他输入法正在组字"),
                    Err(err) if err.code().0 == 0x80004003u32 as i32 || err.code().0 == 0 => (),
                    Err(_) => anyhow::bail!("无法核验当前组字状态"),
                }
            }
        }
        Ok(())
    }

    fn ranges(&self) -> Result<(IUIAutomationTextRange, IUIAutomationTextRange)> {
        self.check()?;
        ranges(&self.element)
    }
}

type Ranges = (IUIAutomationTextRange, IUIAutomationTextRange);
fn ranges(element: &IUIAutomationElement) -> Result<Ranges> {
    unsafe {
        let provider =
            element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)?;
        let selection = provider.GetSelection()?;
        ensure!(selection.Length()? == 1, "多选区或缺失光标");
        let sel = selection.GetElement(0)?;
        let doc = provider.DocumentRange()?;
        ensure!(
            doc.CompareEndpoints(Start, &sel, Start)? <= 0
                && doc.CompareEndpoints(End, &sel, End)? >= 0,
            "选区不属于当前输入框"
        );
        Ok((doc, sel))
    }
}

fn text(range: &IUIAutomationTextRange) -> Result<String> {
    let s = unsafe { range.GetText(LIMIT as i32 + 1)? };
    ensure!(s.len() <= LIMIT, "长文本不做自动改写");
    let v = String::from_utf16(s.as_wide())?;
    ensure!(!v.contains('\u{fffc}'), "含嵌入对象的富文本不自动改写");
    Ok(v)
}

fn snapshot((doc, sel): Ranges) -> Result<Snapshot> {
    unsafe {
        let left = doc.Clone()?;
        left.MoveEndpointByRange(End, &sel, Start)?;
        let right = doc.Clone()?;
        right.MoveEndpointByRange(Start, &sel, End)?;
        let s = Snapshot {
            left: text(&left)?,
            selected: text(&sel)?,
            right: text(&right)?,
        };
        ensure!(
            s.selected.is_empty() == (sel.CompareEndpoints(Start, &sel, End)? == 0),
            "选区长度不一致"
        );
        ensure!(
            format!("{}{}{}", s.left, s.selected, s.right) == text(&doc)?,
            "输入框回读不一致"
        );
        Ok(s)
    }
}

fn suffix(
    (left, caret): Ranges,
    previous: &Snapshot,
    tail: &str,
) -> Result<IUIAutomationTextRange> {
    unsafe {
        ensure!(
            caret.CompareEndpoints(Start, &caret, End)? == 0,
            "出现了新的选区"
        );
        left.MoveEndpointByRange(End, &caret, Start)?;
        ensure!(text(&left)? == previous.left, "光标已移动");
        // Search backwards FROM THE CARET, then demand an exact end match.
        // Never select a matching phrase elsewhere in the document.
        let range = left.FindText(&BSTR::from(tail), true, false)?;
        ensure!(
            range.CompareEndpoints(End, &caret, Start)? == 0 && text(&range)? == tail,
            "无法定位本人写入的末段"
        );
        Ok(range)
    }
}

impl Editor for AccessibleEdit {
    fn read(&self) -> Result<Snapshot> {
        snapshot(self.ranges()?)
    }
    fn select(&self, previous: &Snapshot, tail: &str) -> Result<()> {
        let range = suffix(self.ranges()?, previous, tail)?;
        self.check()?;
        unsafe {
            range.Select()?;
        }
        Ok(())
    }

    fn replace(&self, s: &str, epoch: u64, _expected: &Snapshot) -> Result<()> {
        // Do NOT use ValuePattern::SetValue (overwrites whole document) or
        // clipboard paste. The caller verified the selected suffix and will
        // verify its echo before allowing the next hypothesis.
        ensure!(!s.is_empty(), "此输入框不做空串删除");
        // Span already read back the selected text. Recheck focus / epoch after
        // that cross-process round trip, directly before dispatch.
        self.check()?;
        ensure!(
            crate::hotkey::user_epoch() == epoch && self.hwnd == inject::focused_window(),
            "输入状态已变化"
        );
        inject::type_text_with(self.mode, s, epoch)
    }
    fn delayed_echo(&self) -> bool {
        true
    }
}

// This probe is passed the HWND of a message-only test Edit, never the focused app.
// Deliberately has no code path to SendInput, PostMessage(WM_CHAR), or the clipboard.
#[cfg(test)]
pub(super) fn hidden_range_probe(hwnd: isize) -> Result<()> {
    use anyhow::Context;
    use windows::Win32::Foundation::HWND;
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let client: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        client.SetConnectionTimeout(500)?;
        client.SetTransactionTimeout(300)?;
        let element = client
            .ElementFromHandle(HWND(hwnd))
            .context("UIA: hidden Edit")?;
        let before =
            snapshot(ranges(&element).context("UIA: TextPattern")?).context("UIA: snapshot")?;
        ensure!(
            before.left == "API🦜三点一起 API"
                && before.right == "尾注"
                && before.selected.is_empty(),
            "UIA: invalid starting caret"
        );
        ensure!(
            suffix(ranges(&element)?, &before, "三点一起").is_err(),
            "UIA: wrong suffix"
        );
        let range =
            suffix(ranges(&element)?, &before, "一起 API").context("UIA: suffix selection")?;
        range.Select().context("UIA: range.Select")?;
        let after = snapshot(ranges(&element)?)?;
        ensure!(
            after.left == "API🦜三点" && after.right == "尾注" && after.selected == "一起 API",
            "UIA: wrong range"
        );
    }
    Ok(())
}

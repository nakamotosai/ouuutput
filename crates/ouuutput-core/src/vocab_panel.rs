//! Fluent personal-word editor. Reuses the tray palette and DirectWrite renderer.
//! Actual native single-line Edit controls retain system IME and caret behavior.
use super::*;
use crate::vocabulary::{self, Editor};
use std::path::PathBuf;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D as d;
use windows::Win32::Graphics::Direct2D::Common as dc;
use windows::Win32::Graphics::Gdi::HDC;

const CLASS: &str = "OuuutputVocabularyWnd";
const W: f32 = 384.0;
const H: f32 = 522.0;
const PER_PAGE: usize = 5;
const RAISE: u32 = 0x8000 + 31;
const WM_CLOSE: u32 = 0x10;
const WM_CTLCOLOREDIT: u32 = 0x133;
const WM_COMMAND: u32 = 0x111;
const WM_DPICHANGED: u32 = 0x02e0;
const WM_NCHITTEST: u32 = 0x84;
const WM_SETFONT: u32 = 0x30;
const WM_KEYDOWN: u32 = 0x100;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x10000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const ES_AUTOHSCROLL: u32 = 0x80;
const SWP_NOMOVE: u32 = 2;
const SWP_NOSIZE: u32 = 1;
const SWP_SHOWWINDOW: u32 = 0x40;
const SW_RESTORE: i32 = 9;
const HWND_NOTOPMOST: isize = -2;
static OPEN: AtomicBool = AtomicBool::new(false);
static HWND: AtomicIsize = AtomicIsize::new(0);

#[repr(C)]
struct Msg {
    hwnd: isize,
    msg: u32,
    wp: usize,
    lp: isize,
    time: u32,
    point: Point,
    private: u32,
}
#[repr(C)]
struct MonitorInfo {
    size: u32,
    monitor: RectI,
    work: RectI,
    flags: u32,
}
#[link(name = "user32")]
extern "system" {
    fn GetMessageW(msg: *mut Msg, h: isize, lo: u32, hi: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostQuitMessage(code: i32);
    fn GetClientRect(h: isize, r: *mut RectI) -> i32;
    fn InvalidateRect(h: isize, r: *const RectI, erase: i32) -> i32;
    fn SendMessageW(h: isize, msg: u32, wp: usize, lp: isize) -> isize;
    fn GetWindowTextW(h: isize, text: *mut u16, max: i32) -> i32;
    fn SetWindowTextW(h: isize, text: *const u16) -> i32;
    fn IsIconic(h: isize) -> i32;
    fn GetFocus() -> isize;
    fn ScreenToClient(h: isize, p: *mut Point) -> i32;
    fn MonitorFromPoint(p: Point, flags: u32) -> isize;
    fn GetMonitorInfoW(m: isize, info: *mut MonitorInfo) -> i32;
    fn SetWindowRgn(h: isize, r: isize, redraw: i32) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(color: u32) -> isize;
    fn SetTextColor(hdc: isize, color: u32) -> u32;
    fn SetBkColor(hdc: isize, color: u32) -> u32;
    fn CreateFontW(
        h: i32,
        w: i32,
        esc: i32,
        orient: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out: u32,
        clip: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> isize;
    fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, ew: i32, eh: i32) -> isize;
}
fn colorref(c: u32) -> u32 {
    ((c >> 16) & 255) | (c & 0xff00) | ((c & 255) << 16)
}
fn opaque(c: u32) -> u32 {
    c | 0xff000000
}
fn scaled(x: f32, s: f32) -> i32 {
    (x * s).round() as i32
}
fn rect(l: f32, t: f32, r: f32, b: f32) -> RectF {
    RectF { l, t, r, b }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Alias {
    source: String,
    // Exact prior target spelling is retained for legacy case variants. A
    // deliberate edit of the correct word changes the casing for all aliases.
    target: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Rule {
    Word { target: String, aliases: Vec<Alias> },
    Keep(String),
}
impl Rule {
    fn kind(&self) -> usize {
        match self {
            Self::Word { .. } => 0,
            Self::Keep(_) => 1,
        }
    }
    fn lines(&self) -> Vec<String> {
        match self {
            Self::Word { target, aliases } if aliases.is_empty() => vec![target.clone()],
            Self::Word { aliases, .. } => aliases
                .iter()
                .map(|a| format!("{} -> {}", a.source, a.target))
                .collect(),
            Self::Keep(v) => vec![format!("!{v}")],
        }
    }
    fn display_fields(&self) -> (String, String) {
        match self {
            Self::Word { target, aliases } => (
                target.clone(),
                aliases
                    .iter()
                    .map(|a| a.source.as_str())
                    .collect::<Vec<_>>()
                    .join("，"),
            ),
            Self::Keep(v) => (v.clone(), String::new()),
        }
    }
}
fn word_pos(rows: &[Rule], target: &str) -> Option<usize> {
    rows.iter()
        .position(|r| matches!(r,Rule::Word{target:t,..} if t==target))
}
fn merge_aliases(dst: &mut Vec<Alias>, src: Vec<Alias>) {
    for a in src {
        // A duplicate source to a different target (outside the same logical target)
        // is not silently merged. Editor.save/normalize rejects the conflict.
        if !dst.iter().any(|v| {
            vocabulary::match_key(&v.source) == vocabulary::match_key(&a.source)
                && v.target == a.target
        }) {
            dst.push(a);
        }
    }
}
fn parse_rows(normalized: &str) -> Vec<Rule> {
    let mut rows = Vec::new();
    for line in normalized.lines() {
        if let Some(v) = line.strip_prefix('!') {
            rows.push(Rule::Keep(v.into()));
            continue;
        }
        let (target, alias) = if let Some((source, target)) = line.split_once(" -> ") {
            (
                target,
                Some(Alias {
                    source: source.into(),
                    target: target.into(),
                }),
            )
        } else {
            (line, None)
        };
        if let Some(i) = word_pos(&rows, target) {
            if let Rule::Word {
                target: canonical,
                aliases,
            } = &mut rows[i]
            {
                if let Some(alias) = alias {
                    if aliases.is_empty() {
                        *canonical = target.into()
                    }
                    merge_aliases(aliases, vec![alias]);
                }
            }
        } else {
            rows.push(Rule::Word {
                target: target.into(),
                aliases: alias.into_iter().collect(),
            });
        }
    }
    rows
}
fn encode_rows(rules: &[Rule]) -> String {
    rules
        .iter()
        .flat_map(Rule::lines)
        .collect::<Vec<_>>()
        .join("\r\n")
}
fn alias_sources(input: &str) -> Result<Vec<String>, &'static str> {
    let mut out: Vec<String> = Vec::new();
    if input.trim().is_empty() {
        return Ok(out);
    }
    for s in input.split([',', '，', ';', '；']) {
        if s.trim().is_empty() {
            continue;
        }
        let v = vocabulary::term(s).ok_or("错误写法 2～64 字，支持 . + # - _。")?;
        if !out
            .iter()
            .any(|a| vocabulary::match_key(a) == vocabulary::match_key(&v))
        {
            out.push(v)
        }
    }
    Ok(out)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Close,
    Mode(usize),
    Save,
    Cancel,
    Edit(usize),
    Delete(usize),
    AliasDelete(usize),
    Prev,
    Next,
}
struct Model {
    editor: Editor,
    rules: Vec<Rule>,
    mode: usize,
    page: usize,
    alias_page: usize,
    editing: Option<usize>,
    status: String,
    error: bool,
}
impl Model {
    fn new(editor: Editor) -> Result<Self, &'static str> {
        let text = vocabulary::normalize(editor.initial.as_deref().unwrap_or(""))?;
        let rules = parse_rows(&text);
        let case_conflict = rules.iter().enumerate().any(|(i,r)| {
            if let Rule::Word{target,..}=r {
                rules[i+1..].iter().any(|other| matches!(other, Rule::Word{target:t,..} if t!=target && vocabulary::match_key(t)==vocabulary::match_key(target)))
            } else { false }
        });
        Ok(Self {
            editor,
            rules,
            mode: 0,
            page: 0,
            alias_page: 0,
            editing: None,
            status: if case_conflict {
                "旧词库有不同写法，请编辑或删除其中一条"
            } else {
                "正确词原样输出 · 错词可选"
            }
            .into(),
            error: case_conflict,
        })
    }
    fn indices(&self) -> Vec<usize> {
        self.rules
            .iter()
            .enumerate()
            .filter_map(|(i, r)| (r.kind() == self.mode).then_some(i))
            .collect()
    }
    fn pages(&self) -> usize {
        self.indices().len().div_ceil(PER_PAGE).max(1)
    }
    fn clamp(&mut self) {
        self.page = self.page.min(self.pages() - 1)
    }
    fn fail(&mut self, msg: &str) -> bool {
        self.error = true;
        self.status = msg.into();
        false
    }
    fn save(&mut self, candidate: Vec<Rule>) -> bool {
        match self.editor.save(&encode_rows(&candidate)) {
            Ok(()) => match vocabulary::read(&self.editor.path) {
                Ok(initial) => {
                    // The file is not rewritten on open: a legacy vocabulary is
                    // only canonically serialized after an explicit Save/Delete.
                    self.rules = parse_rows(initial.as_deref().unwrap_or(""));
                    self.editor.initial = initial;
                    self.editing = None;
                    self.clamp();
                    self.error = false;
                    self.status = "已保存 · 下一句话生效".into();
                    true
                }
                Err(_) => self.fail("已写入，但无法核验。请重新打开。"),
            },
            Err(e) => self.fail(if e.starts_with("每行") {
                "请填写 2～64 字，支持 . + # - _。"
            } else {
                e
            }),
        }
    }
    fn add(&mut self, a: String, b: String) -> bool {
        let Some(target) = vocabulary::term(&a) else {
            return self.fail(if self.mode == 0 {
                "正确词 2～64 字，支持 . + # - _。"
            } else {
                "保留短语 2～64 字，支持 . + # - _。"
            });
        };
        let mut next = self.rules.clone();
        if self.mode == 1 {
            if let Some(i) = self.editing {
                next[i] = Rule::Keep(target)
            } else {
                next.push(Rule::Keep(target))
            }
            if self.save(next) {
                self.page = self.pages() - 1;
                return true;
            } else {
                return false;
            }
        }
        let sources = match alias_sources(&b) {
            Ok(v) => v,
            Err(e) => return self.fail(e),
        };
        // Existing entry edits replace its aliases, with an empty optional
        // field turning it into a plain hotword. New additions to the same
        // correct word MERGE aliases rather than requiring a duplicate row.
        let prior = self.editing.and_then(|i| match &self.rules[i] {
            Rule::Word { target, aliases } => Some((target.clone(), aliases.clone())),
            _ => None,
        });
        let mut aliases = Vec::new();
        for source in sources {
            let exact = prior.as_ref().and_then(|(old, original)| {
                (old == &target)
                    .then(|| {
                        original
                            .iter()
                            .find(|a| a.source.eq_ignore_ascii_case(&source))
                    })
                    .flatten()
            });
            aliases.push(Alias {
                source,
                target: exact
                    .map(|a| a.target.clone())
                    .unwrap_or_else(|| target.clone()),
            });
        }
        let edit_index = self.editing;
        if let Some(i) = edit_index {
            next.remove(i);
        }
        // The correct field is the single source of exact spelling. A
        // conflicting case/spacing variant needs a deliberate edit of that row.
        if next.iter().any(|r| matches!(r, Rule::Word{target:t,..} if t!=&target && vocabulary::match_key(t)==vocabulary::match_key(&target))) {
            return self.fail("已有不同大小写或空格写法，请编辑原词以更改。");
        }
        if let Some(i) = word_pos(&next, &target) {
            if let Rule::Word { aliases: dst, .. } = &mut next[i] {
                if edit_index.is_none() {
                    if aliases.is_empty()
                        || aliases.iter().all(|a| {
                            dst.iter().any(|v| {
                                vocabulary::match_key(&v.source) == vocabulary::match_key(&a.source)
                                    && v.target == a.target
                            })
                        })
                    {
                        self.error = false;
                        self.status = "该热词已存在，无需重复输入。".into();
                        self.page =
                            self.indices().iter().position(|v| *v == i).unwrap_or(0) / PER_PAGE;
                        return true;
                    }
                }
                // When merging an explicitly renamed record, the exact spelling
                // on each previously saved alias remains intact.
                merge_aliases(dst, aliases);
            }
        } else {
            let i = edit_index.unwrap_or(next.len()).min(next.len());
            next.insert(
                i,
                Rule::Word {
                    target: target.clone(),
                    aliases,
                },
            );
        }
        if self.save(next) {
            if let Some(i) = word_pos(&self.rules, &target) {
                self.page = self.indices().iter().position(|v| *v == i).unwrap_or(0) / PER_PAGE;
            }
            if target
                .chars()
                .any(|c| ('\u{3041}'..='\u{30fa}').contains(&c))
            {
                self.status = "已保存 · 假名无法原生加权，可设纠错".into();
            }
            return true;
        }
        false
    }
}
fn hit_regions(m: &Model, draft: Option<&[String]>) -> Vec<(RectF, Hit)> {
    let mut out = vec![(rect(W - 43., 15., W - 14., 43.), Hit::Close)];
    for i in 0..2 {
        let x = 15. + (W - 30.) / 2. * i as f32;
        out.push((rect(x, 64., x + (W - 30.) / 2. - 4., 95.), Hit::Mode(i)));
    }
    if m.editing.is_some() {
        out.push((rect(W - 173., 190., W - 111., 219.), Hit::Cancel));
    }
    out.push((rect(W - 104., 190., W - 22., 219.), Hit::Save));
    if let Some(aliases) = draft {
        let pages = aliases.len().div_ceil(PER_PAGE).max(1);
        let page = m.alias_page.min(pages - 1);
        for (line, i) in (0..aliases.len())
            .skip(page * PER_PAGE)
            .take(PER_PAGE)
            .enumerate()
        {
            let y = 264. + line as f32 * 40.;
            out.push((rect(W - 78., y + 5., W - 21., y + 31.), Hit::AliasDelete(i)));
        }
        if pages > 1 {
            out.push((rect(15., 470., 62., 496.), Hit::Prev));
            out.push((rect(W - 62., 470., W - 15., 496.), Hit::Next));
        }
        return out;
    }
    for (line, &i) in m
        .indices()
        .iter()
        .skip(m.page * PER_PAGE)
        .take(PER_PAGE)
        .enumerate()
    {
        let y = 264. + line as f32 * 40.;
        out.push((rect(W - 99., y + 5., W - 60., y + 31.), Hit::Edit(i)));
        out.push((rect(W - 57., y + 5., W - 21., y + 31.), Hit::Delete(i)));
    }
    if m.pages() > 1 {
        out.push((rect(15., 470., 62., 496.), Hit::Prev));
        out.push((rect(W - 62., 470., W - 15., 496.), Hit::Next));
    }
    out
}
struct State {
    model: Model,
    render: MenuState,
    edit: [isize; 2],
    font: isize,
    brush: isize,
    scale: f32,
    dark: bool,
    hover: Option<Hit>,
    hits: Vec<(RectF, Hit)>,
}
impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            if self.font != 0 {
                DeleteObject(self.font);
            }
            if self.brush != 0 {
                DeleteObject(self.brush);
            }
        }
    }
}
thread_local! {static EDITOR_STATE:RefCell<Option<State>>=const{RefCell::new(None)};}

fn work_area() -> RectI {
    unsafe {
        let mut p = Point::default();
        GetCursorPos(&mut p);
        work_area_at(p)
    }
}
fn work_area_at(p: Point) -> RectI {
    unsafe {
        let m = MonitorFromPoint(p, 2);
        let mut i = MonitorInfo {
            size: std::mem::size_of::<MonitorInfo>() as u32,
            monitor: RectI::default(),
            work: RectI::default(),
            flags: 0,
        };
        if m != 0 && GetMonitorInfoW(m, &mut i) != 0 {
            i.work
        } else {
            let mut w = RectI::default();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut w as *mut RectI).cast(), 0);
            w
        }
    }
}
fn fit_scale(dpi: u32, work: RectI) -> f32 {
    (dpi.max(96) as f32 / 96.0)
        .min((work.right - work.left - 20).max(1) as f32 / W)
        .min((work.bottom - work.top - 20).max(1) as f32 / H)
}
unsafe fn rounded_region(hwnd: isize, ww: i32, hh: i32, s: f32) {
    let region = CreateRoundRectRgn(0, 0, ww + 1, hh + 1, scaled(24., s), scaled(24., s));
    if region != 0 && SetWindowRgn(hwnd, region, 1) == 0 {
        DeleteObject(region);
    }
}
unsafe fn move_inputs(st: &mut State) {
    let s = st.scale;
    let dual = st.model.mode == 0;
    let a = if dual {
        rect(26., 151., 172., 174.)
    } else {
        rect(26., 151., W - 26., 174.)
    };
    let b = rect(202., 151., W - 26., 174.);
    for (idx, r) in [a, b].into_iter().enumerate() {
        let h = st.edit[idx];
        if h != 0 {
            SetWindowPos(
                h,
                0,
                scaled(r.l, s),
                scaled(r.t, s),
                scaled(r.r - r.l, s),
                scaled(r.b - r.t, s),
                0x14,
            );
            ShowWindow(h, if idx == 0 || dual { SW_SHOW } else { SW_HIDE });
            let cue = wide(if idx == 0 {
                if dual {
                    "例如 AGENTS.md"
                } else {
                    "例如 cloud storage"
                }
            } else {
                "例如 agents md"
            });
            SendMessageW(h, 0x1501, 0, cue.as_ptr() as isize);
        }
    }
    let new = CreateFontW(
        -scaled(14., s),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        wide("Microsoft YaHei UI").as_ptr(),
    );
    if new != 0 {
        for e in st.edit {
            if e != 0 {
                SendMessageW(e, WM_SETFONT, new as usize, 1);
            }
        }
        if st.font != 0 {
            DeleteObject(st.font);
        }
        st.font = new;
    }
}
unsafe fn clear(st: &mut State) {
    for e in st.edit {
        SetWindowTextW(e, wide("").as_ptr());
    }
    st.model.editing = None;
    st.model.alias_page = 0;
}
unsafe fn edit_text(h: isize) -> String {
    let mut b = vec![0u16; 4160];
    let n = GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&b[..n])
}
unsafe fn action(hwnd: isize, hit: Hit) {
    EDITOR_STATE.with(|slot| {
        let mut state = slot.borrow_mut();
        let Some(st) = state.as_mut() else { return };
        match hit {
            Hit::Close => {} // destroy after releasing the borrow
            Hit::Mode(mode) => {
                st.model.mode = mode;
                st.model.page = 0;
                st.model.error = false;
                st.model.status = match mode {
                    0 => "正确词原样输出 · 错词可选",
                    _ => "这些短语保留原样，不参与强制纠错。",
                }
                .into();
                clear(st);
                move_inputs(st);
            }
            Hit::Save => {
                if st.model.add(edit_text(st.edit[0]), edit_text(st.edit[1])) {
                    clear(st);
                }
            }
            Hit::Cancel => {
                clear(st);
                st.model.status = "已取消修改。".into();
                st.model.error = false;
            }
            Hit::Edit(i) => {
                if let Some(r) = st.model.rules.get(i).cloned() {
                    st.model.editing = Some(i);
                    st.model.alias_page = 0;
                    let (a, b) = r.display_fields();
                    SetWindowTextW(st.edit[0], wide(&a).as_ptr());
                    SetWindowTextW(st.edit[1], wide(&b).as_ptr());
                    SetFocus(st.edit[0]);
                    st.model.status = "修改后点击保存。".into();
                    st.model.error = false;
                }
            }
            Hit::Delete(i) => {
                let mut next = st.model.rules.clone();
                if i < next.len() {
                    next.remove(i);
                    if st.model.save(next) {
                        clear(st);
                        st.model.status = "已删除 · 下一句话生效".into();
                    }
                }
            }
            Hit::AliasDelete(i) => {
                if let Ok(mut list) = alias_sources(&edit_text(st.edit[1])) {
                    if i < list.len() {
                        list.remove(i);
                        SetWindowTextW(st.edit[1], wide(&list.join("，")).as_ptr());
                        st.model.alias_page = st
                            .model
                            .alias_page
                            .min(list.len().div_ceil(PER_PAGE).max(1) - 1);
                        st.model.error = false;
                        st.model.status = "已移除该错词 · 保存修改后生效".into();
                    }
                }
            }
            Hit::Prev => {
                if st.model.mode == 0 && st.model.editing.is_some() {
                    st.model.alias_page = st.model.alias_page.saturating_sub(1);
                } else {
                    st.model.page = st.model.page.saturating_sub(1);
                }
            }
            Hit::Next => {
                if st.model.mode == 0 && st.model.editing.is_some() {
                    let pages = alias_sources(&edit_text(st.edit[1]))
                        .unwrap_or_default()
                        .len()
                        .div_ceil(PER_PAGE)
                        .max(1);
                    st.model.alias_page = (st.model.alias_page + 1).min(pages - 1);
                } else {
                    st.model.page = (st.model.page + 1).min(st.model.pages() - 1);
                }
            }
        }
    });
    if hit == Hit::Close {
        DestroyWindow(hwnd);
    } else {
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}
struct Paint<'a> {
    target: &'a d::ID2D1RenderTarget,
    dw: &'a windows::Win32::Graphics::DirectWrite::IDWriteFactory,
    s: f32,
    pal: Palette,
}
impl Paint<'_> {
    fn rr(&self, r: RectF) -> dc::D2D_RECT_F {
        dc::D2D_RECT_F {
            left: r.l * self.s,
            top: r.t * self.s,
            right: r.r * self.s,
            bottom: r.b * self.s,
        }
    }
    unsafe fn box_(&self, r: RectF, radius: f32, fill: u32, border: Option<u32>) {
        let rr = d::D2D1_ROUNDED_RECT {
            rect: self.rr(r),
            radiusX: radius * self.s,
            radiusY: radius * self.s,
        };
        if let Some(b) = solid_brush(self.target, &argb(fill), "words_fill") {
            self.target.FillRoundedRectangle(&rr, &b);
        }
        if let Some(c) = border {
            if let Some(b) = solid_brush(self.target, &argb(c), "words_border") {
                self.target.DrawRoundedRectangle(&rr, &b, self.s, None);
            }
        }
    }
    unsafe fn txt(&self, r: RectF, t: &str, size: f32, bold: bool, col: u32, align: Align) {
        draw_text_line(
            self.target,
            self.dw,
            self.rr(r),
            t,
            size * self.s,
            bold,
            argb(col),
            align,
        );
    }
    unsafe fn button(
        &self,
        hits: &mut Vec<(RectF, Hit)>,
        r: RectF,
        h: Hit,
        t: &str,
        hover: Option<Hit>,
        primary: bool,
        danger: bool,
    ) {
        let active = hover == Some(h);
        let bg = if primary {
            self.pal.accent
        } else if danger {
            self.pal.danger_soft
        } else if active {
            self.pal.hover
        } else {
            self.pal.card
        };
        self.box_(
            r,
            6.,
            bg,
            if primary {
                None
            } else {
                Some(self.pal.card_border)
            },
        );
        self.txt(
            r,
            t,
            11.8,
            primary,
            if primary {
                self.pal.accent_ink
            } else if danger {
                self.pal.danger
            } else {
                self.pal.ink
            },
            Align::Center,
        );
        hits.push((r, h));
    }
}
fn short(s: &str, n: usize) -> String {
    let mut v = s.chars().take(n).collect::<String>();
    if s.chars().count() > n {
        v.push('…');
    }
    v
}
unsafe fn paint(hwnd: isize, hdc: isize) {
    EDITOR_STATE.with(|slot| {
        let mut opt = slot.borrow_mut();
        let Some(st) = opt.as_mut() else { return };
        if !ensure_rt(&mut st.render) {
            return;
        }
        let mut cr = RectI::default();
        GetClientRect(hwnd, &mut cr);
        let r = RECT {
            left: 0,
            top: 0,
            right: cr.right,
            bottom: cr.bottom,
        };
        let Some(rt) = st.render.rt.as_ref() else {
            return;
        };
        if rt.rt.BindDC(HDC(hdc), &r).is_err() {
            st.render.rt = None;
            return;
        }
        let p = Paint {
            target: &rt.target,
            dw: &rt.dw_factory,
            s: st.scale,
            pal: palette(st.dark),
        };
        let c = &p.pal;
        let h = st.hover;
        let mut hits = Vec::new();
        p.target.BeginDraw();
        p.target.Clear(Some(&argb(opaque(c.panel))));
        p.box_(
            rect(1., 1., W - 1., H - 1.),
            12.,
            opaque(c.panel),
            Some(c.panel_border),
        );
        p.box_(rect(15., 15., 43., 43.), 8., c.accent, None);
        p.txt(
            rect(15., 15., 43., 43.),
            "词",
            16.,
            true,
            c.accent_ink,
            Align::Center,
        );
        p.txt(
            rect(53., 11., W - 52., 34.),
            "自定义热词",
            17.,
            true,
            c.ink,
            Align::Left,
        );
        p.txt(
            rect(53., 34., W - 52., 49.),
            "让语音输入更懂你的词",
            11.2,
            false,
            c.muted,
            Align::Left,
        );
        p.button(
            &mut hits,
            rect(W - 43., 15., W - 14., 43.),
            Hit::Close,
            "×",
            h,
            false,
            false,
        );
        for (i, label) in ["自定义热词", "保留原词"].into_iter().enumerate() {
            let x = 15. + (W - 30.) / 2. * i as f32;
            let r = rect(x, 64., x + (W - 30.) / 2. - 4., 95.);
            p.button(
                &mut hits,
                r,
                Hit::Mode(i),
                label,
                h,
                st.model.mode == i,
                false,
            );
        }
        p.box_(
            rect(15., 106., W - 15., 228.),
            9.,
            c.card,
            Some(c.card_border),
        );
        let dual = st.model.mode == 0;
        p.txt(
            rect(23., 113., W - 23., 137.),
            if dual {
                "正确词按填写的拼写输出"
            } else {
                "不希望被自动改写的短语"
            },
            12.8,
            true,
            c.ink,
            Align::Left,
        );
        p.txt(
            rect(24., 134., 180., 149.),
            if dual {
                "正确词语（原样输出）"
            } else {
                "保留短语"
            },
            11.,
            false,
            c.muted,
            Align::Left,
        );
        if dual {
            p.txt(
                rect(200., 134., W - 23., 149.),
                "识别错误（可选）",
                11.,
                false,
                c.muted,
                Align::Left,
            );
        }
        let input = if st.dark { 0xff303238 } else { 0xffffffff };
        p.box_(
            if dual {
                rect(22., 147., 178., 181.)
            } else {
                rect(22., 147., W - 22., 181.)
            },
            6.,
            input,
            Some(c.card_border),
        );
        if dual {
            p.txt(
                rect(179., 147., 196., 181.),
                "＋",
                15.,
                true,
                c.accent,
                Align::Center,
            );
            p.box_(
                rect(198., 147., W - 22., 181.),
                6.,
                input,
                Some(c.card_border),
            );
        }
        if dual && st.model.editing.is_none() {
            p.txt(
                rect(24., 190., W - 111., 219.),
                "可继承已设置错词 · 支持 . + # - _",
                10.0,
                false,
                c.muted,
                Align::Left,
            );
        }
        if st.model.editing.is_some() {
            p.button(
                &mut hits,
                rect(W - 173., 190., W - 111., 219.),
                Hit::Cancel,
                "取消",
                h,
                false,
                false,
            );
        }
        p.button(
            &mut hits,
            rect(W - 104., 190., W - 22., 219.),
            Hit::Save,
            if st.model.editing.is_some() {
                "保存修改"
            } else {
                "＋ 添加"
            },
            h,
            true,
            false,
        );
        if dual && st.model.editing.is_some() {
            let raw = edit_text(st.edit[1]);
            let draft = alias_sources(&raw);
            let invalid = draft.is_err();
            let list = draft.unwrap_or_default();
            let pages = list.len().div_ceil(PER_PAGE).max(1);
            let page = st.model.alias_page.min(pages - 1);
            p.txt(
                rect(15., 237., W - 15., 258.),
                &format!("关联的错误写法 · {} 项（修改后保存）", list.len()),
                12.,
                true,
                c.ink,
                Align::Left,
            );
            if list.is_empty() {
                p.box_(
                    rect(15., 264., W - 15., 320.),
                    9.,
                    c.card,
                    Some(c.card_border),
                );
                p.txt(
                    rect(22., 266., W - 22., 317.),
                    if invalid {
                        "请检查上方错误写法的格式。"
                    } else {
                        "暂无错词 · 正确词仍会优先识别"
                    },
                    12.,
                    false,
                    c.muted,
                    Align::Center,
                );
            }
            for (line, (i, a)) in list
                .iter()
                .enumerate()
                .skip(page * PER_PAGE)
                .take(PER_PAGE)
                .enumerate()
            {
                let y = 264. + line as f32 * 40.;
                p.box_(
                    rect(15., y, W - 15., y + 36.),
                    7.,
                    c.card,
                    Some(c.card_border),
                );
                p.txt(
                    rect(24., y + 1., W - 85., y + 35.),
                    &short(a, 35),
                    12.3,
                    true,
                    c.ink,
                    Align::Left,
                );
                p.button(
                    &mut hits,
                    rect(W - 78., y + 5., W - 21., y + 31.),
                    Hit::AliasDelete(i),
                    "移除",
                    h,
                    false,
                    true,
                );
            }
            if pages > 1 {
                p.button(
                    &mut hits,
                    rect(15., 470., 62., 496.),
                    Hit::Prev,
                    "上一页",
                    h,
                    false,
                    false,
                );
                p.txt(
                    rect(65., 470., W - 65., 496.),
                    &format!("{} / {}", page + 1, pages),
                    11.,
                    false,
                    c.muted,
                    Align::Center,
                );
                p.button(
                    &mut hits,
                    rect(W - 62., 470., W - 15., 496.),
                    Hit::Next,
                    "下一页",
                    h,
                    false,
                    false,
                );
            }
        } else {
            p.txt(
                rect(15., 237., W - 15., 258.),
                &format!("已保存 · {} 项", st.model.indices().len()),
                12.5,
                true,
                c.ink,
                Align::Left,
            );
            let ids = st.model.indices();
            let start = st.model.page * PER_PAGE;
            if ids.is_empty() {
                p.box_(
                    rect(15., 264., W - 15., 320.),
                    9.,
                    c.card,
                    Some(c.card_border),
                );
                p.txt(
                    rect(22., 266., W - 22., 317.),
                    "还没有设置，先在上方添加一条。",
                    12.,
                    false,
                    c.muted,
                    Align::Center,
                );
            }
            for (line, &i) in ids.iter().skip(start).take(PER_PAGE).enumerate() {
                let y = 264. + line as f32 * 40.;
                p.box_(
                    rect(15., y, W - 15., y + 36.),
                    7.,
                    c.card,
                    Some(c.card_border),
                );
                match &st.model.rules[i] {
                    Rule::Word { target, aliases } => {
                        p.txt(
                            rect(24., y + 1., W - 104., y + 20.),
                            &short(target, 26),
                            12.3,
                            true,
                            c.ink,
                            Align::Left,
                        );
                        let detail = if aliases.is_empty() {
                            "仅优先识别".into()
                        } else {
                            let list = aliases
                                .iter()
                                .map(|a| a.source.as_str())
                                .collect::<Vec<_>>()
                                .join("、");
                            format!("{} 个纠错 · {}", aliases.len(), list)
                        };
                        p.txt(
                            rect(24., y + 19., W - 104., y + 35.),
                            &short(&detail, 29),
                            10.5,
                            false,
                            c.muted,
                            Align::Left,
                        );
                    }
                    Rule::Keep(a) => p.txt(
                        rect(24., y + 1., W - 103., y + 35.),
                        &short(a, 28),
                        12.,
                        true,
                        c.ink,
                        Align::Left,
                    ),
                }
                p.button(
                    &mut hits,
                    rect(W - 99., y + 5., W - 60., y + 31.),
                    Hit::Edit(i),
                    "编辑",
                    h,
                    false,
                    false,
                );
                p.button(
                    &mut hits,
                    rect(W - 57., y + 5., W - 21., y + 31.),
                    Hit::Delete(i),
                    "删除",
                    h,
                    false,
                    true,
                );
            }
            if st.model.pages() > 1 {
                p.button(
                    &mut hits,
                    rect(15., 470., 62., 496.),
                    Hit::Prev,
                    "上一页",
                    h,
                    false,
                    false,
                );
                p.txt(
                    rect(65., 470., W - 65., 496.),
                    &format!("{} / {}", st.model.page + 1, st.model.pages()),
                    11.,
                    false,
                    c.muted,
                    Align::Center,
                );
                p.button(
                    &mut hits,
                    rect(W - 62., 470., W - 15., 496.),
                    Hit::Next,
                    "下一页",
                    h,
                    false,
                    false,
                );
            }
        }
        p.txt(
            rect(16., 497., W - 16., 520.),
            &short(&st.model.status, 35),
            11.,
            false,
            if st.model.error { c.danger } else { c.muted },
            Align::Left,
        );
        let _ = p.target.EndDraw(None, None);
        st.hits = hits;
    });
}
unsafe fn raise(hwnd: isize) {
    ShowWindow(
        hwnd,
        if IsIconic(hwnd) != 0 {
            SW_RESTORE
        } else {
            SW_SHOW
        },
    );
    ShowWindow(hwnd, SW_SHOW);
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
    );
    SetForegroundWindow(hwnd);
    SetWindowPos(
        hwnd,
        HWND_NOTOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
    );
}
unsafe extern "system" fn proc(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize {
    match msg {
        WM_ERASEBKGND => 1,
        WM_COMMAND if (wp >> 16) == 0x300 => {
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_PAINT => {
            let mut ps: PaintStruct = std::mem::zeroed();
            if BeginPaint(hwnd, &mut ps) != 0 {
                paint(hwnd, ps.hdc);
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_CTLCOLOREDIT => EDITOR_STATE.with(|slot| {
            if let Ok(s) = slot.try_borrow() {
                if let Some(st) = s.as_ref() {
                    let p = palette(st.dark);
                    SetTextColor(wp as isize, colorref(p.ink));
                    SetBkColor(
                        wp as isize,
                        colorref(if st.dark { 0xff303238 } else { 0xffffffff }),
                    );
                    return st.brush;
                }
            }
            0
        }),
        WM_MOUSEMOVE | WM_LBUTTONUP => {
            let h = EDITOR_STATE.with(|slot| {
                let st = slot.borrow();
                let Some(st) = st.as_ref() else { return None };
                let x = (lp as i16) as f32 / st.scale;
                let y = ((lp >> 16) as i16) as f32 / st.scale;
                let draft = if st.model.mode == 0 && st.model.editing.is_some() {
                    Some(alias_sources(&edit_text(st.edit[1])).unwrap_or_default())
                } else {
                    None
                };
                hit_regions(&st.model, draft.as_deref())
                    .iter()
                    .find_map(|(r, h)| r.contains(x, y).then_some(*h))
            });
            if msg == WM_LBUTTONUP {
                if let Some(hit) = h {
                    action(hwnd, hit);
                }
            } else {
                EDITOR_STATE.with(|slot| {
                    if let Some(st) = slot.borrow_mut().as_mut() {
                        if st.hover != h {
                            st.hover = h;
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                });
            }
            0
        }
        RAISE => {
            raise(hwnd);
            0
        }
        WM_NCHITTEST => {
            let mut p = Point {
                x: (lp as i16) as i32,
                y: ((lp >> 16) as i16) as i32,
            };
            ScreenToClient(hwnd, &mut p);
            let caption = EDITOR_STATE.with(|slot| {
                slot.try_borrow()
                    .ok()
                    .and_then(|s| {
                        s.as_ref().map(|st| {
                            p.y >= 0
                                && p.y < scaled(53., st.scale)
                                && p.x < scaled(W - 46., st.scale)
                        })
                    })
                    .unwrap_or(false)
            });
            if caption {
                2
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_DPICHANGED => {
            // Re-fit our logical dp layout if the user drags to a different-DPI monitor.
            if lp == 0 {
                return 0;
            }
            let suggested = &*(lp as *const RectI);
            let wa = work_area_at(Point {
                x: (suggested.left + suggested.right) / 2,
                y: (suggested.top + suggested.bottom) / 2,
            });
            let s = fit_scale((wp & 0xffff) as u32, wa);
            let ww = scaled(W, s);
            let hh = scaled(H, s);
            let x = suggested.left.clamp(wa.left, (wa.right - ww).max(wa.left));
            let y = suggested.top.clamp(wa.top, (wa.bottom - hh).max(wa.top));
            let ready = EDITOR_STATE.with(|slot| {
                if let Ok(mut opt) = slot.try_borrow_mut() {
                    if let Some(st) = opt.as_mut() {
                        st.scale = s;
                        move_inputs(st);
                        return true;
                    }
                }
                false
            });
            if ready {
                SetWindowPos(hwnd, 0, x, y, ww, hh, 0x14);
                rounded_region(hwnd, ww, hh, s);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            HWND.store(0, Ordering::SeqCst);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub(crate) fn open(path: PathBuf) {
    if OPEN.swap(true, Ordering::SeqCst) {
        let h = HWND.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                PostMessageW(h, RAISE, 0, 0);
            }
        }
        return;
    }
    if std::thread::Builder::new()
        .name("personal-words-fluent".into())
        .spawn(move || {
            if let Err(e) = run(path) {
                eprintln!("[ouuutput][vocabulary] {e}");
            }
            HWND.store(0, Ordering::SeqCst);
            OPEN.store(false, Ordering::SeqCst);
        })
        .is_err()
    {
        OPEN.store(false, Ordering::SeqCst);
    }
}
fn run(path: PathBuf) -> Result<(), String> {
    let initial = vocabulary::read(&path).map_err(|e| e.to_string())?;
    let model = Model::new(Editor {
        path,
        initial,
        #[cfg(test)]
        reference: String::new(),
    })
    .map_err(str::to_owned)?;
    let dark = system_is_dark();
    unsafe {
        let cls = wide(CLASS);
        let inst = GetModuleHandleW(ptr::null());
        let wc = WndClassW {
            style: 0x20000,
            lpfn_wnd_proc: Some(proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: inst,
            h_icon: 0,
            h_cursor: LoadCursorW(0, 32512),
            hbr_background: 0,
            menu_name: ptr::null(),
            class_name: cls.as_ptr(),
        };
        RegisterClassW(&wc);
        let wa = work_area();
        let mut dpi = 96;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            cls.as_ptr(),
            wide("自定义热词 · ouuutput").as_ptr(),
            WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
            wa.left + 20,
            wa.top + 20,
            10,
            10,
            0,
            0,
            inst,
            0,
        );
        if hwnd == 0 {
            return Err("cannot create editor window".into());
        }
        HWND.store(hwnd, Ordering::SeqCst);
        let actual = GetDpiForWindow(hwnd);
        if actual > 0 {
            dpi = actual
        }
        let s = fit_scale(dpi, wa);
        let ww = scaled(W, s);
        let hh = scaled(H, s);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            wa.left + (wa.right - wa.left - ww) / 2,
            wa.top + (wa.bottom - wa.top - hh) / 2,
            ww,
            hh,
            SWP_NOACTIVATE,
        );
        rounded_region(hwnd, ww, hh, s);
        let mut st = State {
            model,
            render: MenuState::new(),
            edit: [0; 2],
            font: 0,
            brush: CreateSolidBrush(colorref(if dark { 0xff303238 } else { 0xffffffff })),
            scale: s,
            dark,
            hover: None,
            hits: vec![],
        };
        for i in 0..2 {
            let e = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                0,
                0,
                10,
                10,
                hwnd,
                101 + i as isize,
                inst,
                0,
            );
            if e == 0 {
                DestroyWindow(hwnd);
                return Err("cannot create edit controls".into());
            }
            st.edit[i] = e;
            SendMessageW(e, 0xc5, if i == 0 { 64 } else { 4159 }, 0);
            SendMessageW(e, 0xd3, 3, 0);
            let cue = wide(if i == 0 {
                "例如 AGENTS.md"
            } else {
                "例如 agents md"
            });
            SendMessageW(e, 0x1501, 0, cue.as_ptr() as isize);
        }
        move_inputs(&mut st);
        let first = st.edit[0];
        EDITOR_STATE.with(|slot| *slot.borrow_mut() = Some(st));
        raise(hwnd);
        // Re-show after the first hidden-start command has been consumed and after the message pump begins.
        PostMessageW(hwnd, RAISE, 0, 0);
        SetFocus(first);
        InvalidateRect(hwnd, ptr::null(), 0);
        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            if msg.msg == WM_KEYDOWN && msg.wp == 0x09 {
                EDITOR_STATE.with(|slot| {
                    if let Some(st) = slot.borrow().as_ref() {
                        if st.model.mode == 0 {
                            SetFocus(if GetFocus() == st.edit[0] {
                                st.edit[1]
                            } else {
                                st.edit[0]
                            });
                        }
                    }
                });
                continue;
            }
            if msg.msg == WM_KEYDOWN && msg.wp == 0x1b && msg.hwnd == hwnd {
                DestroyWindow(hwnd);
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        EDITOR_STATE.with(|slot| *slot.borrow_mut() = None);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_rows_merge_without_rewriting_and_group_changes_are_atomic() {
        let path =
            std::env::temp_dir().join(format!("ouuutput-unified-{}.txt", std::process::id()));
        let old="Claude\ncloud -> Claude\nClaude\nskill\nscale -> skill\nscil -> skill\n!cloud storage\n";
        std::fs::write(&path, old).unwrap();
        let mut m = Model::new(Editor {
            path: path.clone(),
            initial: vocabulary::read(&path).unwrap(),
            reference: String::new(),
        })
        .unwrap();
        assert_eq!(m.indices().len(), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
        assert_eq!(
            m.rules[0].display_fields(),
            ("Claude".into(), "cloud".into())
        );
        assert_eq!(
            m.rules[1].display_fields(),
            ("skill".into(), "scale，scil".into())
        );
        assert!(!m.add("CLAUDE".into(), "clod".into()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
        assert!(m.add("Claude".into(), "clod，CLOUD".into()));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("clod -> Claude") && saved.contains("scil -> skill"));
        assert!(!m.add("Other".into(), "cloud".into()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        m.editing = Some(0);
        assert!(m.add("CLAUDE".into(), "cloud，clod".into()));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("cloud -> CLAUDE"));
        assert!(m.add("Claude.md".into(), "".into()));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("Claude.md"));
        m.editing = Some(0);
        assert!(m.add("CLAUDE".into(), "".into()));
        let plain = std::fs::read_to_string(&path).unwrap();
        assert!(plain.lines().any(|line| line == "CLAUDE"));
        assert!(!plain.contains("cloud -> CLAUDE"));
        let mut next = m.rules.clone();
        next.remove(0);
        assert!(m.save(next));
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .any(|line| line == "CLAUDE"));
        std::fs::remove_file(&path).unwrap();
    }
    #[test]
    fn legacy_conflicting_case_is_preserved_for_explicit_resolution() {
        let path = std::env::temp_dir().join(format!("ouuutput-case-{}.txt", std::process::id()));
        let old = "Claude\nCLAUDE\ncloud -> Claude\nclod -> CLAUDE\n";
        std::fs::write(&path, old).unwrap();
        let mut m = Model::new(Editor {
            path: path.clone(),
            initial: vocabulary::read(&path).unwrap(),
            reference: String::new(),
        })
        .unwrap();
        assert!(m.error);
        assert_eq!(m.indices().len(), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
        assert!(!m.add("Claude".into(), "newalias".into()));
        m.editing = Some(1);
        assert!(m.add("Claude".into(), "clod".into()));
        assert_eq!(m.indices().len(), 1);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "cloud -> Claude\r\nclod -> Claude"
        );
        std::fs::remove_file(&path).unwrap();
    }
    #[test]
    fn optional_alias_validation_and_dedup() {
        assert_eq!(alias_sources("").unwrap(), Vec::<String>::new());
        assert_eq!(
            alias_sources("cloud，CLOUD; clod, ").unwrap(),
            vec!["cloud", "clod"]
        );
        assert!(alias_sources("bad/word").is_err());
        let rows =
            parse_rows(&vocabulary::normalize("Skill\nscale -> skill\nscil -> Skill").unwrap());
        assert_eq!(rows.len(), 2);
        assert_eq!(encode_rows(&rows), "scale -> skill\r\nscil -> Skill");
    }
    #[test]
    fn rule_roundtrip_and_scaling() {
        for v in ["cloud -> Claude", "Claude", "!cloud storage"] {
            assert_eq!(encode_rows(&parse_rows(v)), v);
        }
        for (dpi, w, h) in [
            (96, 1024, 768),
            (144, 1920, 1080),
            (192, 1280, 720),
            (192, 800, 600),
        ] {
            let area = RectI {
                left: -20,
                top: 40,
                right: w - 20,
                bottom: h + 40,
            };
            let s = fit_scale(dpi, area);
            assert!(W * s <= w as f32 - 19. && H * s <= h as f32 - 19.);
        }
    }
}

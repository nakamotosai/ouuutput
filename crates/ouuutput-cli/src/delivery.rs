//! One press is a delivery transaction. VAD endpoints are not key-ups.
//! Model partials and provisional timeout messages must never own the clipboard.
use ouuutput_core::asr::Msg;

#[derive(Default)]
pub(super) struct Delivery {
    pub(super) release: bool,
    pub(super) can_copy: bool,
    segments: String,
    terminal: Option<String>,
    ended: bool,
    space: bool,
}
impl Delivery {
    pub(super) fn start(release: bool, can_copy: bool) -> Self {
        Self {
            release,
            can_copy,
            ..Self::default()
        }
    }
    pub(super) fn with_space_mode(mut self, space: bool) -> Self {
        self.space = space;
        self
    }
    pub(super) fn preview(&self, text: &str) -> String {
        if self.release {
            join(&self.segments, text, self.space)
        } else {
            text.into()
        }
    }
    /// Accept only trusted events after Turn has checked turn/seq/segment.
    /// An empty finish after a pause still delivers the previous segment(s).
    pub(super) fn next(&mut self, msg: Msg) -> Option<Msg> {
        if self.ended {
            return None;
        }
        Some(match msg {
            Msg::Partial { text, raw, ms } => Msg::Partial {
                text: self.preview(&text),
                raw,
                ms,
            },
            Msg::Final { text, raw, reason } if reason == "endpoint" => {
                self.segments = join(&self.segments, &text, self.space);
                if self.release {
                    Msg::Partial {
                        text: self.segments.clone(),
                        raw,
                        ms: 0.0,
                    }
                } else {
                    Msg::Final { text, raw, reason }
                }
            }
            Msg::Final { text, raw, reason } if reason == "finish" => {
                self.ended = true;
                let total = join(&self.segments, &text, self.space);
                if !total.is_empty() {
                    self.terminal = Some(total.clone());
                }
                Msg::Final {
                    text: if self.release { total } else { text },
                    raw,
                    reason,
                }
            }
            Msg::Error { msg } => {
                self.ended = true;
                Msg::Error { msg }
            }
            _ => return None,
        })
    }
    pub(super) fn take_terminal(&mut self) -> Option<String> {
        self.terminal.take()
    }
}

fn join(left: &str, right: &str, space: bool) -> String {
    // In space mode the renderer strips the separator from each segment's
    // tail. Restore it at word boundaries, never before a question mark.
    let word = |c: char| if space { c.is_alphanumeric() } else { c.is_ascii_alphanumeric() };
    let gap = left.ends_with(word) && right.starts_with(word);
    format!("{left}{}{right}", if gap { " " } else { "" })
}

pub(super) fn status(written: bool, uncertain: bool, copied: bool) -> &'static str {
    match (written, uncertain, copied) {
        (true, _, _) => "",
        (false, true, true) => "已复制 · 请核对输入框",
        (false, false, true) => "未输入 · 已复制",
        (false, _, false) => "未复制 · 右键托盘重试",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn space_mode_preserves_a_single_vad_boundary() {
        let mut d = Delivery::start(true, true).with_space_mode(true);
        d.next(f("你好", "endpoint"));
        assert_eq!(d.preview("明天"), "你好 明天");
        d.next(f("世界", "finish"));
        assert_eq!(d.take_terminal().as_deref(), Some("你好 世界"));
        assert_eq!(join("你好 ", "世界", true), "你好 世界");
        assert_eq!(join("你好", "？", true), "你好？");
        assert_eq!(join("你好", "世界", false), "你好世界");
    }
    fn f(text: &str, reason: &str) -> Msg {
        Msg::Final {
            text: text.into(),
            reason: reason.into(),
            raw: String::new(),
        }
    }
    fn p(text: &str) -> Msg {
        Msg::Partial {
            text: text.into(),
            raw: String::new(),
            ms: 0.0,
        }
    }
    #[test]
    fn corrections_pause_and_reordered_results_are_one_release() {
        let mut d = Delivery::start(true, true);
        let mut writes = Vec::new();
        let mut clips = Vec::new();
        for m in [
            p("明天3.1"),
            p("明天三点一起"),
            f("明天三点一起", "endpoint"),
            p("看 A P"),
            f("看 API🦜", "finish"),
            f("错", "finish"),
            p("迟到"),
        ] {
            if let Some(Msg::Final { text, .. }) = d.next(m) {
                writes.push(text);
            }
            if let Some(clip) = d.take_terminal() {
                clips.push(clip);
            }
        }
        assert_eq!(writes, ["明天三点一起看 API🦜"]);
        assert_eq!(clips, writes);
    }
    #[test]
    fn no_partial_clipboard_no_timeout_commit_and_no_missing_last_segment() {
        for release in [true, false] {
            let mut d = Delivery::start(release, true);
            d.next(f("check", "endpoint"));
            d.next(f("API", "endpoint"));
            assert!(d.next(f("not final", "cap")).is_none());
            assert!(d.take_terminal().is_none());
            let Some(Msg::Final { text, .. }) = d.next(f("", "finish")) else {
                panic!()
            };
            assert_eq!(text, if release { "check API" } else { "" });
            assert_eq!(d.take_terminal().as_deref(), Some("check API"));
            assert!(d.take_terminal().is_none());
        }
    }
    #[test]
    fn error_silence_and_hud_do_not_claim_success() {
        for msg in [Msg::Error { msg: "lost".into() }, f("", "finish")] {
            let mut d = Delivery::start(true, true);
            d.next(p("temporary"));
            d.next(msg);
            assert!(d.take_terminal().is_none());
            assert!(d.next(f("stale", "finish")).is_none());
        }
        for copied in [true, false] {
            assert!(status(true, false, copied).is_empty());
            assert_eq!(status(false, false, copied).contains("已复制"), copied);
        }
    }
}

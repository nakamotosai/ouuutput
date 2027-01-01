//! One press is a delivery transaction. VAD endpoints are not key-ups.
//! Model partials and provisional timeout messages must never own the clipboard.
use ouuutput_core::asr::Msg;

#[derive(Default)]
pub(super) struct Delivery {
    pub(super) release: bool,
    pub(super) can_copy: bool,
    segments: String,
    segment_cloud_spans: Vec<(usize, usize)>,
    terminal: Option<String>,
    terminal_cloud_spans: Vec<(usize, usize)>,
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
    fn join_with_spans(
        &self,
        text: &str,
        spans: &[(usize, usize)],
    ) -> (String, Vec<(usize, usize)>) {
        let joined = join(&self.segments, text, self.space);
        if self.segments.is_empty() {
            return (joined, spans.to_vec());
        }
        let gap = has_gap(&self.segments, text, self.space);
        let shift = self.segments.chars().count() + usize::from(gap);
        let mut out = self.segment_cloud_spans.clone();
        for &(s, e) in spans {
            if e > s {
                out.push((s + shift, e + shift));
            }
        }
        (joined, out)
    }
    pub(super) fn preview_with_spans(
        &self,
        text: &str,
        spans: &[(usize, usize)],
    ) -> (String, Vec<(usize, usize)>) {
        if self.release {
            self.join_with_spans(text, spans)
        } else {
            (text.into(), spans.to_vec())
        }
    }
    /// Accept only trusted events after Turn has checked turn/seq/segment.
    /// An empty finish after a pause still delivers the previous segment(s).
    pub(super) fn next(&mut self, msg: Msg) -> Option<Msg> {
        if self.ended {
            return None;
        }
        Some(match msg {
            Msg::Partial {
                text,
                raw,
                ms,
                cloud_spans,
            } => {
                let (joined, spans) = self.preview_with_spans(&text, &cloud_spans);
                Msg::Partial {
                    text: joined,
                    raw,
                    ms,
                    cloud_spans: spans,
                }
            }
            Msg::Final {
                text,
                raw,
                reason,
                cloud_spans,
            } if reason == "endpoint" => {
                let (joined, spans) = self.join_with_spans(&text, &cloud_spans);
                self.segments = joined;
                self.segment_cloud_spans = spans.clone();
                if self.release {
                    Msg::Partial {
                        text: self.segments.clone(),
                        raw,
                        ms: 0.0,
                        cloud_spans: spans,
                    }
                } else {
                    Msg::Final {
                        text,
                        raw,
                        reason,
                        cloud_spans,
                    }
                }
            }
            Msg::Final {
                text,
                raw,
                reason,
                cloud_spans,
            } if reason == "finish" => {
                self.ended = true;
                let (total, total_spans) = self.join_with_spans(&text, &cloud_spans);
                if !total.is_empty() {
                    self.terminal = Some(total.clone());
                    self.terminal_cloud_spans = total_spans.clone();
                }
                Msg::Final {
                    text: if self.release { total } else { text },
                    raw,
                    reason,
                    cloud_spans: if self.release {
                        total_spans
                    } else {
                        cloud_spans
                    },
                }
            }
            Msg::Error { msg } => {
                self.ended = true;
                Msg::Error { msg }
            }
            _ => return None,
        })
    }
    #[allow(dead_code)]
    pub(super) fn take_terminal(&mut self) -> Option<String> {
        self.terminal_cloud_spans.clear();
        self.terminal.take()
    }
    pub(super) fn take_terminal_with_spans(&mut self) -> Option<(String, Vec<(usize, usize)>)> {
        let spans = std::mem::take(&mut self.terminal_cloud_spans);
        self.terminal.take().map(|t| (t, spans))
    }
}

fn has_gap(left: &str, right: &str, space: bool) -> bool {
    let word = |c: char| if space { c.is_alphanumeric() } else { c.is_ascii_alphanumeric() };
    left.ends_with(word) && right.starts_with(word)
}

fn join(left: &str, right: &str, space: bool) -> String {
    // In space mode the renderer strips the separator from each segment's
    // tail. Restore it at word boundaries, never before a question mark.
    let gap = has_gap(left, right, space);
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
            cloud_spans: Vec::new(),
        }
    }
    fn p(text: &str) -> Msg {
        Msg::Partial {
            text: text.into(),
            raw: String::new(),
            ms: 0.0,
            cloud_spans: Vec::new(),
        }
    }
    #[test]
    fn cloud_spans_shift_across_vad_endpoints() {
        let mut d = Delivery::start(true, true).with_space_mode(true);
        d.next(Msg::Final {
            text: "hello".into(),
            raw: String::new(),
            reason: "endpoint".into(),
            cloud_spans: vec![(0, 5)],
        });
        let (prev, prev_spans) = d.preview_with_spans("world", &[(1, 4)]);
        assert_eq!(prev, "hello world");
        assert_eq!(prev_spans, vec![(0, 5), (7, 10)]);
        let Some(Msg::Final {
            text,
            cloud_spans,
            ..
        }) = d.next(Msg::Final {
            text: "world".into(),
            raw: String::new(),
            reason: "finish".into(),
            cloud_spans: vec![(0, 5)],
        })
        else {
            panic!();
        };
        assert_eq!(text, "hello world");
        assert_eq!(cloud_spans, vec![(0, 5), (6, 11)]);
        assert_eq!(
            d.take_terminal_with_spans(),
            Some(("hello world".into(), vec![(0, 5), (6, 11)]))
        );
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

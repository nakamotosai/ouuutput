//! ASR sidecar 客户端。
//!
//! 为什么走 sidecar 而不是 Rust FFI：sherpa-onnx 的 C 结构体布局跨版本会变，
//! 手写绑定一旦对不上就是静默内存错乱。子进程 + JSON 协议把这份风险降到零，
//! 代价只有约 1ms 的管道往返。
//!
//! 协议字段（与 tools/asr_sidecar.py 对齐）：
//!   ready    {model, decoding, punct, itn, hotwords}
//!   partial  {text, raw, ms}      text 是 ITN+标点+润色之后的，raw 是识别器原文
//!   final    {text, raw, reason, tail_chunks}
//!            reason = "endpoint"(VAD 自动断句)| "finish"
//!            tail_chunks = 定稿时补解了多少帧(收尾不限 4 帧/轮),诊断用的是额外字段,客户端可忽略
//!   rendered {text, ms}
//!   reset    {ok}
//!   padded   {ms}                 静音补偿完成（模型右上下文已喂饱）
//!   error    {msg}

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use base64::Engine as _;

/// sidecar 发回来的一条消息。
#[derive(Debug, Clone)]
pub enum Msg {
    Packet { turn:u64, segment:u64, seq:u64, body:Box<Msg> },
    Ready {
        sequenced: bool,
        model: String,
        decoding: String,
        punct: bool,
        itn: bool,
        hotwords: usize,
    },
    Partial {
        text: String,
        raw: String,
        ms: f64,
        cloud_spans: Vec<(usize, usize)>,
    },
    Final {
        text: String,
        raw: String,
        reason: String,
        cloud_spans: Vec<(usize, usize)>,
    },
    Rendered {
        text: String,
        ms: f64,
    },
    PostRewrite {
        post_id: u64,
        base: String,
        text: String,
        cloud_spans: Vec<(usize, usize)>,
        changed: bool,
        status: String,
        ms: f64,
    },
    ResetAck,
    Error {
        msg: String,
    },
}

fn parse(line: &str) -> Option<Msg> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let k = v.get("type")?.as_str()?;
    let s = |f: &str| v.get(f).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let n = |f: &str| v.get(f).and_then(|x| x.as_f64()).unwrap_or(0.0);
    let u = |f: &str| v.get(f).and_then(|x| x.as_u64()).unwrap_or(0) as usize;
    let b = |f: &str| v.get(f).and_then(|x| x.as_bool()).unwrap_or(false);
    let spans = |f: &str| -> Vec<(usize, usize)> {
        v.get(f)
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let pair = item.as_array()?;
                        let s = pair.first()?.as_u64()? as usize;
                        let e = pair.get(1)?.as_u64()? as usize;
                        (e > s).then_some((s, e))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let body = match k {
        "ready" => Msg::Ready {
            sequenced: u("revision_protocol") >= 2,
            model: s("model"),
            decoding: s("decoding"),
            punct: b("punct"),
            itn: b("itn"),
            hotwords: u("hotwords"),
        },
        "partial" => Msg::Partial {
            text: s("text"),
            raw: s("raw"),
            ms: n("ms"),
            cloud_spans: spans("cloud_spans"),
        },
        "final" => Msg::Final {
            text: s("text"),
            raw: s("raw"),
            reason: s("reason"),
            cloud_spans: spans("cloud_spans"),
        },
        "rendered" => Msg::Rendered {
            text: s("text"),
            ms: n("ms"),
        },
        "post_rewrite" => Msg::PostRewrite {
            post_id: v.get("post_id").and_then(|x| x.as_u64()).unwrap_or(0),
            base: s("base"),
            text: s("text"),
            cloud_spans: spans("cloud_spans"),
            changed: b("changed"),
            status: s("status"),
            ms: n("ms"),
        },
        "reset" => Msg::ResetAck,
        "error" => Msg::Error { msg: s("msg") },
        _ => return None,
    };
    if matches!(k, "partial"|"final"|"error") &&
        ["turn","segment","seq"].iter().any(|k|v.get(k).is_some()) {
        Some(Msg::Packet { turn:v.get("turn")?.as_u64()?, segment:v.get("segment")?.as_u64()?,
            seq:v.get("seq")?.as_u64()?, body:Box::new(body) })
    } else {
        Some(body)
    }
}

/// 一个正在运行的 ASR sidecar。
pub struct Sidecar {
    pub sequenced: bool,
    child: Child,
    stdin: ChildStdin,
    pub rx: Receiver<Msg>,
    pub model: String,
    pub decoding: String,
    pub punct: bool,
    pub itn: bool,
    pub hotwords: usize,
}

impl Sidecar {
    /// `args` 直接透传给 asr_sidecar.py（--model-dir / --punct-dir / --hotwords ...）。
    pub fn spawn(python: &Path, script: &Path, args: &[String]) -> Result<Self> {
        Self::spawn_with_env(python, script, args, &[])
    }

    /// 带额外环境变量启动 sidecar（避免把 API 密钥放进命令行参数）。
    pub fn spawn_with_env(
        python: &Path,
        script: &Path,
        args: &[String],
        extra_env: &[(&str, &str)],
    ) -> Result<Self> {
        let mut cmd = Command::new(python);
        cmd.arg(script).args(args);
        // 直接双击 ouuutput.exe 启动时不经过 start.bat，这里兜底统一 UTF-8，
        // 避免 Windows 默认代码页让 sidecar 的 stdin/stderr 中文乱码或解码异常。
        cmd.env("PYTHONIOENCODING", "utf-8");
        for (k, v) in extra_env {
            if !v.is_empty() {
                cmd.env(k, v);
            }
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            // 线程/进程优先级(体检报告 §5.2 最后一行):sidecar 每帧要解码
            // 26~39ms,是整条链路的实时瓶颈,而它和 overlay(录音时整屏重绘)、
            // worker 抢同一批核 —— 争用一上来先掉的就是音频帧。
            // 用 CreateProcess 的优先级**类**标志比事后 OpenProcess 再
            // SetPriorityClass 干净:没有「刚起来还落在 NORMAL 里」的窗口期。
            const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
            cmd.creation_flags(CREATE_NO_WINDOW | ABOVE_NORMAL_PRIORITY_CLASS);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("无法启动 ASR sidecar: {}", python.display()))?;
        let stdin = child.stdin.take().context("sidecar stdin 不可用")?;
        let stdout = child.stdout.take().context("sidecar stdout 不可用")?;

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                if let Some(m) = parse(&line) {
                    if tx.send(m).is_err() {
                        break;
                    }
                }
            }
        });

        Ok(Self {
            sequenced: false,
            child,
            stdin,
            rx,
            model: String::new(),
            decoding: String::new(),
            punct: false,
            itn: false,
            hotwords: 0,
        })
    }

    /// 等待握手完成（首次加载模型可能要几十秒）。
    pub fn wait_ready(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match self.rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Msg::Ready {
                    sequenced,
                    model,
                    decoding,
                    punct,
                    itn,
                    hotwords,
                }) => {
                    self.sequenced = sequenced;
                    self.model = model;
                    self.decoding = decoding;
                    self.punct = punct;
                    self.itn = itn;
                    self.hotwords = hotwords;
                    return Ok(());
                }
                Ok(Msg::Error { msg }) => anyhow::bail!("sidecar 启动报错: {msg}"),
                Ok(_) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    anyhow::bail!("sidecar 提前退出（检查模型路径与 Python 依赖）")
                }
            }
        }
        anyhow::bail!("等待 sidecar 就绪超时 ({timeout:?})")
    }

    /// 子进程还活着吗?(看门狗用 —— 体检报告 §2)
    ///
    /// 为什么必须由调用方定期问:`Child` 不会主动通知「对面没了」,stdout 读线程
    /// 碰到 EOF 只是安静地退出,之后往 stdin 写就是 EPIPE。以前那些写错误全被
    /// `let _ =` 吞掉,于是 sidecar 一挂,用户看到的是「按住热键、边缘光亮着、
    /// 说话,屏幕上一个字都不出」—— 没有任何提示。
    /// `try_wait` 会顺手把僵尸进程回收掉,所以判死之后 `Drop` 里的等待不会白等 2 秒。
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn send(&mut self, v: serde_json::Value) -> Result<()> {
        serde_json::to_writer(&mut self.stdin, &v)?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;
        Ok(())
    }

    /// 送一帧 16 kHz 单声道 i16 音频。
    pub fn send_audio(&mut self, pcm: &[i16]) -> Result<()> {
        if pcm.is_empty() {
            return Ok(());
        }
        let mut raw = Vec::with_capacity(pcm.len() * 2);
        for s in pcm {
            raw.extend_from_slice(&s.to_le_bytes());
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
        self.send(serde_json::json!({"cmd": "audio", "pcm": b64}))
    }

    /// 一次性灌入 `ms` 毫秒「房间底噪」当静音。
    ///
    /// 为什么需要：这个流式模型有右上下文，最后一个字要等它「听到」后面
    /// 约 480ms 的音频才肯吐出来。实测真等它就得再喂 640ms 实时音频；
    /// 直接由 sidecar 一次性灌 480ms 底噪，70ms 内就出字，而且因为是底噪
    /// 而不是纯 0，模型不会多吐虚词（纯 0 实测会多出一个「的」）。
    pub fn pad_silence(&mut self, ms: u32, rms: f32) -> Result<()> {
        self.send(serde_json::json!({ "cmd": "pad", "ms": ms, "rms": rms }))
    }

    /// 结束当前话音，要求出 final。
    pub fn finish(&mut self) -> Result<()> {
        self.send(serde_json::json!({ "cmd": "finish" }))
    }

    pub fn begin_turn(&mut self, id: u64) -> Result<Turn> {
        self.begin_turn_with_sensitivity(id, false)
    }

    pub fn begin_turn_with_sensitivity(&mut self, id: u64, sensitive: bool) -> Result<Turn> {
        if self.sequenced {
            self.send(serde_json::json!({
                "cmd": "reset",
                "turn": id,
                "sensitive": sensitive
            }))?;
        }
        Ok(Turn::start(id, self.sequenced))
    }

    pub fn reset(&mut self) -> Result<()> {
        self.send(serde_json::json!({ "cmd": "reset" }))
    }

    /// 只跑文本后处理（ITN + 标点 + 润色），用来单测渲染链。
    pub fn send_render(&mut self, text: &str) -> Result<()> {
        self.send(serde_json::json!({ "cmd": "render", "text": text }))
    }

    /// 运行中改策略（托盘开关）。`key` 用 conf 里的键名，`value` 是字符串或布尔。
    pub fn send_set(&mut self, key: &str, value: serde_json::Value) -> Result<()> {
        self.send(serde_json::json!({ "cmd": "set", "key": key, "value": value }))
    }

    /// 把用户手工修改过的句对送给 sidecar 自动沉淀到 auto-learned.json（免手工维护词表）。
    pub fn send_learn(&mut self, before: &str, after: &str, source: &str) -> Result<()> {
        self.send(serde_json::json!({
            "cmd": "learn",
            "before": before,
            "after": after,
            "source": source,
        }))
    }

    /// 本地定稿交付确认后，向 sidecar 发起整句云端贴后改写。
    pub fn rewrite_after_commit(&mut self, post_id: u64, text: &str, ctx_key: &str) -> Result<()> {
        self.send(serde_json::json!({
            "cmd": "rewrite_after_commit",
            "post_id": post_id,
            "text": text,
            "ctx_key": ctx_key,
        }))
    }

    /// 取消在飞或排队中的贴后云端改写（post_id = 0 表示取消当前任意任务）。
    pub fn cancel_post_rewrite(&mut self, post_id: u64) -> Result<()> {
        self.send(serde_json::json!({
            "cmd": "cancel_post_rewrite",
            "post_id": post_id,
        }))
    }

    /// 等一条 Rendered（超时返回 None）。期间其它消息直接丢掉。
    pub fn wait_rendered(&mut self, timeout: Duration) -> Option<Msg> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(m @ Msg::Rendered { .. }) => return Some(m),
                Ok(Msg::Error { msg }) => {
                    eprintln!("[asr] 错误: {msg}");
                    return None;
                }
                Ok(_) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
        None
    }

    /// 把当前已到达的消息全部取走。
    pub fn drain(&mut self, out: &mut Vec<Msg>) {
        while let Ok(m) = self.rx.try_recv() {
            out.push(m);
        }
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        let _ = self.send(serde_json::json!({ "cmd": "quit" }));
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(50));
                }
                _ => {
                    let _ = self.child.kill();
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用的解释器:优先用户指定的,否则裸 `python`(测试里图省事,
    /// 生产路径走的是 main.rs 的绝对路径探测)。
    fn test_python() -> String {
        std::env::var("OUUUTPUT_PYTHON")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| "python".to_string())
    }

    /// 看门狗的那条判据:子进程退出之后 `is_alive()` 必须变成 false。
    ///
    /// 这是「sidecar 死了没人知道」那个 bug(体检报告 §2)的回归测试:没有它,
    /// 只能靠读码相信 worker 每拍真的能发现对面已经没了。
    #[test]
    fn is_alive_turns_false_after_child_exit() {
        // 故意给一个不存在的脚本:python 立刻报错退出(退出码 2)。
        // 这正是「sidecar 崩了」的形态 —— 这里只验 is_alive(),不验协议。
        let Ok(mut s) = Sidecar::spawn(
            Path::new(&test_python()),
            Path::new("__no_such_sidecar_script__.py"),
            &[],
        ) else {
            return; // 这台机器没有 python:跳过
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if !s.is_alive() {
                return; // 通过:确实发现了
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("子进程早就退出了,is_alive() 还是 true —— 看门狗会瞎");
    }

    /// 反向验证:还在跑的子进程**不能**被判死。
    /// 假阳性比漏报更糟 —— 那会让每一句都被掐断、还每次都去重启 sidecar。
    #[test]
    fn is_alive_true_for_running_child() {
        let Ok(mut s) = Sidecar::spawn(
            Path::new(&test_python()),
            Path::new("-c"),
            &["import time; time.sleep(3)".to_string()],
        ) else {
            return; // 没有 python:跳过
        };
        assert!(s.is_alive(), "刚起来的子进程就被判死 —— 看门狗会误杀每一条会话");
    }

    #[test]
    fn parse_post_rewrite_is_never_packet_wrapped() {
        let line = r#"{"type":"post_rewrite","post_id":42,"base":"因为流逝输出","text":"因为流式输出","cloud_spans":[[3,4]],"changed":true,"status":"ok","ms":812.5}"#;
        let msg = parse(line).expect("post_rewrite should parse");
        match msg {
            Msg::PostRewrite {
                post_id,
                base,
                text,
                cloud_spans,
                changed,
                status,
                ms,
            } => {
                assert_eq!(post_id, 42);
                assert_eq!(base, "因为流逝输出");
                assert_eq!(text, "因为流式输出");
                assert_eq!(cloud_spans, vec![(3, 4)]);
                assert!(changed);
                assert_eq!(status, "ok");
                assert!((ms - 812.5).abs() < 1e-6);
            }
            other => panic!("expected PostRewrite, got {other:?}"),
        }
    }
}
/// V2 assigns identity at keydown, not when a result happens to arrive.
/// "segment" increases on VAD boundaries; "seq" increases even within a segment.
#[derive(Default)]
pub struct Turn {
    id: u64,
    segment: u64,
    seq: u64,
    ended: bool,
    strict: bool,
}
impl Turn {
    pub fn start(id: u64, strict: bool) -> Self {
        Self {
            id,
            strict,
            ..Self::default()
        }
    }
    /// Older intermediates in a burst are obsolete. Never coalesce across a
    /// segment boundary; on empty finish the last partial must remain visible.
    pub fn accept_batch(
        &mut self,
        batch: impl IntoIterator<Item = Msg>,
        finishing: bool,
    ) -> Vec<Msg> {
        let mut out = Vec::new();
        for wire in batch {
            let Some(msg) = self.accept(wire, finishing) else {
                continue;
            };
            let supersedes = matches!(&msg, Msg::Partial { .. } | Msg::Error { .. })
                || matches!(&msg,Msg::Final{text,..} if !text.is_empty());
            if matches!(out.last(), Some(Msg::Partial { .. })) && supersedes {
                out.pop();
            }
            out.push(msg);
        }
        out
    }
    pub fn accept(&mut self, msg: Msg, finishing: bool) -> Option<Msg> {
        if self.ended {
            return None;
        }
        let (body, seq) = match msg {
            Msg::Packet {
                turn,
                segment,
                seq,
                body,
            } if self.strict && turn == self.id && segment == self.segment && seq > self.seq => {
                (*body, seq)
            }
            Msg::Packet { .. } => return None,
            _ if self.strict => return None,
            other => (other, self.seq.saturating_add(1)),
        };
        match &body {
            Msg::Partial { .. } => (),
            Msg::Final { reason, .. } if reason == "endpoint" => self.segment += 1,
            Msg::Final { reason, .. } if reason == "finish" && finishing => self.ended = true,
            Msg::Error { .. } => self.ended = true,
            _ => return None, // cap is generated only in the Rust worker
        }
        self.seq = seq;
        Some(body)
    }
}

#[cfg(test)]
mod turn_tests {
    use super::*;
    fn packet(t: u64, p: u64, s: u64, r: &str) -> Msg {
        let m = if r.is_empty() {
            serde_json::json!({"type":"partial"})
        } else {
            serde_json::json!({"type":"final","reason":r})
        };
        let mut x = m;
        x["turn"] = t.into();
        x["segment"] = p.into();
        x["seq"] = s.into();
        parse(&x.to_string()).unwrap()
    }
    #[test]
    fn reject_old_segments_newer_than_final_and_duplicates() {
        let mut b = Turn::start(2, true);
        assert!(b.accept(packet(1, 0, 9, "finish"), true).is_none());
        assert!(b.accept(packet(2, 0, 3, ""), false).is_some());
        assert!(b.accept(packet(2, 0, 2, ""), false).is_none());
        assert!(b.accept(packet(2, 0, 3, ""), false).is_none());
        assert!(b.accept(packet(2, 0, 4, "endpoint"), false).is_some());
        assert!(b.accept(packet(2, 0, 6, "endpoint"), false).is_none());
        assert!(b.accept(packet(2, 1, 5, "finish"), false).is_none());
        assert!(b.accept(packet(2, 1, 5, ""), false).is_some());
        assert!(b.accept(packet(2, 1, 7, "finish"), true).is_some());
        assert!(b.accept(packet(2, 1, 8, ""), true).is_none());
        assert!(b.accept(packet(2, 1, 9, "finish"), true).is_none());
    }
    #[test]
    fn reject_untagged_or_unrequested_results() {
        let mut t = Turn::start(9, true);
        assert!(t.accept(Msg::Error { msg: "late".into() }, true).is_none());
        assert!(t.accept(packet(9, 0, 1, "cap"), true).is_none());
        assert!(t.accept(packet(9, 0, 2, "finish"), true).is_some());
    }

    #[test]
    fn burst_reduces_to_one_partial_per_segment_and_does_not_lose_final() {
        let mut turn = Turn::start(19, true);
        let mut events: Vec<_> = (1..=2048).map(|n| packet(19, 0, n, "")).collect();
        events.push(packet(19, 0, 2049, "endpoint"));
        events.push(packet(19, 0, 9999, "")); // late segment
        events.extend((2050..=4096).map(|n| packet(19, 1, n, "")));
        events.push(packet(19, 1, 4097, "finish"));
        events.push(packet(19, 1, 4098, "")); // already closed
        let out = turn.accept_batch(events, true);
        assert_eq!(out.len(), 4);
        assert!(matches!(&out[0], Msg::Partial { .. }));
        assert!(matches!(&out[1],Msg::Final{reason,..} if reason=="endpoint"));
        assert!(matches!(&out[2], Msg::Partial { .. }));
        assert!(matches!(&out[3],Msg::Final{reason,..} if reason=="finish"));
    }
    #[test]
    fn queued_final_supersedes_same_drain_partial() {
        let mut turn = Turn::start(7, true);
        let fin = parse(
            r#"{"type":"final","turn":7,"segment":0,"seq":2,"reason":"finish","text":"早上好"}"#,
        )
        .unwrap();
        let out = turn.accept_batch([packet(7, 0, 1, ""), fin], true);
        assert_eq!(out.len(), 1);
        assert!(matches!(&out[0],Msg::Final{text,..} if text=="早上好"));
    }

    #[test]
    fn parse_cloud_spans_parses_and_filters_invalid_ranges() {
        let with_spans = parse(
            r#"{"type":"partial","text":"你好世界","raw":"你好世界","ms":1.0,"cloud_spans":[[1,3],[3,3],[4,2]]}"#,
        )
        .unwrap();
        match with_spans {
            Msg::Partial { cloud_spans, .. } => assert_eq!(cloud_spans, vec![(1, 3)]),
            other => panic!("unexpected msg: {other:?}"),
        }

        let without_spans = parse(r#"{"type":"final","reason":"finish","text":"早上好"}"#).unwrap();
        match without_spans {
            Msg::Final { cloud_spans, .. } => assert!(cloud_spans.is_empty()),
            other => panic!("unexpected msg: {other:?}"),
        }
    }
}

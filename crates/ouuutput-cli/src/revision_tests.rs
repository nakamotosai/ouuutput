use super::*;

fn message(w: &mut inject::StreamWriter, ui: &Ui, s: &str, reason: &str) {
    let m = if reason == "partial" {
        Msg::Partial {
            text: s.into(),
            raw: s.into(),
            ms: 0.,
            cloud_spans: Vec::new(),
        }
    } else {
        Msg::Final {
            text: s.into(),
            raw: s.into(),
            reason: reason.into(),
            cloud_spans: Vec::new(),
        }
    };
    assert!(!handle_msg(m, w, ui));
}
fn ui(dry: bool) -> Ui<'static> {
    Ui {
        log: None,
        dry,
        max_bs: 8,
        t0: Instant::now(),
        focus_ok: true,
        user_ok: true,
        practice: false,
        sensitive: false,
    }
}
#[test]
fn dry_never_writes_even_on_cap_or_when_streaming_disabled() {
    for stream in [false, true] {
        for mode in [inject::KeyMode::WmChar(0), inject::KeyMode::WmCharFinal(0)] {
            let mut w = inject::StreamWriter::new(8, stream);
            w.set_mode(mode);
            for r in ["partial", "endpoint", "cap", "finish"] {
                message(&mut w, &ui(true), "明天见", r);
            }
            assert!(w.injected().is_empty());
            assert_eq!((w.typed_chars, w.backspaces), (0, 0));
        }
    }
}
#[test]
fn cap_wins_once_for_one_shot_late_partial_cannot_duplicate() {
    for (stream, mode) in [
        (false, inject::KeyMode::WmChar(0)),
        (true, inject::KeyMode::WmCharFinal(0)),
    ] {
        let mut w = inject::StreamWriter::new(8, stream);
        w.set_mode(mode);
        for (s, r) in [
            ("晚安", "partial"),
            ("晚安", "cap"),
            ("乱序", "partial"),
            ("晚安啦", "finish"),
            ("晚安到明天", "finish"),
        ] {
            message(&mut w, &ui(false), s, r);
        }
        assert_eq!(w.injected(), "晚安");
        assert_eq!((w.typed_chars, w.backspaces), (2, 0));
    }
}
#[test]
fn real_finish_may_revise_owned_cap_but_late_partial_cannot() {
    let mut w = inject::StreamWriter::new(8, true);
    w.set_mode(inject::KeyMode::WmChar(0));
    message(&mut w, &ui(false), "晚安", "cap");
    message(&mut w, &ui(false), "乱序", "partial");
    assert_eq!(w.injected(), "晚安");
    message(&mut w, &ui(false), "晚安啦", "finish");
    message(&mut w, &ui(false), "迟到的其他字", "finish");
    assert_eq!(w.injected(), "晚安啦");
}
#[test]
fn interruption_stops_every_later_message_and_has_no_blind_undo() {
    for focus in [true, false] {
        let mut w = inject::StreamWriter::new(8, true);
        w.set_mode(inject::KeyMode::WmChar(0));
        message(&mut w, &ui(false), "春夏秋冬", "finish");
        reset_writer(&mut w);
        message(&mut w, &ui(false), "再见", "partial");
        assert_eq!(w.typed_chars, 2);
        let mut lost = ui(false);
        lost.focus_ok = focus;
        lost.user_ok = !focus;
        message(&mut w, &lost, "不要回退", "partial");
        message(&mut w, &ui(false), "迟到改写", "finish");
        assert_eq!(w.injected(), "再见");
        assert_eq!((w.typed_chars, w.backspaces), (2, 0));
        assert!(w.stopped());
    }
}

#[test]
fn spacing_switches_apply_to_the_exact_release_and_streamed_text() {
    use caretctx::LeftContext::*;
    assert!(!needs_prefix(true, AtStart, false));
    assert!(!needs_prefix(true, Unknown, true));
    assert!(!needs_prefix(true, HasText, true));
    for stream in [false, true] {
        for left in [Unknown, HasText] {
            for (front, back, expected) in [
                (false, false, "你好"),
                (true, false, " 你好"),
                (false, true, "你好 "),
                (true, true, " 你好 "),
            ] {
                let mut w = inject::StreamWriter::new(8, stream);
                w.set_mode(inject::KeyMode::WmChar(0));
                w.set_prefix(if needs_prefix(front, left, false) { " " } else { "" });
                w.set_trailing_space(back);
                message(&mut w, &ui(false), "你号", "partial");
                if stream {
                    assert_eq!(w.injected(), if front { " 你号" } else { "你号" });
                } else {
                    assert!(w.injected().is_empty());
                }
                message(&mut w, &ui(false), "你好", "finish");
                assert_eq!(w.injected(), expected);
            }
        }
    }
}

#[test]
fn hud_first_mode_never_backspaces_and_delivers_final_once() {
    let mut w = inject::StreamWriter::new(8, false);
    w.set_mode(inject::KeyMode::WmChar(0));
    w.set_trailing_space(true);
    // 说话中任意流式改口/缩短都只在 HUD 预览，目标窗口 0 写入、0 退格
    for p in ["今天", "今天天", "今天天气", "今天天气不", "今天天", "今天天气真不错"] {
        message(&mut w, &ui(false), p, "partial");
        assert!(w.injected().is_empty());
        assert_eq!((w.typed_chars, w.backspaces), (0, 0));
    }
    // 松手定稿：一次性投递完整终稿并保留句尾空格
    message(&mut w, &ui(false), "今天天气真不错。", "finish");
    assert_eq!(w.injected(), "今天天气真不错。 ");
    assert_eq!(w.backspaces, 0);
    assert_eq!(w.typed_chars, "今天天气真不错。 ".chars().count());
    // 重复/迟到的 finish 不重复投递
    message(&mut w, &ui(false), "迟到的重复稿", "finish");
    assert_eq!(w.injected(), "今天天气真不错。 ");
}

#[test]
fn timeout_is_considered_only_after_wire_finals() {
    let p = ("本句".to_owned(), "".to_owned(), Vec::new());
    assert!(cap_due(Stage::AwaitFinal, false, 1200, Some(1201), Some(&p)).is_some());
    assert!(cap_due(Stage::Idle, false, 1200, Some(1201), Some(&p)).is_none());
    assert!(cap_due(Stage::Recording, false, 1200, Some(1201), Some(&p)).is_none());
    assert!(cap_due(Stage::AwaitFinal, true, 1200, Some(1201), Some(&p)).is_none());
    assert!(cap_due(Stage::AwaitFinal, false, 1200, Some(1199), Some(&p)).is_none());
    assert!(cap_due(Stage::AwaitFinal, false, 0, Some(1201), Some(&p)).is_none());
    assert!(cap_due(Stage::AwaitFinal, false, 1200, Some(1201), None).is_none());
}
#[test]
fn extra_context_is_only_for_bundled_x160_and_does_not_override_settings() {
    let st = Settings::default();
    let parse = |cli: &[String]| tail_of(&Args { cli, st: &st }).unwrap().pad_ms;
    assert_eq!(parse(&[]), 800);
    assert_eq!(
        parse(&["--model-dir".into(), format!("models/{DEFAULT_MODEL}")]),
        800
    );
    assert_eq!(parse(&["--model-dir".into(), "other".into()]), 480);
    assert_eq!(parse(&["--tail-pad-ms".into(), "320".into()]), 320);
}

#[test]
fn post_rewrite_config_parsing_and_streaming_override() {
    assert_eq!(parse_post_rewrite_mode(None), "auto");
    assert_eq!(parse_post_rewrite_mode(Some("")), "auto");
    assert_eq!(parse_post_rewrite_mode(Some("AUTO")), "auto");
    assert_eq!(parse_post_rewrite_mode(Some("HUD")), "hud");
    assert_eq!(parse_post_rewrite_mode(Some("off")), "off");
    assert_eq!(parse_post_rewrite_mode(Some("bogus")), "hud");

    assert_eq!(parse_lenient_usize("k", Some("80"), 18, 1, 64), 64);
    assert_eq!(parse_lenient_usize("k", Some("0"), 18, 1, 64), 1);
    assert_eq!(parse_lenient_usize("k", Some("not-a-num"), 18, 1, 64), 18);

    assert!((parse_lenient_f64("k", Some("NaN"), 0.6, 0.1, 1.0) - 0.6).abs() < 1e-9);
    assert!((parse_lenient_f64("k", Some("inf"), 0.6, 0.1, 1.0) - 0.6).abs() < 1e-9);
    assert!((parse_lenient_f64("k", Some("2.0"), 0.6, 0.1, 1.0) - 1.0).abs() < 1e-9);
    assert!((parse_lenient_f64("k", Some("0.01"), 0.6, 0.1, 1.0) - 0.1).abs() < 1e-9);

    let exes = parse_exe_list(Some("1Password.exe,  KeePass.exe ; bitwarden.exe "));
    assert_eq!(exes, vec!["1password.exe", "keepass.exe", "bitwarden.exe"]);

    let (line, spans) = format_ai_suggestion("你好流式输出", &[(2, 6)]);
    assert_eq!(line, "AI 建议 · 你好流式输出");
    assert_eq!("AI 建议 · ".chars().count(), 8);
    assert_eq!(spans, vec![(10, 14)]);
    let chars: Vec<char> = line.chars().collect();
    let hi: String = chars[spans[0].0..spans[0].1].iter().collect();
    assert_eq!(hi, "流式输出");

    let (budget_line, budget_spans) =
        format_ai_suggestion_for_status("自觉跳动，你Claude都黑呀。", &[(0, 2)], "cancelled_budget");
    assert_eq!(budget_line, "AI 建议（超出改写上限）· 自觉跳动，你Claude都黑呀。");
    let bchars: Vec<char> = budget_line.chars().collect();
    let bhi: String = bchars[budget_spans[0].0..budget_spans[0].1].iter().collect();
    assert_eq!(bhi, "自觉");
}

fn headless_cfg_args() -> Vec<String> {
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let script = crate_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or(&crate_dir)
        .join("tools")
        .join("asr_sidecar.py");
    vec![
        "--model-dir".into(),
        crate_dir.display().to_string(),
        "--no-punct".into(),
        "--script".into(),
        script.display().to_string(),
        "--python".into(),
        "python".into(),
    ]
}

#[test]
fn post_rewrite_cfg_effective_mode_and_asr_args() {
    let st = Settings::default();
    let mut cli = headless_cfg_args();
    cli.extend([
        "--rewrite-mode".into(),
        "cloud".into(),
        "--rewrite-cloud-url".into(),
        "https://api.example.com/v1/chat/completions".into(),
        "--rewrite-cloud-model".into(),
        "gpt-4o-mini".into(),
        "--post-rewrite".into(),
        "auto".into(),
        "--post-rewrite-window-ms".into(),
        "99999".into(),
    ]);
    let a = Args { cli: &cli, st: &st };
    let c = cfg(&a).expect("cfg should build");
    assert!(c.cloud_ready());
    assert_eq!(c.post_rewrite, "auto");
    assert_eq!(c.post_rewrite_window_ms, 8000);
    assert_eq!(c.effective_post_rewrite(false), "auto");
    assert_eq!(c.effective_post_rewrite(true), "off");
    let args_hud = c.asr_args(false);
    assert!(args_hud.windows(2).any(|w| w == ["--post-rewrite", "auto"]));
    let args_stream = c.asr_args(true);
    assert!(args_stream.windows(2).any(|w| w == ["--post-rewrite", "off"]));
}

#[test]
fn post_rewrite_complete_delivery_receipt_and_sensitive_zero_trace() {
    let mut delivery = Delivery::start(true, true);
    let mut w = inject::StreamWriter::new(8, false);
    w.set_mode(inject::KeyMode::WmChar(0));
    w.set_prefix(" ");
    w.set_trailing_space(true);
    let m = Msg::Final {
        text: "测试流逝输出".into(),
        raw: "测试流逝输出".into(),
        reason: "finish".into(),
        cloud_spans: Vec::new(),
    };
    assert!(delivery.next(m.clone()).is_some());
    assert!(!handle_msg(m, &mut w, &ui(false)));

    let st = Settings::default();
    let cli = headless_cfg_args();
    let a = Args { cli: &cli, st: &st };
    let opts = RunOpts {
        cfg: cfg(&a).expect("default cfg"),
        device: None,
        max_backspace: 8,
        streaming: false,
        toggle: false,
        dry: false,
        log: None,
        ime_wmchar: "auto".into(),
        tail: TailCfg {
            min_ms: 200,
            max_ms: 1200,
            quiet_ms: 250,
            pad_ms: 480,
            rms: 0.012,
        },
        feed: None,
        feed_release: None,
        feed_restart: false,
        ctx_hotwords: None,
        overlay: None,
        conf_path: None,
        notify: None,
        focus_guard: false,
        lazy_mic: false,
    };

    // Non-sensitive: receipt returned, recovered populated with post_id
    let mut rec = None;
    let rcpt = complete_delivery(&mut delivery, &w, &ui(false), &opts, 0, false, false, Some(42), &mut rec);
    let rcpt = rcpt.expect("should return receipt");
    assert!(rcpt.written);
    assert_eq!(rcpt.base_hud, "测试流逝输出");
    assert_eq!(rcpt.base_injected, " 测试流逝输出 ");
    assert_eq!(rcpt.prefix, " ");
    assert!(rcpt.trailing_space);
    assert_eq!(rec.as_ref().map(|r| (r.1.as_str(), r.2, r.3)), Some(("测试流逝输出", true, Some(42))));

    // Sensitive: recovered stays None (zero trace)
    let mut delivery2 = Delivery::start(true, true);
    let m2 = Msg::Final {
        text: "密码123".into(),
        raw: "密码123".into(),
        reason: "finish".into(),
        cloud_spans: Vec::new(),
    };
    assert!(delivery2.next(m2.clone()).is_some());
    let mut w2 = inject::StreamWriter::new(8, false);
    w2.set_mode(inject::KeyMode::WmChar(0));
    assert!(!handle_msg(m2, &mut w2, &ui(false)));
    let mut rec2 = None;
    let _ = complete_delivery(&mut delivery2, &w2, &ui(false), &opts, 0, false, true, Some(43), &mut rec2);
    assert!(rec2.is_none());

    // Default private password-manager list does NOT fail-close hwnd == 0 unless strict_private is enabled.
    assert!(!opts.cfg.post_rewrite_private.is_empty());
    assert!(!opts.cfg.post_rewrite_strict_private);
    assert!(!is_sensitive_target(0, &opts.cfg));
    let mut priv_cfg = opts.cfg.clone();
    priv_cfg.post_rewrite_strict_private = true;
    assert!(is_sensitive_target(0, &priv_cfg));

    // Explicit empty config clears default private list; explicit list turns on strict_private.
    let tmp_empty = std::env::temp_dir().join(format!("ouuutput-empty-priv-{}.conf", std::process::id()));
    std::fs::write(&tmp_empty, "post_rewrite_private =\n").unwrap();
    let st_empty = Settings::load(&tmp_empty);
    let _ = std::fs::remove_file(&tmp_empty);
    let cli_e = headless_cfg_args();
    let a_e = Args { cli: &cli_e, st: &st_empty };
    let c_e = cfg(&a_e).expect("empty priv cfg");
    assert!(c_e.post_rewrite_private.is_empty());
    assert!(!c_e.post_rewrite_strict_private);

    let mut cli_l = headless_cfg_args();
    cli_l.extend(["--post-rewrite-private".into(), "keepassxc.exe".into()]);
    let st_l = Settings::default();
    let a_l = Args { cli: &cli_l, st: &st_l };
    let c_l = cfg(&a_l).expect("explicit priv cfg");
    assert_eq!(c_l.post_rewrite_private, vec!["keepassxc.exe".to_string()]);
    assert!(c_l.post_rewrite_strict_private);
    assert!(is_sensitive_target(0, &c_l));
    assert_eq!(effective_pad_ms(&opts), 480);
    let mut tiny_opts = opts;
    tiny_opts.cfg.asr_engine = "tinyasr".into();
    assert_eq!(effective_pad_ms(&tiny_opts), 0);
}

#[test]
fn revert_last_rewrite_guards_interruption_and_preserves_tray_flag_sync() {
    assert_eq!(post_rewrite_idx_of("auto"), 0);
    assert_eq!(post_rewrite_idx_of("HUD"), 1);
    assert_eq!(post_rewrite_idx_of("off"), 2);

    let st = Settings::default();
    let cli = headless_cfg_args();
    let a = Args { cli: &cli, st: &st };
    let opts = RunOpts {
        cfg: cfg(&a).expect("default cfg"),
        device: None,
        max_backspace: 8,
        streaming: false,
        toggle: false,
        dry: false,
        log: None,
        ime_wmchar: "auto".into(),
        tail: TailCfg { min_ms: 200, max_ms: 1200, quiet_ms: 250, pad_ms: 480, rms: 0.012 },
        feed: None,
        feed_release: None,
        feed_restart: false,
        ctx_hotwords: None,
        overlay: None,
        conf_path: None,
        notify: None,
        focus_guard: false,
        lazy_mic: false,
    };

    let mut last_revert = Some(LastRewriteRevert {
        post_id: 77,
        hwnd: 0x1234,
        mode: inject::KeyMode::Keys,
        tier: inject::PostRewriteTier::Tier2Blind,
        base_hud: "测试流逝".into(),
        base_injected: " 测试流逝 ".into(),
        rewritten_injected: " 测试流式 ".into(),
        key_epoch: hotkey::key_epoch(),
        trigger_epoch: hotkey::trigger_epoch(),
        doc_epoch: hotkey::doc_input_epoch(),
        expected_sel_end: None,
        created_at: Instant::now(),
    });
    tray::set_can_revert_rewrite(true);
    assert!(tray::can_revert_rewrite());

    let mut rec = Some((Instant::now(), "测试流式".to_string(), true, Some(77)));
    let mut last_sent = Some((Instant::now(), 0x1234, inject::KeyMode::Keys, 6, hotkey::key_epoch(), Some(77)));
    let mut last_gap = Some((0x1234, hotkey::user_epoch()));
    let mut pending_snap = None;
    let mut pending_edit = None;
    let mut history = context::SendHistory::new();
    history.push_with_id(Some(77), "测试流式");
    let mut pending_learn = Some(PendingLearn {
        post_id: 77,
        before: "测试流逝".into(),
        after: "测试流式".into(),
        commit_at: Instant::now() + Duration::from_secs(8),
    });

    // When recording=true, revert cancels safely without touching pending_learn or target.
    revert_last_rewrite(
        &mut last_revert,
        &opts,
        Stage::Recording,
        true,
        false,
        &mut rec,
        &mut last_sent,
        &mut last_gap,
        &mut pending_snap,
        &mut pending_edit,
        &mut history,
        &mut pending_learn,
    );
    assert!(last_revert.is_none());
    assert!(!tray::can_revert_rewrite());
    assert!(pending_learn.is_some());
}

#[test]
fn audit_fixes_cover_elevated_post_rewrite_engine_rollback_and_hook_path() {
    let dir = std::env::temp_dir().join(format!("ouuutput-audit-fix-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let conf_file = dir.join("ouuutput.conf");
    std::fs::write(&conf_file, "asr_engine = xasr\n").unwrap();

    let st = Settings::default();
    let mut cli = headless_cfg_args();
    cli.extend([
        "--rewrite-mode".into(),
        "cloud".into(),
        "--rewrite-cloud-url".into(),
        "https://example.com/v1/chat/completions".into(),
        "--rewrite-cloud-model".into(),
        "fast-model".into(),
        "--post-commit-hook".into(),
        "tools/sample_hook.py".into(),
    ]);
    let a = Args { cli: &cli, st: &st };
    let mut c = cfg(&a).expect("cfg");
    assert_eq!(c.asr_engine, "xasr");
    assert!(!c.post_rewrite_strict_private);

    // 1) Relative post_commit_hook resolves against repo root rather than arbitrary CWD.
    let resolved_hook = c.post_commit_hook.as_deref().unwrap();
    assert!(std::path::Path::new(resolved_hook).is_absolute());
    assert!(resolved_hook.ends_with("sample_hook.py"));

    // 2) Elevated window (empty exe name) is allowed into post_rewrite when strict_private=false
    //    and safely falls back to Tier3HudOnly inside inject::classify_post_rewrite_tier.
    let guard_hwnd: isize = 0x1234;
    let sensitive_non_strict = is_sensitive_target(guard_hwnd, &c);
    assert!(!sensitive_non_strict);
    assert!(can_request_post_rewrite(
        false,
        false,
        sensitive_non_strict,
        false,
        false,
        true,
        true,
        true,
        false,
        guard_hwnd,
        false,
        true,
        &c,
        "测试正文",
    ));
    assert_eq!(
        inject::classify_post_rewrite_tier(
            "auto",
            inject::KeyMode::Keys,
            guard_hwnd,
            "",
            "Chrome_WidgetWin_1",
            true,
            true,
            false,
            false,
            &[],
        ),
        inject::PostRewriteTier::Tier3HudOnly
    );

    // With strict_private=true, unreadable exe name fails closed and blocks cloud request.
    let mut c_strict = c.clone();
    c_strict.post_rewrite_strict_private = true;
    // Empty exe simulation via direct predicate check (hwnd=0 represents unavailable target metadata).
    assert!(is_sensitive_target(0, &c_strict));

    // 3) Async ASR engine switch rollback on failure leaves ouuutput.conf and index untouched;
    //    success updates cfg, atomic index, tray flags, and persists conf_file.
    let fail_idx = apply_engine_switch_outcome(&mut c, "tinyasr", "xasr", false, Some(&conf_file));
    assert_eq!(fail_idx, 0);
    assert_eq!(c.asr_engine, "xasr");
    assert_eq!(ASR_ENGINE_IDX.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(std::fs::read_to_string(&conf_file).unwrap().trim(), "asr_engine = xasr");

    let ok_idx = apply_engine_switch_outcome(&mut c, "tinyasr", "xasr", true, Some(&conf_file));
    assert_eq!(ok_idx, 1);
    assert_eq!(c.asr_engine, "tinyasr");
    assert_eq!(ASR_ENGINE_IDX.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert!(std::fs::read_to_string(&conf_file).unwrap().contains("asr_engine = tinyasr"));
    // 4) PendingLearn stays buffered while its post_id is still active in last_revert,
    //    allowing late (8s..120s) revert to cancel learning cleanly.
    let now = Instant::now();
    let pl = PendingLearn {
        post_id: 99,
        before: "流逝".into(),
        after: "流式".into(),
        commit_at: now - Duration::from_secs(1),
    };
    assert!(!post_rewrite::should_flush_pending_learn(&pl, Some(99), false, now));
    assert!(post_rewrite::should_flush_pending_learn(&pl, None, false, now));
    assert!(post_rewrite::should_flush_pending_learn(&pl, Some(99), true, now));

    // 5) Hotkey Down during async engine switch (start=false, recording=false, side_dead=false)
    //    must NOT fall into Stage::Tail / Stage::AwaitFinal deadlock.
    assert!(!should_enter_tail_on_down(false, false));
    assert!(!should_enter_tail_on_down(false, true));
    assert!(!should_enter_tail_on_down(true, true));
    assert!(should_enter_tail_on_down(true, false));

    ASR_ENGINE_IDX.store(0, std::sync::atomic::Ordering::Relaxed);
    let _ = std::fs::remove_dir_all(&dir);
}


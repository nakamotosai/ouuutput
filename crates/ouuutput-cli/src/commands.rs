use super::*;

// ---------------------------------------------------------------- devices
pub(super) fn cmd_devices() -> Result<()> {
    let mics = audio::list_mics()?;
    if mics.is_empty() {
        println!("没有找到输入设备");
        return Ok(());
    }
    println!("{:<3} {:<46} {:>3} {:>7} {:<10}", "#", "NAME", "CH", "RATE", "FORMAT");
    for (i, m) in mics.iter().enumerate() {
        println!(
            "{:<3} {:<46} {:>3} {:>7} {:<10}{}",
            i,
            clip(&m.name, 46),
            m.channels,
            m.sample_rate,
            m.sample_format,
            if m.is_default { "  [默认]" } else { "" }
        );
    }
    Ok(())
}

// ------------------------------------------------------------ probe/record
fn report_stats(cap: &audio::Capture) {
    println!(
        "[stats] 出帧={} 原始样本={} 丢帧={} 流错误={} 回调内新开缓冲={}",
        cap.stats.frames_out.load(Ordering::Relaxed),
        cap.stats.samples_in.load(Ordering::Relaxed),
        cap.stats.frames_dropped.load(Ordering::Relaxed),
        cap.stats.stream_errors.load(Ordering::Relaxed),
        // T6.3 的判据:这个数**只在开头涨几下**(帧池先装满),之后就不再涨 ——
        // 涨个不停说明下游没把缓冲还回来,实时回调又变成会分配的地方了。
        cap.stats.pool_misses.load(Ordering::Relaxed),
    );
}

pub(super) fn cmd_record(args: &[String], a: &Args) -> Result<()> {
    let out = args
        .iter()
        .find(|x| !x.starts_with("--"))
        .ok_or_else(|| anyhow::anyhow!("缺少输出路径：ouuutput record <out.wav>"))?
        .clone();
    let seconds = match a.s("seconds", "--seconds") {
        Some(v) => v.trim().parse::<f64>()?,
        None => 5.0,
    };
    let device = a.s("device", "--device");
    let cap = audio::start(device.as_deref())?;
    println!(
        "[record] 设备={} 源={}Hz/{}ch → {}Hz/mono {:.1}s",
        cap.device_name,
        cap.src_sample_rate,
        cap.src_channels,
        audio::TARGET_RATE,
        seconds
    );
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    let mut samples = Vec::new();
    while Instant::now() < deadline {
        match cap.rx.recv_timeout(Duration::from_millis(250)) {
            Ok(f) => samples.extend_from_slice(&f),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    wav::write_pcm16_mono(&out, audio::TARGET_RATE, &samples)?;
    println!(
        "[record] 写出 {} 样本 / {:.2}s → {}",
        samples.len(),
        samples.len() as f64 / audio::TARGET_RATE as f64,
        out
    );
    report_stats(&cap);
    Ok(())
}

pub(super) fn cmd_probe(a: &Args) -> Result<()> {
    let seconds = match a.s("seconds", "--seconds") {
        Some(v) => v.trim().parse::<f64>()?,
        None => 10.0,
    };
    let device = a.s("device", "--device");
    let cap = audio::start(device.as_deref())?;
    println!(
        "[probe] 设备={} 源={}Hz/{}ch → {}Hz/mono  期望帧间隔={}ms",
        cap.device_name,
        cap.src_sample_rate,
        cap.src_channels,
        audio::TARGET_RATE,
        audio::FRAME_MS
    );
    println!("[probe] 开始采集，请正常说话……");
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    let mut last: Option<Instant> = None;
    let mut deltas: Vec<f64> = Vec::new();
    while Instant::now() < deadline {
        match cap.rx.recv_timeout(Duration::from_millis(250)) {
            Ok(f) => {
                // 探针也是**下游**,用完就得还 —— 帧池靠这个循环起来(T6.3 零分配)。
                cap.recycle(f);
                let now = Instant::now();
                if let Some(p) = last {
                    deltas.push((now - p).as_secs_f64() * 1000.0);
                }
                last = Some(now);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    match metrics::summarize(deltas) {
        Some(s) => {
            let e = audio::FRAME_MS as f64;
            println!("[probe] 帧间隔(ms): {s}");
            println!(
                "[probe] 相对期望 {e:.0}ms 的偏差: p50={:+.1}ms p95={:+.1}ms max={:+.1}ms",
                s.p50 - e,
                s.p95 - e,
                s.max - e
            );
            if s.max - e > 100.0 {
                println!("[probe] ⚠ 最大间隔超标，采集路径有卡顿");
            }
        }
        None => println!("[probe] 没有采到任何帧"),
    }
    report_stats(&cap);
    Ok(())
}


// ------------------------------------------------------------------ replay
pub(super) fn cmd_replay(args: &[String], a: &Args) -> Result<()> {
    let path = args
        .iter()
        .find(|x| !x.starts_with("--"))
        .ok_or_else(|| anyhow::anyhow!("缺少 WAV：ouuutput replay <in.wav>"))?
        .clone();
    let c = cfg(a)?;
    let dry = a.b("dry_run", "--dry-run", "--no-dry-run", false);
    let streaming = a.b("stream", "--stream", "--no-stream", true);
    let max_bs = a.u("max_backspace", "--max-backspace", 8)?;

    let mut side = c.spawn(streaming)?;
    let samples =
        wav::read_as_pcm16_mono_16k(&path).with_context(|| format!("读取 WAV 失败: {path}"))?;
    println!(
        "[replay] {}  {:.2}s  {} 样本  dry_run={} stream={}",
        Path::new(&path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default(),
        samples.len() as f64 / audio::TARGET_RATE as f64,
        samples.len(),
        dry,
        streaming
    );

    let mut wr = inject::StreamWriter::new(max_bs, streaming);
    let hwnd = if dry { 0 } else { inject::focused_window() };
    let replay_sensitive = !dry && is_sensitive_target(hwnd, &c);
    let mut turn = side.begin_turn_with_sensitivity(1, replay_sensitive)?;
    let epoch = hotkey::user_epoch();
    if !dry {
        anyhow::ensure!(side.sequenced, "旧侧车仅支持 --dry-run 回放");
        wr.set_mode(inject::target_key_mode("auto"));
        wr.bind(hwnd, epoch)?;
    }
    let t0 = Instant::now();
    let ui = Ui {
        log: None,
        dry,
        max_bs,
        t0,
        focus_ok: true,
        user_ok: true,
        practice: false,
        sensitive: replay_sensitive,
    };
    let mut consume = |m: Msg| -> Result<bool> {
        let finish = matches!(&m,Msg::Final{reason,..} if reason=="finish");
        let endpoint = matches!(&m,Msg::Final{reason,..} if reason=="endpoint");
        anyhow::ensure!(!matches!(&m, Msg::Error { .. }), "回放识别中止，未重新投递");
        anyhow::ensure!(!handle_msg(m, &mut wr, &ui), "回放写入未核验，已停止");
        if endpoint && !dry {
            wr.abandon();
            wr.reset()?;
            wr.bind(hwnd, epoch)?;
        }
        Ok(finish)
    };
    let mut buf: Vec<Msg> = Vec::new();

    for chunk in samples.chunks(audio::FRAME_SAMPLES) {
        side.send_audio(chunk)?;
        side.drain(&mut buf);
        for m in turn.accept_batch(buf.drain(..), false) {
            consume(m)?;
        }
        // 按采样的真实节奏喂（半速，够逼近实时又不至于太慢）
        std::thread::sleep(Duration::from_millis(audio::FRAME_MS as u64 / 2));
    }
    // Same model-specific right context as the worker, but no microphone involved.
    side.pad_silence(tail_of(a)?.pad_ms, 0.0005)?;
    side.finish()?;

    let deadline = Instant::now() + Duration::from_secs(8);
    let mut got_final = false;
    while Instant::now() < deadline && !got_final {
        side.drain(&mut buf);
        for m in turn.accept_batch(buf.drain(..), true) {
            got_final |= consume(m)?;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    anyhow::ensure!(got_final, "识别侧车未按期返回 finish，未重发");
    println!(
        "[replay] 完成：上屏 {} 字，退格 {} 次，最终屏幕内容 = \"{}\"",
        wr.typed_chars,
        wr.backspaces,
        if replay_sensitive { "[sensitive redacted]" } else { wr.injected() }
    );
    Ok(())
}

// ------------------------------------------------------------------ render
pub(super) fn cmd_render(args: &[String], a: &Args) -> Result<()> {
    // 只收真正的文本参数：跳过 --选项 以及它后面紧跟的值
    let mut text: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i].starts_with("--") {
            i += 1;
            if i < args.len() && !args[i].starts_with("--") {
                i += 1;
            }
            continue;
        }
        text.push(args[i].clone());
        i += 1;
    }
    let text = if text.is_empty() {
        "二零二五年三月十五日下午三点十五分开会我们讨论百分之三十七的增长".to_string()
    } else {
        text.join(" ")
    };
    let c = cfg(a)?;
    let mut side = c.spawn(false)?;
    println!(
        "[render] 模型={} 标点={} ITN={}",
        side.model,
        if side.punct { "开" } else { "关" },
        if side.itn { "开" } else { "关" }
    );
    println!("[render] 输入: {text}");
    side.send_render(&text)?;
    match side.wait_rendered(Duration::from_secs(20)) {
        Some(Msg::Rendered { text, ms }) => {
            println!("[render] 输出: {text}   ({ms:.1}ms)");
        }
        _ => eprintln!("[render] 没等到结果"),
    }
    Ok(())
}

// ------------------------------------------------------------------ config
pub(super) fn cmd_config(a: &Args, root: &Path) -> Result<()> {
    let c = cfg(a)?;
    println!("仓库根    : {}", root.display());
    println!(
        "配置文件  : {}",
        a.st
            .source
            .clone()
            .unwrap_or_else(|| format!("(无，可新建 {})", root.join(CONF_NAME).display()))
    );
    if !a.st.is_empty() {
        println!("配置项    : {}", a.st.keys().join(", "));
    }
    println!("Python    : {}", c.python.display());
    println!("sidecar   : {}", c.script.display());
    println!("ASR 引擎  : {}", c.asr_engine);
    println!("ASR 模型  : {}", c.model_dir.display());
    println!(
        "语义纠错  : {} (本地模型={})",
        c.rewrite_mode,
        if rewrite_local_ready(&c.rewrite_local_model, &c.rewrite_local_server) {
            "就绪"
        } else {
            "未安装"
        }
    );
    println!(
        "标点模型  : {}",
        c.punct_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(关闭)".into())
    );
    println!(
        "热词表    : {}",
        c.hotwords
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(无)".into())
    );
    println!("线程数    : {}", c.threads);
    println!("beam      : {}", if c.beam { "开" } else { "关" });
    println!("ITN       : {}", if c.itn { "开" } else { "关" });
    println!(
        "标点策略  : {}",
        if c.punct_mode == "space" {
            "space（中文标点转空格，问号保留）"
        } else {
            "keep（原样）"
        }
    );
    println!("英文合并  : {}", if c.merge_terms { "开" } else { "关" });
    println!(
        "二遍重打  : {}",
        if c.twopass {
            format!(
                "开(松键后用 {} 整句重解)",
                c.twopass_model_dir
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            )
        } else {
            "关(流式一次成型)".to_string()
        }
    );
    println!(
        "目标核验  : 开；额外诊断 {}",
        if c.focus_guard { "开" } else { "关" }
    );
    // 上屏方式:把原始策略原样打出来 —— 名单形式(on:pebrel.exe)光看标签看不出是谁
    let (label, list) = match c.ime_wmchar.split_once(':') {
        Some((h, l)) => (h.trim(), l.trim()),
        None => (c.ime_wmchar.trim(), ""),
    };
    let label = match label {
        "on" | "wmchar" => "消息通道(流式)",
        "nostream" | "final" => "消息通道(整句一次,不流式)",
        "pebrel" | "compose" => "Pebrel 控制面(组合态缓冲层),其余窗口按 auto 判",
        "tsf" => "TSF 组合态(写进应用的编辑上下文;没被激活的窗口按 auto 判)",
        "off" | "keys" | "input" => "键盘注入(强制)",
        _ => "auto(输入法吃字母的窗口改走消息通道:经典控件 / Qt 窗口)",
    };
    if list.is_empty() {
        println!("上屏方式  : {label}");
    } else {
        println!("上屏方式  : {label},名单 {list}(名单外按 auto 判)");
    }
    // 边缘光三项:显示**配置里那份**(命令行 > conf > 默认),和别的项一个口径。
    // 这里不能用 overlay 的运行时值 —— 那是 `run` 启动时才设的,`config` 不跑那条路。
    // 越界按 overlay 的上下限夹住后再显示:写 `9999` 与实际生效不一致时,得看得出来。
    {
        use ouuutput_core::overlay as ov;
        let raw_spread = a.u("edge_spread", "--edge-spread", 56)? as i32;
        let raw_peak = a.f("edge_peak", "--edge-peak", 0.42)? as f32;
        let raw_speed = a.f("edge_speed", "--edge-speed", 1.0)? as f32;
        let spread = raw_spread.clamp(ov::EDGE_SPREAD_MIN, ov::EDGE_SPREAD_MAX);
        let peak = raw_peak.clamp(ov::EDGE_PEAK_MIN, ov::EDGE_PEAK_MAX);
        let speed = raw_speed.clamp(ov::EDGE_SPEED_MIN, ov::EDGE_SPEED_MAX);
        let clamped = if spread != raw_spread || peak != raw_peak || speed != raw_speed {
            "(越界已夹到上下限)"
        } else {
            ""
        };
        println!(
            "边缘光参数: 带宽 {spread}px / 亮度 {peak:.2} / 速度 {speed:.1}× / 帧率 {fps}(托盘改前三项;帧率与越界值都会就近夹到合法档){clamped}",
            fps = if a.u("edge_fps", "--edge-fps", 60)? <= 45 { 30 } else { 60 },
        );
    }
    {
        let h_tint = HaloTint::from_conf(&a.s("halo_tint", "--halo-tint").unwrap_or_else(|| "blue".into()));
        let hc = halo_cfg_of(a)?;
        println!(
            "流光光晕  : 配色 {} / 模糊 {:.0}px / 流速 {:.2}× / 波峰 {:.0}px / 波谷 {:.0}px / 起伏 {:.2} / 亮度 {:.2} / 外线 {:.2}",
            h_tint.label(), hc.blur_radius, hc.flow_speed, hc.peak_thickness, hc.valley_thickness, hc.dynamics, hc.opacity, hc.rim_opacity
        );
    }
    println!("上下文偏置: {}", if c.ctx_bias { "开" } else { "关" });
    println!("渲染节拍  : {}ms", c.throttle_ms);
    {
        let t = tail_of(a)?;
        println!(
            "尾巴      : 松手后最少收 {}ms / 安静 {}ms 收工 / 上限 {}ms / 补 {}ms 底噪（RMS {:.3}）",
            t.min_ms, t.quiet_ms, t.max_ms, t.pad_ms, t.rms
        );
    }
    println!(
        "热键      : {}",
        a.s("hotkey", "--hotkey").unwrap_or_else(|| "rightctrl".into())
    );
    println!(
        "说话方式  : {}",
        if a.b("toggle", "--toggle", "--hold", false) {
            "按一下开始/再按一下结束"
        } else {
            "按住说话"
        }
    );
    println!(
        "流式上屏  : {}",
        if a.b("stream", "--stream", "--no-stream", false) {
            "开（直接逐字写入目标窗口）"
        } else {
            "关（默认：HUD 内实时流式修订，松键一次直投）"
        }
    );
    let om = match a.s("overlay_mode", "--overlay-mode").as_deref() {
        // Some("bar") => 1,  // 细条已注释停用
        Some("orb") => 2,
        // Some("edge") => 3, // 边缘光已注释停用
        Some("halo") => 4,
        Some("ring") => 5,
        Some("off") => 0,
        _ => 4,
    };
    println!(
        "悬浮显示  : {}",
        match om {
            // 1 => "细条（只显示文字，半透明）",
            2 => "悬浮声波（流体弦波）",
            // 3 => "屏幕边缘光",
            4 => "流光光晕（柔波环绕）",
            5 => "纯白流体圆环（透明中心）",
            _ => "关",
        }
    );
    println!(
        "麦克风    : {}",
        match a.b("lazy_mic", "--lazy-mic", "--warm-mic", false) {
            true => "按需开麦",
            false => "常驻预热",
        }
    );
    let streaming = a.b("stream", "--stream", "--no-stream", false);
    println!("贴后改写  : {} (max_bs={}, ratio={:.2}, window={}ms)", c.effective_post_rewrite(streaming), c.post_rewrite_max_bs, c.post_rewrite_max_ratio, c.post_rewrite_window_ms);
    println!("sidecar   : {}", c.asr_args(streaming).join(" "));
    Ok(())
}



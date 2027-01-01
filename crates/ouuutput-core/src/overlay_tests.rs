use super::*;

// T6.4:画 N 帧,DWrite 的 factory / TextFormat / 画刷只该各建**一次**。
//
// 判据用**计数**而不是计时:计时在这台机器上会被调度噪声淹没(CI 上更飘),
// 而"重建了几次"是确定的整数 —— 一旦退化回"每帧重建",这条立刻红。
// T6.4 的判据**不做成单测**:这个文件里能建的只是内存 DC + D2D 目标,而 DWrite 的
// **文字**绘制在那条路上会挂住(实测:测试名打印出来之后 240s 超时)。生产里画字是在
// 有窗口、有消息循环的那条线程上 —— 判据因此改成 `examples/dwritecache.rs` 探针:
// 真窗口里推 N 帧,再读 `dwrite_create_counts()`。
// (这里原来挂着一个 `#[test]`,函数体已被上面那段结论取代 → 它成了重复属性,
//  会让下面那个用例被注册两次(实测:同一行 test 结果打印两遍)。已删。)

/// 回归：D2D 目标失效后必须丢掉缓存，并在下一帧重建。
///
/// 真实触发条件是 GPU 驱动报错 / 睡眠唤醒后的设备丢失：旧代码只
/// eprintln、继续复用死 target，边缘光会永久消失（用户实测报过）。
/// 这里用「已删除的 DC」当替身，让 BindDC 必然失败。
#[test]
fn d2d_target_cache_recovers_after_failure() {
    unsafe {
        let mem_dc = CreateCompatibleDC(0);
        assert!(mem_dc != 0, "CreateCompatibleDC failed");
        let bmi = BitmapInfo {
            header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: 64,
                bi_height: -64,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                bi_size_image: 64 * 64 * 4,
                ..Default::default()
            },
            colors: [0; 3],
        };
        let mut bits: *mut u8 = ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &bmi, 0, &mut bits, 0, 0);
        assert!(dib != 0 && !bits.is_null(), "CreateDIBSection failed");
        let old_bmp = SelectObject(mem_dc, dib);

        let rc = Rect {
            left: 0,
            top: 0,
            right: 64,
            bottom: 64,
        };

        let mut drew = false;
        with_target(mem_dc, &rc, std::slice::from_ref(&rc), (0.0, 0.0), |_| drew = true);
        assert!(drew, "健康 target 应执行绘制");
        assert!(
            RT.with(|s| s.borrow().is_some()),
            "健康绘制后应留下缓存"
        );

        // 失败替身：先建再删，留下的句柄保证 BindDC 失败
        let stale = CreateCompatibleDC(0);
        assert!(stale != 0);
        DeleteDC(stale);
        with_target(stale, &rc, std::slice::from_ref(&rc), (0.0, 0.0), |_| {});
        assert!(
            RT.with(|s| s.borrow().is_none()),
            "BindDC 失败后必须丢弃缓存（旧 bug：继续复用死 target）"
        );

        // 下一帧用健康 DC：必须重建并继续画
        let mut drew_again = false;
        with_target(mem_dc, &rc, std::slice::from_ref(&rc), (0.0, 0.0), |_| drew_again = true);
        assert!(drew_again, "缓存重建后应继续绘制");
        assert!(RT.with(|s| s.borrow().is_some()));

        // 先清缓存再收尾,别让 target 绑着已删除的 DC
        RT.with(|s| *s.borrow_mut() = None);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(dib);
        DeleteDC(mem_dc);
    }
}

/// 回归:`clear_rect` 只抹给定矩形 —— 脏矩形的正确性全押在它身上。
///
/// 关键的一条是**裁剪**:矩形可能被屏幕边界钳成负坐标或超出画布,
/// 越界写不是"画错"而是踩内存。
#[test]
fn clear_rect_zeroes_only_that_rect() {
    let (w, h) = (8i32, 4i32);
    let mut buf = vec![0xFFu8; (w * h * 4) as usize];
    unsafe {
        clear_rect(
            buf.as_mut_ptr(),
            w,
            h,
            &Rect { left: -2, top: 1, right: 3, bottom: 3 },
        );
    }
    for y in 0..h {
        for x in 0..w {
            let a = buf[((y * w + x) * 4 + 3) as usize];
            let inside = (1..3).contains(&y) && (0..3).contains(&x);
            assert_eq!(a == 0, inside, "({x},{y}) 该清/不该清判断错了");
        }
    }
    // 空矩形(账本里的"没用到的槽位")必须什么都不做
    let mut buf2 = vec![0xFFu8; (w * h * 4) as usize];
    unsafe { clear_rect(buf2.as_mut_ptr(), w, h, &EMPTY_RECT) };
    assert!(buf2.iter().all(|b| *b == 0xFF));
}

/// 回归:`content_rects` 必须把内容**圈得住**(圈不住 = 屏幕上留残留)。
#[test]
fn content_rects_covers_drawn_area() {
    let (sw, sh) = (1920, 1080);
    // 细条/悬浮球:内容面板本身
    let panel = Rect { left: 100, top: 200, right: 400, bottom: 260 };
    let bar = content_rects(Mode::Bar, &panel, sw, sh);
    assert!(
        bar[0].left <= panel.left
            && bar[0].top <= panel.top
            && bar[0].right >= panel.right
            && bar[0].bottom >= panel.bottom
    );
    assert!(
        bar[1..].iter().all(|r| r.left >= r.right),
        "没用到的槽位应该是空矩形"
    );
    let orb = content_rects(Mode::Orb, &panel, sw, sh);
    assert_eq!(
        (orb[0].left, orb[0].top, orb[0].right, orb[0].bottom),
        (bar[0].left, bar[0].top, bar[0].right, bar[0].bottom)
    );

    // 边缘光:四条光带(顺序同 edge_geometry:上/右/下/左),贴边且向内延伸
    let e = content_rects(Mode::Edge, &Rect::default(), sw, sh);
    assert!(e[0].left <= 0 && e[0].top <= 0 && e[0].right >= sw && e[0].bottom > 0);
    assert!(e[1].left > 0 && e[1].left < sw && e[1].right >= sw && e[1].bottom >= sh);
    assert!(e[2].left <= 0 && e[2].right >= sw && e[2].top > 0 && e[2].bottom >= sh);
    assert!(e[3].left <= 0 && e[3].right > 0 && e[3].top <= 0 && e[3].bottom >= sh);

    // 流光光晕:同样覆盖四条贴边带
    let h = content_rects(Mode::Halo, &Rect::default(), sw, sh);
    assert!(h[0].left <= 0 && h[0].top <= 0 && h[0].right >= sw && h[0].bottom > 0);
    assert!(h[1].left > 0 && h[1].left < sw && h[1].right >= sw && h[1].bottom >= sh);
    assert!(h[2].left <= 0 && h[2].right >= sw && h[2].top > 0 && h[2].bottom >= sh);
    assert!(h[3].left <= 0 && h[3].right > 0 && h[3].top <= 0 && h[3].bottom >= sh);
}

/// 回归:Halo 渲染的像素必须严格落在 content_rects 内、满足预乘 BGRA 约束、且默认参数与电光蓝生效。
#[test]
fn halo_pixels_stay_inside_content_rects_and_valid_premultiplied() {
    let (sw, sh) = (960i32, 600i32);
    let mut buf = vec![0u8; (sw * sh * 4) as usize];
    set_halo_tint(HaloTint::Blue);
    set_halo_config(GLOW_CONFIG);
    unsafe {
        paint_halo_with_time(buf.as_mut_ptr(), sw, sh, 1.0, 1.5);
    }
    let rects = content_rects(Mode::Halo, &Rect::default(), sw, sh);
    let in_rects = |x: i32, y: i32| {
        rects.iter().any(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
    };
    let mut max_edge_a = 0u8;
    let mut edge_blue_gt_red = false;
    for y in 0..sh {
        for x in 0..sw {
            let off = ((y * sw + x) * 4) as usize;
            let (b, g, r, a) = (buf[off], buf[off + 1], buf[off + 2], buf[off + 3]);
            assert!(b <= a && g <= a && r <= a, "预乘 alpha 越界 ({x},{y}): [{b},{g},{r},{a}]");
            if !in_rects(x, y) {
                assert_eq!((b, g, r, a), (0, 0, 0, 0), "({x},{y}) 超出 content_rects 脏区");
            }
            if y == 4 && x == sw / 2 {
                max_edge_a = max_edge_a.max(a);
                edge_blue_gt_red = b > r;
            }
        }
    }
    assert!(max_edge_a > 60, "顶部烟雾光晕太暗: a={max_edge_a}");
    assert!(edge_blue_gt_red, "默认电光蓝应该蓝通道大于红通道");

    // verify organic FBM smoke contrast along top edge (not a flat uniform gradient)
    let mut row_min = 255u8;
    let mut row_max = 0u8;
    for x in 100..(sw - 100) {
        let a = buf[((14 * sw + x) * 4 + 3) as usize];
        row_min = row_min.min(a);
        row_max = row_max.max(a);
    }
    assert!(row_max.saturating_sub(row_min) > 25, "烟雾应具有明显明暗云团起伏: min={row_min}, max={row_max}");

    // center must be completely untouched
    let c_off = (((sh / 2) * sw + (sw / 2)) * 4) as usize;
    assert_eq!(&buf[c_off..c_off + 4], &[0, 0, 0, 0]);

    // level == 0.0 must draw nothing
    let mut zero_buf = vec![0u8; (sw * sh * 4) as usize];
    unsafe {
        paint_halo_with_time(zero_buf.as_mut_ptr(), sw, sh, 0.0, 1.5);
    }
    assert!(zero_buf.iter().all(|&v| v == 0));
}

#[test]
fn halo_new_palettes_and_spread_presets_render_distinctly() {
    let (sw, sh) = (640i32, 400i32);
    let mut cyber = vec![0u8; (sw * sh * 4) as usize];
    set_halo_tint(HaloTint::Cyberpunk);
    let mut cfg = GLOW_CONFIG;
    cfg.blur_radius = 28.0;
    cfg.peak_thickness = 20.0;
    cfg.valley_thickness = 8.0;
    set_halo_config(cfg);
    unsafe {
        paint_halo_with_time(cyber.as_mut_ptr(), sw, sh, 1.0, 1.5);
    }
    // 赛博霓虹应在边缘呈现出高饱和品红/青色像素，且不能发黑或全零
    let non_zero_compact = cyber.as_chunks::<4>().0.iter().filter(|p| p[3] > 12).count();
    assert!(non_zero_compact > 2000, "赛博霓虹渲染面积过小: {non_zero_compact}");

    let mut wide = vec![0u8; (sw * sh * 4) as usize];
    set_halo_tint(HaloTint::Sunset);
    cfg.blur_radius = 86.0;
    cfg.peak_thickness = 54.0;
    cfg.valley_thickness = 20.0;
    set_halo_config(cfg);
    unsafe {
        paint_halo_with_time(wide.as_mut_ptr(), sw, sh, 1.0, 1.5);
    }
    let non_zero_wide = wide.as_chunks::<4>().0.iter().filter(|p| p[3] > 12).count();
    assert!(
        non_zero_wide > non_zero_compact,
        "宽广范围({non_zero_wide})应显著大于紧凑范围({non_zero_compact})"
    );
    // 恢复默认，避免污染同进程其他测试
    set_halo_tint(HaloTint::Blue);
    set_halo_config(GLOW_CONFIG);
}

#[test]
fn halo_spread_transitions_never_leave_inner_border_line() {
    // 回归：切换 紧凑 ↔ 标准 ↔ 宽广 或不同分辨率时，l1_u64 不可残留旧帧亮边导致内侧出现竖线
    let mut wide = GLOW_CONFIG;
    wide.blur_radius = 86.0;
    wide.peak_thickness = 54.0;
    wide.valley_thickness = 20.0;
    wide.opacity = 0.98;
    let mut compact = GLOW_CONFIG;
    compact.blur_radius = 28.0;
    compact.peak_thickness = 20.0;
    compact.valley_thickness = 8.0;
    for &(sw, sh, s) in &[
        (1920i32, 1080i32, 1.0f32),
        (2560i32, 1440i32, 1.25f32),
        (2560i32, 1600i32, 1.50f32),
        (1440i32, 1088i32, 1.25f32),
    ] {
        let mut buf = vec![0u8; (sw * sh * 4) as usize];
        set_halo_tint(HaloTint::Cyberpunk);
        for &(cfg, t) in &[(GLOW_CONFIG, 1.0), (wide, 1.2), (compact, 1.4), (GLOW_CONFIG, 1.6), (wide, 1.8)] {
            set_halo_config(cfg);
            buf.fill(0);
            unsafe { paint_halo_with_time_cfg(buf.as_mut_ptr(), sw, sh, 1.0, t, &cfg, s); }
            let reach = halo_reach_px_cfg(&cfg, sw, sh, s);
            let py = sh / 2;
            for px in (sw - reach - 12).max(0)..(sw - reach + 4).min(sw) {
                let a = buf[((py * sw + px) * 4 + 3) as usize];
                assert!(
                    a <= 2,
                    "内边界出现亮线残留: sw={sw} s={s} reach={reach} px={px} (offset={}) alpha={a}",
                    px - (sw - reach)
                );
            }
            for px in (reach - 4).max(0)..(reach + 12).min(sw) {
                let a = buf[((py * sw + px) * 4 + 3) as usize];
                assert!(a <= 2, "左侧内边界出现亮线残留: sw={sw} s={s} reach={reach} px={px} alpha={a}");
            }
            let px_mid = sw / 2;
            for y in (reach - 4).max(0)..(reach + 12).min(sh) {
                let a = buf[((y * sw + px_mid) * 4 + 3) as usize];
                assert!(a <= 2, "顶部内边界出现亮线残留: sw={sw} s={s} reach={reach} py={y} alpha={a}");
            }
        }
    }
    set_halo_tint(HaloTint::Blue);
    set_halo_config(GLOW_CONFIG);
}
#[test]
fn orb_silk_wave_naked_premultiplied_and_palette_sensitive() {
    let (sw, sh) = (400i32, 160i32);
    let panel = Rect { left: 100, top: 50, right: 296, bottom: 102 };
    let mut buf = vec![0u8; (sw * sh * 4) as usize];
    unsafe {
        paint_orb_silk_wave_at(
            buf.as_mut_ptr(),
            sw,
            sh,
            &panel,
            1.0,
            0.75,
            0.70,
            0.78,
            0.72,
            1.2,
            HaloTint::Cyberpunk,
            1.0,
        );
    }
    let mut bright_px = 0usize;
    for y in 0..sh {
        for x in 0..sw {
            let off = ((y * sw + x) * 4) as usize;
            let (b, g, r, a) = (buf[off], buf[off + 1], buf[off + 2], buf[off + 3]);
            assert!(b <= a && g <= a && r <= a, "预乘 alpha 越界 ({x},{y}): [{b},{g},{r},{a}]");
            let inside = x >= panel.left && x < panel.right && y >= panel.top && y < panel.bottom;
            if !inside {
                assert_eq!((b, g, r, a), (0, 0, 0, 0), "不应画到 panel 之外");
            }
            if a > 80 {
                bright_px += 1;
            }
        }
    }
    assert!(bright_px > 200, "说话时应画出清晰弦波: bright_px={bright_px}");
    // 顶部与左右边界不能有胶囊框线（border-free 验收）
    for x in panel.left..panel.right {
        let top_a = buf[((panel.top * sw + x) * 4 + 3) as usize];
        assert!(top_a <= 2, "顶部不应有胶囊边框: x={x} a={top_a}");
    }
    let left_mid_a = buf[(((panel.top + 26) * sw + panel.left) * 4 + 3) as usize];
    assert!(left_mid_a <= 2, "左侧不应有胶囊边框: a={left_mid_a}");

    // orb_alpha == 0.0（不说话默认消失）必须全零
    let mut zero_buf = vec![0u8; (sw * sh * 4) as usize];
    unsafe {
        paint_orb_silk_wave_at(
            zero_buf.as_mut_ptr(),
            sw,
            sh,
            &panel,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.2,
            HaloTint::Cyberpunk,
            1.0,
        );
    }
    assert!(zero_buf.iter().all(|&v| v == 0));

    // 换配色只改波的颜色：翡翠绿应该绿通道显著高于赛博霓虹
    let mut emerald_buf = vec![0u8; (sw * sh * 4) as usize];
    unsafe {
        paint_orb_silk_wave_at(
            emerald_buf.as_mut_ptr(),
            sw,
            sh,
            &panel,
            1.0,
            0.75,
            0.70,
            0.78,
            0.72,
            1.2,
            HaloTint::Emerald,
            1.0,
        );
    }
    let sum_g_em: u64 = emerald_buf.as_chunks::<4>().0.iter().map(|p| p[1] as u64).sum();
    let sum_r_em: u64 = emerald_buf.as_chunks::<4>().0.iter().map(|p| p[2] as u64).sum();
    assert!(sum_g_em > sum_r_em, "翡翠幽光波应绿大于红: g={sum_g_em} r={sum_r_em}");
}

#[test]
fn orb_pos_set_and_reset_dirty_roundtrip() {
    let _ = take_orb_pos_dirty();
    set_orb_pos(Some((320, 900)));
    assert_eq!(orb_pos(), Some((320, 900)));
    reset_orb_pos();
    assert_eq!(orb_pos(), None);
    assert_eq!(take_orb_pos_dirty(), Some(None));
    assert_eq!(take_orb_pos_dirty(), None);
}

#[test]
fn orb_adaptive_voice_gate_handles_quiet_mic_and_rejects_floor() {
    let mut s = State {
        mode: Mode::Orb,
        visible: true,
        orb_noise_floor: 0.0035,
        orb_peak_agc: 0.075,
        ..State::default()
    };
    // 实机底噪 RMS*6 ≈ 0.0012：不得误触发声波出现
    for _ in 0..10 {
        push_level_into(&mut s, 0.0012);
    }
    assert!(s.orb_last_voice.is_none(), "底噪不应触发声波淡入");
    // 实机低增益麦说话 RMS*6 ≈ 0.025（低于旧固定门限 0.055）：应立刻唤醒且归一化高度充沛
    push_level_into(&mut s, 0.025);
    assert!(s.orb_last_voice.is_some(), "真实低增益说话帧(0.025)必须唤醒声波");
    assert!(
        s.orb_level_norm > 0.35,
        "AGC 归一化应让柔和语音也有明显起伏: norm={}",
        s.orb_level_norm
    );
}
#[test]
fn orb_size_and_ring_size_presets_match_spec() {
    assert!(orb_dims(IndicatorSize::Small).0 < orb_dims(IndicatorSize::Medium).0);
    assert!(orb_dims(IndicatorSize::Medium).0 < orb_dims(IndicatorSize::Large).0);
    assert!(orb_dims(IndicatorSize::Medium).0 <= 160, "默认声波应比旧版更小巧");
    assert!(ring_dims(IndicatorSize::Small).0 < ring_dims(IndicatorSize::Medium).0);
    assert!(ring_dims(IndicatorSize::Medium).0 < ring_dims(IndicatorSize::Large).0);
    assert_eq!(IndicatorSize::from_conf("small"), IndicatorSize::Small);
    assert_eq!(IndicatorSize::from_conf("large"), IndicatorSize::Large);
    assert_eq!(IndicatorSize::from_conf("anything"), IndicatorSize::Medium);
}

#[test]
fn orb_and_ring_stay_visible_while_hotkey_held_even_when_silent() {
    let now = std::time::Instant::now();
    for mode in [Mode::Orb, Mode::Ring] {
        let mut s = State {
            mode,
            visible: true,
            orb_holding: true,
            orb_fading: false,
            orb_noise_floor: 0.0035,
            orb_peak_agc: 0.075,
            ..State::default()
        };
        // 没有任何声音输入，仅按着快捷键推进多帧：必须淡入到可见且保持 target=1.0
        for i in 0..25 {
            let (a, tgt, done) = tick_indicator_state(&mut s, 16.0, i as f32 * 0.016, false, now);
            assert_eq!(tgt, 1.0, "{mode:?} 按住快捷键即使静音也应保持 target_alpha=1.0");
            assert!(!done);
            if i == 24 {
                assert!(a > 0.9, "{mode:?} 按住后应平滑淡入接近 1.0: alpha={a}");
            }
        }
        assert!(s.orb_env > 0.06, "{mode:?} 按住时应维持柔和活体呼吸底噪包络: {}", s.orb_env);
        // 松开快捷键（fade_orb/fade_ring）：应切换为淡出并在结束后归零隐藏
        s.orb_holding = false;
        s.orb_fading = true;
        for _ in 0..80 {
            let _ = tick_indicator_state(&mut s, 20.0, 1.0, false, now);
        }
        assert_eq!(s.orb_alpha, 0.0, "{mode:?} 松开快捷键后必须淡出归零");
        assert!(!s.visible, "{mode:?} 淡出完成后必须隐藏");
    }
}

#[test]
fn ring_white_luminous_loop_has_transparent_center_and_premultiplied_alpha() {
    let (sw, sh) = (120i32, 120i32);
    let panel = Rect { left: 31, top: 31, right: 89, bottom: 89 }; // 58x58 中号白环
    let mut buf = vec![0u8; (sw * sh * 4) as usize];
    unsafe {
        paint_orb_white_ring_at(buf.as_mut_ptr(), sw, sh, &panel, 1.0, 0.45, 1.1, 1.0);
    }
    // 中心像素（60, 60）：视觉完全透明（仅允许 <=1 的热区命中保底 alpha，RGB=0）
    let c_off = ((60 * sw + 60) * 4) as usize;
    assert_eq!(
        (buf[c_off], buf[c_off + 1], buf[c_off + 2]),
        (0, 0, 0),
        "白环中心必须无任何填充色"
    );
    assert!(buf[c_off + 3] <= 1, "白环中心必须完全透明: a={}", buf[c_off + 3]);

    let mut bright_white_px = 0usize;
    for y in 0..sh {
        for x in 0..sw {
            let off = ((y * sw + x) * 4) as usize;
            let (b, g, r, a) = (buf[off], buf[off + 1], buf[off + 2], buf[off + 3]);
            assert!(b <= a && g <= a && r <= a, "预乘 alpha 越界 ({x},{y}): [{b},{g},{r},{a}]");
            let inside = x >= panel.left && x < panel.right && y >= panel.top && y < panel.bottom;
            if !inside {
                assert_eq!((b, g, r, a), (0, 0, 0, 0), "不应画到 panel 之外");
            }
            if a > 120 {
                assert_eq!((b, g, r), (b, b, b), "白环应该是纯粹白色");
                bright_white_px += 1;
            }
        }
    }
    assert!(bright_white_px > 60, "白环应该画出清晰连续的发光白线: bright={bright_white_px}");
}

#[test]
fn ring_sensitivity_presets_scale_quiet_speech_and_reject_floor() {
    let mut norms = [0.0f32; 3];
    for (idx, sens) in [RingSens::Low, RingSens::Medium, RingSens::High].iter().enumerate() {
        let mut s = State {
            mode: Mode::Ring,
            visible: true,
            orb_holding: true,
            orb_noise_floor: 0.0025,
            orb_peak_agc: 0.0,
            ..State::default()
        };
        for _ in 0..8 {
            push_level_with_sens(&mut s, 0.0012, *sens);
        }
        assert!(s.orb_last_voice.is_none(), "{sens:?} 不应把底噪 0.0012 误判为说话");
        push_level_with_sens(&mut s, 0.015, *sens);
        assert!(s.orb_last_voice.is_some(), "{sens:?} 柔和说话 0.015 应触发");
        norms[idx] = s.orb_level_norm;
    }
    assert!(
        norms[0] < norms[1] && norms[1] < norms[2],
        "白环灵敏度应严格递增: low={} < med={} < high={}",
        norms[0],
        norms[1],
        norms[2]
    );
    assert!(norms[1] >= 0.45, "中档白环在柔和说话 0.015 下应有充沛起伏: med={}", norms[1]);
}

/// 🔴 实测:被裁剪的 `Clear` 会不会动到画布上**没被清到**的地方。
///
/// 这条决定了「脏矩形清零」能不能做。`ID2D1DCRenderTarget` 的官方说明是
/// 「先画进一张内部位图,再用 GDI 贴回 DC」,但**没说贴的范围**:
/// 万一它每帧把整张内部位图原样贴回来,那"只清脏矩形"就是错的 ——
/// 内部位图里上一帧的旧内容会被贴回来,在屏幕上留鬼影,而且会盖掉我们
/// 按账本刚擦干净的区域(那样只能用"整块清"或改成累计区域,方案完全不同)。
///
/// 做法:第 1 帧在 A 画东西(此后 D2D 内部 A 处有内容);按真实流程把 A
/// **自己擦干净**(模拟账本里"清上一帧区域"这一步);第 2 帧只在 B 画、
/// 且只让 D2D 清 B —— 然后回头看 A 是不是又被贴上了内容。
///
/// 2026-10-31 本机(Direct2D 软件路径)结果:A 保持全透明 ⇒ 没被清到的地方
/// 不会被 D2D 改写,裁剪清零成立(AUDIT §5.1 的前提)。
#[test]
fn clipped_clear_keeps_untouched_area() {
    use windows::Win32::Graphics::Direct2D::Common as d2dc;
    unsafe {
        let n = 64;
        let mem_dc = CreateCompatibleDC(0);
        assert!(mem_dc != 0, "CreateCompatibleDC failed");
        let bmi = BitmapInfo {
            header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: n,
                bi_height: -n,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                bi_size_image: (n * n * 4) as u32,
                ..Default::default()
            },
            colors: [0; 3],
        };
        let mut bits: *mut u8 = ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &bmi, 0, &mut bits, 0, 0);
        assert!(dib != 0 && !bits.is_null(), "CreateDIBSection failed");
        let old_bmp = SelectObject(mem_dc, dib);
        ptr::write_bytes(bits, 0, (n * n * 4) as usize);

        let canvas = Rect {
            left: 0,
            top: 0,
            right: n,
            bottom: n,
        };
        let a = Rect { left: 8, top: 8, right: 24, bottom: 24 };
        let b = Rect { left: 40, top: 40, right: 56, bottom: 56 };
        // 画布上 (x,y) 处的 4 个字节(BGRA),第 4 个是 alpha
        let at = |x: i32, y: i32| -> [u8; 4] {
            let mut out = [0u8; 4];
            for (k, slot) in out.iter_mut().enumerate() {
                *slot = *bits.add((y as usize * n as usize + x as usize) * 4 + k);
            }
            out
        };
        let fill = |r: &Rect, color_word: u32| {
            with_target(mem_dc, &canvas, std::slice::from_ref(r), (0.0, 0.0), |t| {
                if let Ok(br) =
                    t.target.CreateSolidColorBrush(&argb(color_word) as *const _, None)
                {
                    t.target.FillRectangle(
                        &d2dc::D2D_RECT_F {
                            left: r.left as f32,
                            top: r.top as f32,
                            right: r.right as f32,
                            bottom: r.bottom as f32,
                        },
                        &br,
                    );
                }
            });
        };

        // 第 1 帧:清整块(把 A 写进 D2D 的内部位图),在 A 里画一块不透明的红
        fill(&a, 0xFF_FF0000);
        assert!(at(16, 16)[3] > 0, "第 1 帧后 A 应该有内容,否则这条测试没有意义");

        // 真实流程里「账本把上一帧区域擦掉」这一步
        for y in a.top..a.bottom {
            ptr::write_bytes(
                bits.add((y as usize * n as usize + a.left as usize) * 4),
                0,
                ((a.right - a.left) * 4) as usize,
            );
        }
        assert_eq!(at(16, 16)[3], 0, "A 应该已被账本擦干净");

        // 第 2 帧:只让 D2D 清 B,并在 B 里画东西(保证这一帧确实有绘制、有回贴)
        fill(&b, 0xFF_00FF00);
        assert_eq!(
            at(16, 16)[3], 0,
            "A 又被贴上了内容 —— D2D 把整张内部位图回贴了,脏矩形清零不成立"
        );
        assert_eq!(at(48, 48), [0, 255, 0, 255], "B 里应该画上了不透明的绿");

        RT.with(|s| *s.borrow_mut() = None);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(dib);
        DeleteDC(mem_dc);
    }
}

#[test]
fn hud_anim_streams_smoothly_keeps_width_and_fades_out() {
    let mut hs = HudAnimState::new();
    let t0 = std::time::Instant::now();
    let (anim1, w1, _, vis1) = hs.tick(
        "你好世界这是一个很长的测试句子用来验证逐字淡入和宽度稳定",
        &[],
        false,
        t0,
    );
    assert!(anim1 && vis1);
    assert!(hs.displayed.len() < 26, "should pace instead of dumping entire burst");
    let t1 = t0 + Duration::from_millis(60);
    let (_, w2, _, _) = hs.tick(
        "你好世界这是一个很长的测试句子用来验证逐字淡入和宽度稳定",
        &[],
        false,
        t1,
    );
    assert!(w2 >= w1, "width must expand smoothly");
    // Newly added characters start warm amber; after settling >= 0.7s they turn crisp white.
    let c_fresh = HudAnimState::char_color(&hs.displayed[0], false, t0 + Duration::from_millis(10));
    assert!(c_fresh.2 < 0.65, "fresh char should start warm amber, got {c_fresh:?}");
    let c_settled = HudAnimState::char_color(&hs.displayed[0], false, t0 + Duration::from_millis(900));
    assert!(c_settled.2 > 0.88, "untouched char should cool to white, got {c_settled:?}");
    // Short revision must NOT shrink card width mid-utterance (prevents horizontal jump)
    let (_, w3, _, _) = hs.tick("你好", &[], false, t1 + Duration::from_millis(30));
    assert!(w3 >= w2, "width must not shrink mid-utterance: {w3} < {w2}");
    // Final immediately locks non-cloud chars white and emits any remaining backlog
    let (_, _, _, vis_fin) = hs.tick("你好完成", &[], true, t1 + Duration::from_millis(40));
    assert!(vis_fin && hs.is_final && hs.displayed.len() == 4);
    let c_fin = HudAnimState::char_color(&hs.displayed[3], true, t1 + Duration::from_millis(40));
    assert!(c_fin.2 > 0.88, "final char must turn white immediately, got {c_fin:?}");
    // Clear triggers fade-out while staying briefly visible, then settles to idle
    let (anim_fade, _, _, vis_fade) = hs.tick("", &[], false, t1 + Duration::from_millis(60));
    assert!(anim_fade && vis_fade);
    assert!(hs.fading_out);
    let mut t = t1 + Duration::from_millis(80);
    for _ in 0..40 {
        let (a, _, _, v) = hs.tick("", &[], false, t);
        if !a && !v {
            return;
        }
        t += Duration::from_millis(40);
    }
    panic!("HudAnimState did not settle to hidden idle after fade-out");
}

#[test]
fn hud_anim_cloud_spans_render_red_while_streaming_and_final() {
    let mut hs = HudAnimState::new();
    let t0 = std::time::Instant::now();
    // Stream initial ASR text without cloud rewrite
    hs.tick("今天天汽很好", &[], false, t0);
    let mut t = t0;
    for _ in 0..8 {
        t += Duration::from_millis(30);
        hs.tick("今天天汽很好", &[], false, t);
    }
    assert_eq!(hs.displayed.len(), 6);

    let local_fresh = HudAnimState::char_color(&hs.displayed[0], false, t0 + Duration::from_millis(40));
    assert!(local_fresh.1 > 0.65 && local_fresh.2 < 0.65, "normal char starts amber: {local_fresh:?}");
    let local_settled = HudAnimState::char_color(&hs.displayed[0], false, t0 + Duration::from_millis(1050));
    assert!(local_settled.2 > 0.88, "normal char settles white: {local_settled:?}");

    // Cloud AI rewrites in place (char 3 changed + chars 2..4 marked as cloud span)
    let t_cloud = t0 + Duration::from_millis(1100);
    hs.tick("今天天气很好", &[(2, 4)], false, t_cloud);
    let cloud_live = HudAnimState::char_color(&hs.displayed[3], false, t_cloud + Duration::from_millis(100));
    assert!(
        cloud_live.0 > 0.95 && cloud_live.1 < 0.45 && cloud_live.2 < 0.40,
        "cloud rewrite char must glow coral-red while speaking: {cloud_live:?}"
    );
    let cloud_cooled = HudAnimState::char_color(&hs.displayed[3], false, t_cloud + Duration::from_millis(2500));
    assert!(
        cloud_cooled.0 > 0.95 && cloud_cooled.0 - cloud_cooled.2 > 0.35,
        "cloud rewrite char keeps distinct coral-red tint until release: {cloud_cooled:?}"
    );

    let t_fin = t_cloud + Duration::from_millis(2600);
    hs.tick("今天天气很好", &[(2, 4)], true, t_fin);
    let final_normal = HudAnimState::char_color(&hs.displayed[0], true, t_fin);
    let final_cloud = HudAnimState::char_color(&hs.displayed[3], true, t_fin);
    assert!(final_normal.2 > 0.88, "final normal char turns white: {final_normal:?}");
    assert!(
        final_cloud.0 > 0.95 && final_cloud.1 < 0.40 && final_cloud.2 < 0.35,
        "final cloud char stays bright coral-red: {final_cloud:?}"
    );

    let long_text = "字".repeat(270);
    let (trimmed, shifted) = hud_tail_text_and_spans(&long_text, &[(15, 20), (5, 12)]);
    assert_eq!(trimmed.chars().count(), 261);
    assert_eq!(shifted, vec![(6, 11), (1, 3)]);
}

#[test]
fn set_hud_text_preserves_active_animation_mode() {
    let ov = Overlay { enabled: true };
    for mode in [Mode::Halo, Mode::Orb, Mode::Ring] {
        match mode {
            Mode::Halo => ov.show_halo(),
            Mode::Orb => ov.show_orb(),
            Mode::Ring => ov.show_ring(),
            _ => {}
        }
        ov.set_hud_text("正在实时修订的句子");
        let g = state().lock().unwrap();
        assert_eq!(g.mode, mode, "叠加 HUD 字幕不能覆盖动画模式 {mode:?}");
        assert_eq!(g.hud_text, "正在实时修订的句子");
        assert!(g.visible);
        drop(g);
        ov.hide();
    }
}

#[test]
fn blend_premul_over_keeps_background_and_valid_premultiplied_alpha() {
    let mut dst = vec![0u8; 4 * 4 * 4];
    // 背景填充一层半透明紫色流光（预乘 BGRA：b=120, g=30, r=100, a=140）
    for px in dst.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[120, 30, 100, 140]);
    }
    // 2x2 叠加一块半透明暖墨 HUD（预乘 BGRA：b=12, g=14, r=16, a=136）
    let mut src = [0u8; 2 * 2 * 4];
    for px in src.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[12, 14, 16, 136]);
    }
    unsafe {
        blend_premul_over(dst.as_mut_ptr(), 4, 4, 1, 1, src.as_ptr(), 2, 2, 2);
    }
    // 未覆盖区域保持原流光像素
    assert_eq!(&dst[0..4], &[120, 30, 100, 140]);
    // 覆盖区域既保留背景透出又满足预乘约束 (b,g,r <= a)
    let row = 1usize;
    let col = 1usize;
    let center = &dst[(row * 4 + col) * 4..][..4];
    assert!(center[3] > 140);
    assert!(center[0] <= center[3] && center[1] <= center[3] && center[2] <= center[3]);
    assert!(center[0] > 12, "半透明 HUD 下应透出底层紫色流光");
}

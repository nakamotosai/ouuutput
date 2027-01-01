use super::*;

#[derive(Debug, Clone)]
pub(super) struct PostRewriteMsg {
    pub(super) post_id: u64,
    pub(super) base: String,
    pub(super) text: String,
    pub(super) cloud_spans: Vec<(usize, usize)>,
    pub(super) changed: bool,
    pub(super) status: String,
    pub(super) ms: f64,
}

pub(super) struct PendingPostRewrite {
    pub(super) post_id: u64,
    pub(super) hwnd: isize,
    pub(super) mode: inject::KeyMode,
    pub(super) base_hud: String,
    pub(super) base_injected: String,
    pub(super) prefix: String,
    pub(super) trailing_space: bool,
    pub(super) user_epoch: u64,
    pub(super) key_epoch: u64,
    pub(super) trigger_epoch: u64,
    pub(super) expected_sel_end: Option<u32>,
    pub(super) not_before: Instant,
    pub(super) expires_at: Instant,
    pub(super) deferred_msg: Option<PostRewriteMsg>,
}

pub(super) struct PendingLearn {
    pub(super) post_id: u64,
    pub(super) before: String,
    pub(super) after: String,
    pub(super) commit_at: Instant,
}

#[derive(Clone)]
pub(super) struct LastRewriteRevert {
    pub(super) post_id: u64,
    pub(super) hwnd: isize,
    pub(super) mode: inject::KeyMode,
    pub(super) tier: inject::PostRewriteTier,
    pub(super) base_hud: String,
    pub(super) base_injected: String,
    pub(super) rewritten_injected: String,
    pub(super) key_epoch: u64,
    pub(super) trigger_epoch: u64,
    pub(super) doc_epoch: u64,
    pub(super) expected_sel_end: Option<u32>,
    pub(super) created_at: Instant,
}

pub(super) fn set_last_revert(slot: &mut Option<LastRewriteRevert>, next: Option<LastRewriteRevert>) {
    let (can, hwnd) = match &next {
        Some(r) => (true, r.hwnd),
        None => (false, 0),
    };
    *slot = next;
    tray::set_revert_target_hwnd(hwnd);
    tray::set_can_revert_rewrite(can);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn revert_last_rewrite(
    last_revert: &mut Option<LastRewriteRevert>,
    o: &RunOpts,
    stage: Stage,
    recording: bool,
    tail_active: bool,
    recovered: &mut Option<RecoveredSlot>,
    last_sent: &mut Option<LastSentSlot>,
    last_gap: &mut Option<(isize, u64)>,
    pending_snap: &mut Option<PendingSnapSlot>,
    pending_edit: &mut Option<PendingEditSlot>,
    history: &mut context::SendHistory,
    pending_learn: &mut Option<PendingLearn>,
) {
    let Some(r) = last_revert.take() else {
        tray::set_can_revert_rewrite(false);
        notify_writer(o, "没有可还原的 AI 改写");
        return;
    };
    tray::set_can_revert_rewrite(false);
    let log_rev = |tier: &str, status: &str, bs: usize, ins: usize| {
        if let Some(l) = &o.log {
            l.line(&format!(
                "R post_id={} tier={} status={} bs={} ins={}",
                r.post_id, tier, status, bs, ins
            ));
        }
    };
    let tier_name = match r.tier {
        inject::PostRewriteTier::Tier1Verified => "tier1",
        inject::PostRewriteTier::Tier2Blind => "tier2",
        inject::PostRewriteTier::Tier3HudOnly => "tier3",
    };

    if o.dry || stage != Stage::Idle || recording || tail_active || onboarding::capture_mode() != ObCapture::Off {
        log_rev(tier_name, "cancelled_interrupted", 0, 0);
        notify_writer(o, "当前正在输入或忙，未还原改写");
        return;
    }
    if r.created_at.elapsed() >= Duration::from_secs(120) {
        log_rev(tier_name, "expired", 0, 0);
        notify_writer(o, "上一句 AI 改写已超过两分钟，未还原");
        return;
    }
    if is_sensitive_target(r.hwnd, &o.cfg) {
        log_rev(tier_name, "cancelled_sensitive", 0, 0);
        return;
    }
    // 托盘点击不推进 key_epoch / doc_input_epoch；物理键盘或文档区内点击会递增。
    if hotkey::key_epoch() != r.key_epoch
        || hotkey::trigger_epoch() != r.trigger_epoch
        || hotkey::doc_input_epoch() != r.doc_epoch
        || inject::modifiers_down()
    {
        log_rev(tier_name, "cancelled_user", 0, 0);
        notify_writer(o, "焦点已变化或已有按键/点击输入，未还原；可在编辑器中 Ctrl+Z");
        return;
    }
    if inject::focused_window() != r.hwnd {
        let settle_deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < settle_deadline {
            let cur_fg = inject::focused_window();
            if cur_fg == r.hwnd || !inject::is_transient_tray_window(cur_fg) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let cur_fg = inject::focused_window();
    if cur_fg != r.hwnd
        || hotkey::key_epoch() != r.key_epoch
        || hotkey::trigger_epoch() != r.trigger_epoch
        || hotkey::doc_input_epoch() != r.doc_epoch
        || inject::modifiers_down()
    {
        if cur_fg != r.hwnd
            && inject::is_transient_tray_window(cur_fg)
            && hotkey::key_epoch() == r.key_epoch
            && hotkey::trigger_epoch() == r.trigger_epoch
            && hotkey::doc_input_epoch() == r.doc_epoch
        {
            *recovered = Some((Instant::now(), r.base_hud.clone(), true, Some(r.post_id)));
            log_rev(tier_name, "cancelled_focus_transient", 0, 0);
            notify_writer(o, "原窗口焦点未恢复，未自动还原；改写前原文已放入托盘可复制");
        } else {
            log_rev(tier_name, "cancelled_user", 0, 0);
            notify_writer(o, "焦点已变化或已有按键/点击输入，未还原；可在编辑器中 Ctrl+Z");
        }
        return;
    }

    let cut = inject::common_prefix(&r.rewritten_injected, &r.base_injected);
    let deleted = &r.rewritten_injected[cut..];
    let inserted = &r.base_injected[cut..];
    let bs = deleted.chars().count();
    let ins = inserted.chars().count();

    let cur_user_ep = hotkey::user_epoch();
    let finish_reverted = |recovered: &mut Option<RecoveredSlot>,
                           last_sent: &mut Option<LastSentSlot>,
                           last_gap: &mut Option<(isize, u64)>,
                           pending_snap: &mut Option<PendingSnapSlot>,
                           pending_edit: &mut Option<PendingEditSlot>,
                           history: &mut context::SendHistory,
                           pending_learn: &mut Option<PendingLearn>| {
        if pending_learn.as_ref().is_some_and(|pl| pl.post_id == r.post_id) {
            *pending_learn = None;
        }
        if pending_snap.as_ref().is_some_and(|(_, _, _, _, pid)| *pid == Some(r.post_id)) {
            *pending_snap = None;
        }
        if pending_edit.as_ref().is_some_and(|(_, _, _, _, pid)| *pid == Some(r.post_id)) {
            *pending_edit = None;
        }
        if let Some((_, _, _, chars, _, pid)) = last_sent.as_mut() {
            if *pid == Some(r.post_id) {
                *chars = r.base_injected.chars().count();
            }
        }
        *last_gap = r
            .base_injected
            .ends_with(char::is_whitespace)
            .then_some((r.hwnd, cur_user_ep));
        *recovered = Some((Instant::now(), r.base_hud.clone(), true, Some(r.post_id)));
        let _ = history.replace_last(r.post_id, &r.base_hud);
        show_post_rewrite_hud(o, "已还原改写前原文", &[], 1500, Some("已还原改写前原文"));
        log_rev(tier_name, "reverted", bs, ins);
        println!("[ouuutput] 已还原上一句 AI 改写 ({tier_name}): {}", clip(&r.base_hud, 40));
    };

    let mark_uncertain = |recovered: &mut Option<RecoveredSlot>,
                          last_sent: &mut Option<LastSentSlot>,
                          last_gap: &mut Option<(isize, u64)>,
                          pending_snap: &mut Option<PendingSnapSlot>,
                          pending_edit: &mut Option<PendingEditSlot>,
                          pending_learn: &mut Option<PendingLearn>| {
        *last_sent = None;
        *last_gap = None;
        *pending_snap = None;
        *pending_edit = None;
        if pending_learn.as_ref().is_some_and(|pl| pl.post_id == r.post_id) {
            *pending_learn = None;
        }
        *recovered = Some((Instant::now(), r.base_hud.clone(), true, Some(r.post_id)));
        show_post_rewrite_hud(
            o,
            "还原未确认完成，原文已在托盘",
            &[],
            2400,
            Some("还原未确认完成，原文已在托盘"),
        );
        log_rev(tier_name, "uncertain", bs, ins);
    };

    match r.tier {
        inject::PostRewriteTier::Tier1Verified => {
            match caretctx::replace_edit_range(
                r.hwnd,
                &r.rewritten_injected,
                &r.base_injected,
                r.expected_sel_end,
            ) {
                caretctx::EditPatchOutcome::Patched => finish_reverted(
                    recovered, last_sent, last_gap, pending_snap, pending_edit, history, pending_learn,
                ),
                caretctx::EditPatchOutcome::VerifyFailed => {
                    *recovered = Some((Instant::now(), r.base_hud.clone(), true, Some(r.post_id)));
                    log_rev(tier_name, "verify_failed", 0, 0);
                    notify_writer(o, "当前内容已变化，未还原；原文已放入托盘可复制");
                }
                caretctx::EditPatchOutcome::Uncertain => mark_uncertain(
                    recovered, last_sent, last_gap, pending_snap, pending_edit, pending_learn,
                ),
            }
        }
        inject::PostRewriteTier::Tier2Blind => {
            if let Err(reason) = inject::check_tier2_budget(
                &r.rewritten_injected,
                deleted,
                inserted,
                o.cfg.post_rewrite_max_bs.saturating_add(8),
                (o.cfg.post_rewrite_max_ratio + 0.15).min(1.0),
            ) {
                *recovered = Some((Instant::now(), r.base_hud.clone(), true, Some(r.post_id)));
                log_rev(tier_name, reason, 0, 0);
                notify_writer(o, "还原超出安全退格预算；原文已放入托盘可复制");
                return;
            }
            let res = match r.mode {
                inject::KeyMode::Keys => inject::send_replace_keys(
                    r.hwnd, cur_user_ep, r.key_epoch, r.trigger_epoch, bs, inserted,
                ),
                inject::KeyMode::WmChar(h) => inject::post_replace_wmchar(
                    h, cur_user_ep, r.key_epoch, r.trigger_epoch, bs, inserted,
                ),
                _ => inject::PostPatchOutcome::CancelledBeforeWrite,
            };
            match res {
                inject::PostPatchOutcome::Patched => finish_reverted(
                    recovered, last_sent, last_gap, pending_snap, pending_edit, history, pending_learn,
                ),
                inject::PostPatchOutcome::CancelledBeforeWrite => {
                    log_rev(tier_name, "cancelled_user", 0, 0);
                    notify_writer(o, "还原前检测到输入变化，未执行");
                }
                inject::PostPatchOutcome::Uncertain => mark_uncertain(
                    recovered, last_sent, last_gap, pending_snap, pending_edit, pending_learn,
                ),
            }
        }
        inject::PostRewriteTier::Tier3HudOnly => {
            log_rev(tier_name, "hud_only", 0, 0);
        }
    }
}

pub(super) fn should_flush_pending_learn(
    pl: &PendingLearn,
    last_revert_pid: Option<u64>,
    force: bool,
    now: Instant,
) -> bool {
    force || (now >= pl.commit_at && last_revert_pid != Some(pl.post_id))
}

pub(super) fn flush_pending_learn(
    pending_learn: &mut Option<PendingLearn>,
    side: &mut Sidecar,
    o: &RunOpts,
    side_dead: bool,
    last_revert_pid: Option<u64>,
    force: bool,
) {
    if side_dead || o.dry || !o.cfg.auto_learn {
        if side_dead {
            *pending_learn = None;
        }
        return;
    }
    let now = Instant::now();
    let ready = pending_learn
        .as_ref()
        .is_some_and(|pl| should_flush_pending_learn(pl, last_revert_pid, force, now));
    if !ready {
        return;
    }
    if let Some(pl) = pending_learn.take() {
        let _ = side.send_learn(&pl.before, &pl.after, "cloud_post");
        if let Some(l) = &o.log {
            l.line(&format!(
                "L cloud_post post_id={} len={}->{}",
                pl.post_id,
                pl.before.chars().count(),
                pl.after.chars().count()
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_post_rewrite(
    pending: PendingPostRewrite,
    msg: PostRewriteMsg,
    o: &RunOpts,
    stage: Stage,
    recording: bool,
    tail_active: bool,
    recovered: &mut Option<RecoveredSlot>,
    last_sent: &mut Option<LastSentSlot>,
    last_gap: &mut Option<(isize, u64)>,
    pending_snap: &mut Option<PendingSnapSlot>,
    pending_edit: &mut Option<PendingEditSlot>,
    history: &mut context::SendHistory,
    pending_learn: &mut Option<PendingLearn>,
) -> Option<LastRewriteRevert> {
    let log_meta = |tier: &str, status: &str, bs: usize, ins: usize| {
        if let Some(l) = &o.log {
            l.line(&format!(
                "P post_id={} tier={} status={} bs={} ins={} ms={:.1} spans={:?}",
                pending.post_id, tier, status, bs, ins, msg.ms, msg.cloud_spans
            ));
        }
    };

    if o.dry || stage != Stage::Idle || tail_active || recording || onboarding::capture_mode() != ObCapture::Off {
        log_meta("none", "cancelled_interrupted", 0, 0);
        return None;
    }
    if Instant::now() > pending.expires_at {
        log_meta("none", "cancelled_timeout", 0, 0);
        return None;
    }
    if inject::focused_window() != pending.hwnd {
        log_meta("none", "cancelled_focus", 0, 0);
        return None;
    }
    if hotkey::user_epoch() != pending.user_epoch
        || hotkey::key_epoch() != pending.key_epoch
        || hotkey::trigger_epoch() != pending.trigger_epoch
        || inject::modifiers_down()
    {
        log_meta("none", "cancelled_user", 0, 0);
        return None;
    }
    if is_sensitive_target(pending.hwnd, &o.cfg) {
        log_meta("none", "cancelled_sensitive", 0, 0);
        return None;
    }

    let target_injected = inject::format_injection(
        &pending.prefix,
        pending.trailing_space,
        &msg.text,
        true,
    );
    if !inject::valid_text(&pending.base_injected) || !inject::valid_text(&target_injected) {
        log_meta("none", "verify_failed", 0, 0);
        return None;
    }
    if target_injected == pending.base_injected {
        log_meta("none", "unchanged", 0, 0);
        return None;
    }

    let mut fallback_hud = |tier: &str, status: &str| {
        *recovered = Some((Instant::now(), msg.text.clone(), true, Some(pending.post_id)));
        let (line, shifted) = format_ai_suggestion_for_status(&msg.text, &msg.cloud_spans, status);
        show_post_rewrite_hud(
            o,
            &line,
            &shifted,
            2200,
            Some("AI 建议已放入托盘可复制"),
        );
        log_meta(tier, status, 0, 0);
    };

    let mark_uncertain = |tier: &str,
                          bs: usize,
                          ins: usize,
                          recovered: &mut Option<RecoveredSlot>,
                          last_sent: &mut Option<LastSentSlot>,
                          last_gap: &mut Option<(isize, u64)>,
                          pending_snap: &mut Option<PendingSnapSlot>,
                          pending_edit: &mut Option<PendingEditSlot>| {
        *last_sent = None;
        *last_gap = None;
        *pending_snap = None;
        *pending_edit = None;
        *recovered = Some((Instant::now(), msg.text.clone(), true, Some(pending.post_id)));
        show_post_rewrite_hud(
            o,
            "改写未确认完成，新稿已在托盘",
            &[],
            2400,
            Some("改写未确认完成，新稿已在托盘"),
        );
        log_meta(tier, "uncertain", bs, ins);
    };

    let on_patched = |tier: &str,
                      is_tier1: bool,
                      bs: usize,
                      ins: usize,
                      recovered: &mut Option<RecoveredSlot>,
                      last_sent: &mut Option<LastSentSlot>,
                      last_gap: &mut Option<(isize, u64)>,
                      pending_snap: &mut Option<PendingSnapSlot>,
                      pending_edit: &mut Option<PendingEditSlot>,
                      history: &mut context::SendHistory,
                      pending_learn: &mut Option<PendingLearn>| {
        let trimmed = msg.text.trim().to_string();
        if let Some((_, del_txt, _, _, pid)) = pending_snap.as_mut() {
            if *pid == Some(pending.post_id) {
                if is_tier1 {
                    *del_txt = trimmed.clone();
                } else {
                    *pending_snap = None;
                }
            }
        }
        if let Some((ehwnd, delivered, before_txt, _, pid)) = pending_edit.as_mut() {
            if *pid == Some(pending.post_id) {
                if is_tier1 {
                    if let Some(snap) = caretctx::read_text_and_sel_for(*ehwnd) {
                        if !trimmed.is_empty() && snap.text.matches(&trimmed).count() == 1 {
                            *delivered = trimmed.clone();
                            *before_txt = snap.text;
                        } else {
                            *pending_edit = None;
                        }
                    } else {
                        *pending_edit = None;
                    }
                } else {
                    *pending_edit = None;
                }
            }
        }
        if let Some((_, _, _, chars, _, pid)) = last_sent.as_mut() {
            if *pid == Some(pending.post_id) {
                *chars = target_injected.chars().count();
            }
        }
        *last_gap = target_injected
            .ends_with(char::is_whitespace)
            .then_some((pending.hwnd, pending.user_epoch));
        *recovered = Some((Instant::now(), msg.text.clone(), true, Some(pending.post_id)));
        let _ = history.replace_last(pending.post_id, &msg.text);
        if o.cfg.auto_learn {
            *pending_learn = Some(PendingLearn {
                post_id: pending.post_id,
                before: pending.base_hud.clone(),
                after: msg.text.clone(),
                commit_at: Instant::now() + Duration::from_secs(8),
            });
        }
        show_post_rewrite_hud(o, &msg.text, &msg.cloud_spans, 1450, None);
        log_meta(tier, "patched", bs, ins);
        println!(
            "[ouuutput] 云端贴后改写完成 ({tier}): {}",
            clip(&msg.text, 40)
        );
    };

    let eff_mode = o.cfg.effective_post_rewrite(o.streaming);
    let tier = inject::classify_post_rewrite_hwnd(
        eff_mode,
        pending.mode,
        pending.hwnd,
        &o.cfg.post_rewrite_exclude,
    );

    match tier {
        inject::PostRewriteTier::Tier3HudOnly => {
            fallback_hud("tier3", "hud_only");
            None
        }
        inject::PostRewriteTier::Tier1Verified => {
            if inject::focused_window() != pending.hwnd
                || hotkey::user_epoch() != pending.user_epoch
                || hotkey::key_epoch() != pending.key_epoch
                || hotkey::trigger_epoch() != pending.trigger_epoch
                || inject::modifiers_down()
            {
                log_meta("tier1", "cancelled_user", 0, 0);
                return None;
            }
            let cut = inject::common_prefix(&pending.base_injected, &target_injected);
            let bs = pending.base_injected[cut..].chars().count();
            let ins = target_injected[cut..].chars().count();
            match caretctx::replace_edit_range(
                pending.hwnd,
                &pending.base_injected,
                &target_injected,
                pending.expected_sel_end,
            ) {
                caretctx::EditPatchOutcome::Patched => {
                    let after_sel_end = caretctx::read_text_and_sel_for(pending.hwnd)
                        .map(|s| s.sel_end);
                    let rev = LastRewriteRevert {
                        post_id: pending.post_id,
                        hwnd: pending.hwnd,
                        mode: pending.mode,
                        tier: inject::PostRewriteTier::Tier1Verified,
                        base_hud: pending.base_hud.clone(),
                        base_injected: pending.base_injected.clone(),
                        rewritten_injected: target_injected.clone(),
                        key_epoch: pending.key_epoch,
                        trigger_epoch: pending.trigger_epoch,
                        doc_epoch: hotkey::doc_input_epoch(),
                        expected_sel_end: after_sel_end,
                        created_at: Instant::now(),
                    };
                    on_patched(
                        "tier1",
                        true,
                        bs,
                        ins,
                        recovered,
                        last_sent,
                        last_gap,
                        pending_snap,
                        pending_edit,
                        history,
                        pending_learn,
                    );
                    Some(rev)
                }
                caretctx::EditPatchOutcome::VerifyFailed => {
                    fallback_hud("tier1", "verify_failed");
                    None
                }
                caretctx::EditPatchOutcome::Uncertain => {
                    mark_uncertain(
                        "tier1",
                        bs,
                        ins,
                        recovered,
                        last_sent,
                        last_gap,
                        pending_snap,
                        pending_edit,
                    );
                    None
                }
            }
        }
        inject::PostRewriteTier::Tier2Blind => {
            let cut = inject::common_prefix(&pending.base_injected, &target_injected);
            let deleted = &pending.base_injected[cut..];
            let inserted = &target_injected[cut..];
            let bs = deleted.chars().count();
            let ins = inserted.chars().count();
            if let Err(reason) = inject::check_tier2_budget(
                &pending.base_injected,
                deleted,
                inserted,
                o.cfg.post_rewrite_max_bs,
                o.cfg.post_rewrite_max_ratio,
            ) {
                fallback_hud("tier2", reason);
                return None;
            }
            if hotkey::trigger_epoch() != pending.trigger_epoch {
                log_meta("tier2", "cancelled_user", 0, 0);
                return None;
            }
            let res = match pending.mode {
                inject::KeyMode::Keys => inject::send_replace_keys(
                    pending.hwnd,
                    pending.user_epoch,
                    pending.key_epoch,
                    pending.trigger_epoch,
                    bs,
                    inserted,
                ),
                inject::KeyMode::WmChar(h) => inject::post_replace_wmchar(
                    h,
                    pending.user_epoch,
                    pending.key_epoch,
                    pending.trigger_epoch,
                    bs,
                    inserted,
                ),
                _ => {
                    fallback_hud("tier3", "hud_only");
                    return None;
                }
            };
            match res {
                inject::PostPatchOutcome::Patched => {
                    let rev = LastRewriteRevert {
                        post_id: pending.post_id,
                        hwnd: pending.hwnd,
                        mode: pending.mode,
                        tier: inject::PostRewriteTier::Tier2Blind,
                        base_hud: pending.base_hud.clone(),
                        base_injected: pending.base_injected.clone(),
                        rewritten_injected: target_injected.clone(),
                        key_epoch: pending.key_epoch,
                        trigger_epoch: pending.trigger_epoch,
                        doc_epoch: hotkey::doc_input_epoch(),
                        expected_sel_end: None,
                        created_at: Instant::now(),
                    };
                    on_patched(
                        "tier2",
                        false,
                        bs,
                        ins,
                        recovered,
                        last_sent,
                        last_gap,
                        pending_snap,
                        pending_edit,
                        history,
                        pending_learn,
                    );
                    Some(rev)
                }
                inject::PostPatchOutcome::CancelledBeforeWrite => {
                    log_meta("tier2", "cancelled_user", 0, 0);
                    None
                }
                inject::PostPatchOutcome::Uncertain => {
                    mark_uncertain(
                        "tier2",
                        bs,
                        ins,
                        recovered,
                        last_sent,
                        last_gap,
                        pending_snap,
                        pending_edit,
                    );
                    None
                }
            }
        }
    }
}

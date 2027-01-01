#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""假 ASR 侧车:按脚本吐 partial/final,用来回归上屏竞态。

为什么需要它:`ouuutput run` 里那套上屏/竞态逻辑(迟到帧、重复定稿、焦点变更)
只有把**真实的 Msg 序列**喂进真实的 worker 才算验过 —— 而真 ASR 吐不出确定的序列
(要麦克风、还随机、还慢)。这个假侧车说**同一套 JSON 协议**,把内容换成脚本里的固定值,
于是整条链路(热键 → worker → StreamWriter → 真注入)可以无人值守地复跑。

协议与 `tools/asr_sidecar.py` 一致:
  in : {"cmd":"audio",...} / {"cmd":"pad",...} / {"cmd":"finish"} / {"cmd":"reset"} /
       {"cmd":"set",...} / {"cmd":"render",...} / {"cmd":"quit"}
  out: {"type":"ready",...} / {"type":"partial",...} / {"type":"final",...} /
       {"type":"reset_ack"}

脚本由环境变量 `FAKE_ASR_SCRIPT` 给,分号分隔:
  w:<ms>            等 ms 毫秒
  p:<text>          发一条 partial
  f:<text>:<reason> 发一条 final(reason: finish / endpoint)
  r                 发 reset_ack
脚本在**收到第一条 audio** 之后开始跑(也就是"这一句真的开始了"),不需要跟热键对表。
不设环境变量时用默认序列。
"""
import json
import os
import sys
import threading
import time

DEFAULT_SCRIPT = "w:500;p:你好;w:200;p:你好世界;w:200;f:你好世界:finish;w:500;p:迟到的一帧;w:300"


_emit_lock = threading.Lock()
_state_lock = threading.Lock()
_sequenced = os.environ.get("FAKE_ASR_SEQUENCED") == "1"
_cur_turn = 0
_cur_segment = 0
_cur_seq = 0
_cancelled_posts = set()
_event_log_path = os.environ.get("FAKE_ASR_EVENT_LOG") or ""


def _record_event(obj):
    if not _event_log_path:
        return
    try:
        with open(_event_log_path, "a", encoding="utf-8") as f:
            f.write(json.dumps(obj, ensure_ascii=False) + "\n")
    except Exception:
        pass


def emit(obj, wrap_turn=False):
    global _cur_seq, _cur_segment
    with _emit_lock:
        if _sequenced and wrap_turn:
            with _state_lock:
                _cur_seq += 1
                out = dict(obj)
                out["turn"] = _cur_turn
                out["segment"] = _cur_segment
                out["seq"] = _cur_seq
                if obj.get("type") == "final" and obj.get("reason") == "endpoint":
                    _cur_segment += 1
                obj = out
        sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
        sys.stdout.flush()


_finish_ev = threading.Event()


def run_script(script):
    for step in script.split(";"):
        step = step.strip()
        if not step:
            continue
        kind, _, rest = step.partition(":")
        try:
            if kind == "w":
                time.sleep(int(rest) / 1000.0)
            elif kind == "p":
                emit({"type": "partial", "text": rest, "raw": rest, "ms": 1.0, "errors": 0}, wrap_turn=True)
            elif kind == "f":
                text, _, reason = rest.rpartition(":")
                rsn = reason or "finish"
                if _sequenced and rsn == "finish":
                    _finish_ev.wait(timeout=10.0)
                emit({"type": "final", "text": text, "raw": text,
                      "reason": rsn, "tail_chunks": 0}, wrap_turn=True)
            elif kind == "r":
                emit({"type": "reset_ack"})
        except Exception as e:  # 脚本写错也要留下痕迹,不能让它静默地什么都不发
            emit({"type": "error", "msg": f"fake script step {step!r}: {e}", "n": 1}, wrap_turn=True)
    emit({"type": "dbg", "n": 0, "still_ready": True})


def _handle_post_rewrite(msg):
    post_id = int(msg.get("post_id") or 0)
    base = str(msg.get("text") or "")
    ctx_key = str(msg.get("ctx_key") or "")
    _record_event({"cmd": "rewrite_after_commit", "post_id": post_id, "text": base, "ctx_key": ctx_key})
    delay_ms = int(os.environ.get("FAKE_ASR_POST_DELAY_MS") or "120")
    ignore_cancel = os.environ.get("FAKE_ASR_IGNORE_CANCEL") == "1"
    raw_map = os.environ.get("FAKE_ASR_POST_MAP") or "{}"
    try:
        mapping = json.loads(raw_map)
    except Exception:
        mapping = {}
    if delay_ms > 0:
        time.sleep(delay_ms / 1000.0)
    with _state_lock:
        if post_id in _cancelled_posts and not ignore_cancel:
            _record_event({"event": "post_cancelled_skipped", "post_id": post_id})
            return
    entry = mapping.get(base)
    if isinstance(entry, dict):
        new_text = str(entry.get("text", base))
        spans = entry.get("cloud_spans", [])
        status = str(entry.get("status", "ok"))
    elif isinstance(entry, str):
        new_text = entry
        spans = []
        status = "ok"
    else:
        new_text = base
        spans = []
        status = "ok"
    emit({
        "type": "post_rewrite",
        "post_id": post_id,
        "base": base,
        "text": new_text,
        "cloud_spans": spans,
        "changed": new_text != base and status == "ok",
        "status": status,
        "ms": float(delay_ms),
    }, wrap_turn=False)


def main():
    global _cur_turn, _cur_segment, _cur_seq
    script = os.environ.get("FAKE_ASR_SCRIPT") or DEFAULT_SCRIPT
    ready = {"type": "ready", "model": "fake-asr", "decoding": "scripted",
             "punct": False, "itn": False, "hotwords": 0}
    if _sequenced:
        ready["revision_protocol"] = 2
        ready["post_rewrite"] = "auto"
    emit(ready)
    started = threading.Event()

    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except Exception:
            continue
        cmd = msg.get("cmd")
        if cmd == "audio":
            if not started.is_set():
                started.set()
                threading.Thread(target=run_script, args=(script,), daemon=True).start()
        elif cmd == "reset":
            with _state_lock:
                if "turn" in msg:
                    _cur_turn = int(msg["turn"])
                    _cur_segment = 0
                    _cur_seq = 0
            _record_event({"cmd": "reset", "turn": msg.get("turn"), "sensitive": bool(msg.get("sensitive", False))})
            _finish_ev.clear()
            emit({"type": "reset_ack"})
        elif cmd == "finish":
            _finish_ev.set()
        elif cmd == "rewrite_after_commit":
            threading.Thread(target=_handle_post_rewrite, args=(msg,), daemon=True).start()
        elif cmd == "cancel_post_rewrite":
            pid = int(msg.get("post_id") or 0)
            with _state_lock:
                _cancelled_posts.add(pid)
            _record_event({"cmd": "cancel_post_rewrite", "post_id": pid})
        elif cmd == "learn":
            _record_event({"cmd": "learn", "before": msg.get("before"), "after": msg.get("after"), "source": msg.get("source")})
        elif cmd == "quit":
            return 0
        # pad / finish / set / render:脚本自己安排时间线,这里一律忽略
    return 0


if __name__ == "__main__":
    sys.exit(main())

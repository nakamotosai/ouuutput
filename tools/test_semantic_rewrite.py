# -*- coding: utf-8 -*-
"""Comprehensive tests for Layer 1 pinyin fuzzy hotwords, Layer 2 anti-hallucination gate,
streaming clause-level async rewriting, and real sidecar integration."""
from __future__ import annotations

import base64
import http.server
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import wave

TOOLS = pathlib.Path(__file__).resolve().parent
REPO = TOOLS.parent
sys.path.insert(0, str(TOOLS))

import asr_sidecar as asr
import auto_learn as al
import itn
import pinyin_fuzzy as pf
import semantic_rewrite as sr


class _MockLLMServer:
    def __init__(self, handler_fn):
        self.handler_fn = handler_fn
        self.calls = []
        self._lock = threading.Lock()
        outer = self

        class H(http.server.BaseHTTPRequestHandler):
            def log_message(self, format: str, *args) -> None:
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                body = json.loads(self.rfile.read(length).decode("utf-8"))
                with outer._lock:
                    outer.calls.append((self.path, body))
                status, resp_obj = outer.handler_fn(self.path, body)
                raw = json.dumps(resp_obj, ensure_ascii=False).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                try:
                    self.wfile.write(raw)
                except (ConnectionAbortedError, ConnectionResetError, BrokenPipeError):
                    pass

        self.srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.port = self.srv.server_address[1]
        self.t = threading.Thread(target=self.srv.serve_forever, daemon=True)
        self.t.start()

    @property
    def openai_url(self) -> str:
        return f"http://127.0.0.1:{self.port}/v1/chat/completions"

    @property
    def anthropic_url(self) -> str:
        return f"http://127.0.0.1:{self.port}/v1/messages"

    def close(self):
        self.srv.shutdown()
        self.srv.server_close()


class PinyinAndGateTests(unittest.TestCase):
    def test_layer1_fuzzy_hotwords_and_zero_false_positives(self):
        hw = pf.compile_fuzzy_hotwords(["语音输入法", "流式输出", "核验", "提示词", "帧率", "缪斯"])
        self.assertEqual(
            pf.apply_fuzzy_hotwords("但总感觉还和其他的运营收入法差了一点。", hw),
            "但总感觉还和其他的语音输入法差了一点。",
        )
        self.assertEqual(
            pf.apply_fuzzy_hotwords("因为我们是流逝输出，能不能改？", hw),
            "因为我们是流式输出，能不能改？",
        )
        self.assertEqual(
            pf.apply_fuzzy_hotwords("然后做完之后，详细的合言，给我用上。", hw),
            "然后做完之后，详细的核验，给我用上。",
        )
        # Polyphone over-expansion regression: 都是差不多 must never rewrite to 提示词不多,
        # while 谬思 (explicit rare-target reading of 缪斯) still matches.
        self.assertEqual(
            pf.apply_fuzzy_hotwords("其实效果都是差不多。", hw),
            "其实效果都是差不多。",
        )
        self.assertEqual(
            pf.apply_fuzzy_hotwords("这个叫谬思工具。", hw),
            "这个叫缪斯工具。",
        )
        # Unrelated phrases must stay untouched.
        self.assertEqual(
            pf.apply_fuzzy_hotwords("时间流逝得很快，今天的运营报告很好。", hw),
            "时间流逝得很快，今天的运营报告很好。",
        )
        # Protected spans must never be touched.
        self.assertEqual(
            pf.apply_fuzzy_hotwords("详细的合言", hw, protected_spans=[(3, 5)]),
            "详细的合言",
        )

    def test_layer2_anti_hallucination_gate(self):
        cases = [
            # Dangerous hallucinations rolled back completely
            ("因为我们是流逝输出，能不能做成一边输出一边改？", "因为我们是留血输出，能不能做成一边输出一边改？", False,
             "因为我们是流逝输出，能不能做成一边输出一边改？"),
            ("然后做完之后，详细的合言，给我用上最新版。", "然后做完之后，详细的讲言，给我用上最新版。", False,
             "然后做完之后，详细的合言，给我用上最新版。"),
            ("因为我们是流逝输出，能不能做成一边输出一边改？", "是的，可以。", False,
             "因为我们是流逝输出，能不能做成一边输出一边改？"),
            ("这个模型的准确率还是不够高。", "无错", True,
             "这个模型的准确率还是不够高。"),
            ("你去F盘开一个新的项目吧，就叫做AI入门科普视频项目。", "你去F盘开一个新的项目吧，就叫做AI入门科妇视频项目。", False,
             "你去F盘开一个新的项目吧，就叫做AI入门科普视频项目。"),
            ("我刚才在微信里跟他说了，明天下午三点开会。", "我刚才在微信里跟他说了，明天三点开会。", False,
             "我刚才在微信里跟他说了，明天下午三点开会。"),
            ("价格3.14和8%", "价格31.4和8%", True, "价格3.14和8%"),
            # Valid homophone & phonetic fixes preserved
            ("我觉得默认先走本底小模型比较稳妥。", "我觉得默认先走本地小模型比较稳妥。", False,
             "我觉得默认先走本地小模型比较稳妥。"),
            ("把后端的接口在优化一下，减少延迟。", "把后端的接口再优化一下，减少延迟。", False,
             "把后端的接口再优化一下，减少延迟。"),
            ("然后做完之后，详细的合言，给我用上最新版。", "然后做完之后，详细的核验，给我用上最新版。", True,
             "然后做完之后，详细的核验，给我用上最新版。"),
            ("但总感觉还和其他的运营收入法差了一点。", "但总感觉还和其他的语音输入法差了一点。", True,
             "但总感觉还和其他的语音输入法差了一点。"),
            ("他经常把一些专有名词给听错，比如吉特哈布。", "他经常把一些专有名词给听错，比如GitHub。", True,
             "他经常把一些专有名词给听错，比如GitHub。"),
        ]
        for src, cand, allow_asc, want in cases:
            with self.subTest(src=src, cand=cand):
                self.assertEqual(pf.filter_rewrite(src, cand, allow_ascii_swap=allow_asc), want)

    def test_render_text_integrates_personal_fuzzy_hotwords(self):
        with tempfile.NamedTemporaryFile("w", suffix=".txt", encoding="utf-8", delete=False) as f:
            f.write("语音输入法\n流式输出\n!流逝输出\n")
            path = f.name
        try:
            prefs = asr.personal_preferences(path)
            corr = asr.compile_corrections(prefs)
            fuzzy = pf.compile_fuzzy_hotwords(prefs[3])
            self.assertEqual(
                asr.render_text("测试运营收入法效果。", final=True, corrections=corr, fuzzy_hotwords=fuzzy),
                "测试语音输入法效果。",
            )
            # Protected !流逝输出 must block fuzzy rewrite
            self.assertEqual(
                asr.render_text("保持流逝输出不变。", final=True, corrections=corr, fuzzy_hotwords=fuzzy),
                "保持流逝输出不变。",
            )
        finally:
            os.unlink(path)


class StreamingRewriteAsyncTests(unittest.TestCase):
    def test_clause_by_clause_live_patch_preserves_new_tail(self):
        mapping = {
            "因为我们是流逝输出，": "因为我们是流式输出，",
            "能不能做成一边输出一边改？": "能不能做成一边输出一边改？",
        }

        def handle(_path, body):
            text = body["messages"][-1]["content"]
            time.sleep(0.06)
            return 200, {"choices": [{"message": {"content": mapping.get(text, text)}}]}

        srv = _MockLLMServer(handle)
        updates = []
        ev = threading.Event()

        def on_upd(turn_id, raw, txt):
            updates.append((turn_id, raw, txt))
            ev.set()

        rw = sr.SemanticRewriter(
            mode="cloud",
            cloud_url=srv.openai_url,
            cloud_model="fast-test",
            cloud_api_key="test-token",
            on_update=on_upd,
        )
        try:
            rw.reset_turn()
            # First clause completes with comma while user starts speaking clause 2
            rw.observe("因为我们是流逝输出，能不能", idle_sec=0.0)
            # While clause 1 is rewriting in background, user speaks more words in clause 2
            time.sleep(0.02)
            rw.apply_cached("因为我们是流逝输出，能不能做成一边输出")
            self.assertTrue(ev.wait(timeout=2.0), "expected mid-utterance async update")
            _, _, patched = updates[-1]
            self.assertEqual(patched, "因为我们是流式输出，能不能做成一边输出")

            final_out, _ms, changed = rw.finish_rewrite("因为我们是流逝输出，能不能做成一边输出一边改？")
            self.assertTrue(changed)
            self.assertEqual(final_out, "因为我们是流式输出，能不能做成一边输出一边改？")
        finally:
            rw.close()
            srv.close()

    def test_finish_rewrite_is_nonblocking_and_learns_in_background(self):
        learned = []
        ev = threading.Event()
        seen_ctx = []

        def slow_handle(_path, body):
            seen_ctx.append(body["messages"][0]["content"])
            text = body["messages"][-1]["content"]
            time.sleep(0.35)
            return 200, {"choices": [{"message": {"content": text.replace("上品", "上屏")}}]}

        srv = _MockLLMServer(slow_handle)
        rw = sr.SemanticRewriter(
            mode="cloud",
            cloud_url=srv.openai_url,
            cloud_model="slow-ctx",
            cloud_api_key="test-token",
            on_learned=lambda s, d, mode, prot: (learned.append((s, d, mode)), ev.set()),
        )
        try:
            rw.record_context("我们在调试语音输入法上屏速度。")
            rw.reset_turn()
            # Uncached trailing clause must NOT stall release!
            t0 = time.perf_counter()
            out, _ms, changed = rw.finish_rewrite("但是上品很慢")
            dt_ms = (time.perf_counter() - t0) * 1000.0
            self.assertEqual(out, "但是上品很慢")
            self.assertFalse(changed)
            self.assertLess(dt_ms, 100.0, f"expected non-blocking release, took {dt_ms:.1f}ms")
            # Background learn_only job still finishes with rolling context and triggers on_learned!
            self.assertTrue(ev.wait(timeout=2.0), "expected background learn_only callback")
            self.assertIn("语音输入法上屏速度", seen_ctx[0])
            self.assertEqual(learned[0][0], "但是上品很慢")
            self.assertEqual(learned[0][1], "但是上屏很慢")
        finally:
            rw.close()
            srv.close()

    def test_auto_learn_flywheel_and_itn_approx_ranges(self):
        # Stutter dedup fix (SequenceMatcher leading-char delete)
        self.assertEqual(
            pf.filter_rewrite("能不能搞全全自动闭环？", "能不能搞全自动闭环？", allow_ascii_swap=True),
            "能不能搞全自动闭环？",
        )
        # Approximate Chinese ranges must never turn into positional digits
        for s in ("两三秒", "三四个", "五六个人", "一两分钟", "十二三秒", "两三千个", "八九十个"):
            self.assertEqual(itn.normalize(s), s)
        self.assertEqual(itn.normalize("二十三秒"), "23秒")

        with tempfile.TemporaryDirectory() as td:
            jpath = os.path.join(td, al.FILE_NAME)
            learner = al.AutoLearner(jpath)
            # Single-char grammar swap must NEVER be learned
            self.assertEqual(learner.learn_from_pair("频繁的在打错字", "频繁地再打错字", source="cloud"), [])
            # Protected term must NEVER be learned
            self.assertEqual(
                learner.learn_from_pair("但是上品很慢", "但是上屏很慢", source="user_edit", protected_terms=("上品",)),
                [],
            )
            # Unshown background rewrites (cloud_bg) must NEVER auto-promote.
            for ctx in ("但是上品很慢", "才会上品啊", "每次上品都慢"):
                learner.learn_from_pair(ctx, ctx.replace("上品", "上屏"), source="cloud_bg")
            self.assertEqual(learner.active_rules(), ([], []))
            # Stop-neighbor 1-char expansions & 2-char near-edits must NEVER be learned from cloud.
            self.assertEqual(learner.learn_from_pair("我跳了一个", "我挑了一个", source="cloud"), [])
            self.assertEqual(learner.learn_from_pair("这个制改一下", "这个制给一下", source="cloud"), [])
            # Cloud 2-char fix requires >= 3 hits across >= 2 distinct sentence contexts before promotion.
            learner.learn_from_pair("但是上品很慢", "但是上屏很慢", source="cloud")
            self.assertEqual(learner.active_rules(), ([], []))
            learner.learn_from_pair("才会上品啊", "才会上屏啊", source="cloud")
            self.assertEqual(learner.active_rules(), ([], []))
            learner.learn_from_pair("每次上品都慢", "每次上屏都慢", source="cloud")
            repls, targets = learner.active_rules()
            self.assertIn(("上品", "上屏"), repls)
            self.assertIn("上屏", targets)
            # Blocked entry must never re-learn or activate.
            learner2_data = json.loads(pathlib.Path(jpath).read_text(encoding="utf-8"))
            learner2_data["entries"][0]["blocked"] = True
            pathlib.Path(jpath).write_text(json.dumps(learner2_data, ensure_ascii=False), encoding="utf-8")
            blocked_learner = al.AutoLearner(jpath)
            self.assertEqual(blocked_learner.active_rules(), ([], []))
            self.assertEqual(blocked_learner.learn_from_pair("再测上品一次", "再测上屏一次", source="user_edit"), [])
            # User manual edit promotes immediately and survives reload
            learner.learn_from_pair("详细的合言", "详细的核验", source="user_edit")
            reloaded = al.AutoLearner(jpath)
            r2, _ = reloaded.active_rules()
            self.assertIn(("合言", "核验"), r2)
            # Manual personal-words override always beats auto-learned
            merged = reloaded.merge_into_preferences(([], [("上品", "商品")], [], ["商品"]))
            self.assertEqual(dict(merged[1])["上品"], "商品")

    def test_pause_triggered_tail_polish_and_anthropic_format(self):
        def handle(_path, body):
            text = body["messages"][-1]["content"]
            out = text.replace("本底小模型", "本地小模型")
            return 200, {"content": [{"type": "text", "text": out}]}

        srv = _MockLLMServer(handle)
        updates = []
        ev = threading.Event()
        rw = sr.SemanticRewriter(
            mode="cloud",
            cloud_url=srv.anthropic_url,
            cloud_model="flash-lite",
            cloud_api_key="test-token",
            on_update=lambda tid, raw, txt: (updates.append(txt), ev.set()),
        )
        try:
            rw.reset_turn()
            # Not enough pause -> should NOT fire yet
            rw.observe("默认走本底小模型", idle_sec=0.10)
            time.sleep(0.08)
            self.assertEqual(len(srv.calls), 0)
            # Pause >= 0.35s -> fires background tail rewrite
            rw.observe("默认走本底小模型", idle_sec=0.40)
            self.assertTrue(ev.wait(timeout=2.0))
            self.assertEqual(updates[-1], "默认走本地小模型")
            # Subsequent finish_rewrite hits cache immediately (<15ms)
            out, ms, _ = rw.finish_rewrite("默认走本底小模型")
            self.assertEqual(out, "默认走本地小模型")
            self.assertLess(ms, 50.0)
        finally:
            rw.close()
            srv.close()

    def test_stale_turn_discarded_and_timeout_degrades_safely(self):
        def slow_handle(_path, body):
            text = body["messages"][-1]["content"]
            time.sleep(0.6)
            return 200, {"choices": [{"message": {"content": text.replace("合言", "核验")}}]}

        srv = _MockLLMServer(slow_handle)
        updates = []
        rw = sr.SemanticRewriter(
            mode="cloud",
            cloud_url=srv.openai_url,
            cloud_model="slow-test",
            cloud_api_key="test-token",
            on_update=lambda tid, raw, txt: updates.append((tid, txt)),
        )
        try:
            t1 = rw.reset_turn()
            rw.observe("详细的合言，下一句", idle_sec=0.0)
            # User cancels and starts turn 2 before turn 1 finishes
            t2 = rw.reset_turn()
            self.assertNotEqual(t1, t2)
            # Finish turn 2 with tight timeout -> must return original text promptly, never hang
            t0 = time.perf_counter()
            out, _, _ = rw.finish_rewrite("这一句超时要安全降级。", timeout_ms=120)
            dt_ms = (time.perf_counter() - t0) * 1000.0
            self.assertEqual(out, "这一句超时要安全降级。")
            self.assertLess(dt_ms, 350.0)
            time.sleep(0.65)
            # Stale turn 1 update must NEVER fire for turn 2
            self.assertFalse(any(tid == t1 for tid, _ in updates))
        finally:
            rw.close()
            srv.close()


class SidecarEndToEndTests(unittest.TestCase):
    def test_tinyasr_sidecar_hot_switch_and_real_local_rewrite(self):
        dll = REPO / "tools" / "tinyasr.dll"
        tdir = REPO / "models" / "tinyasr-zh"
        mdl_str, srv_str = sr.find_local_paths()
        mdl = pathlib.Path(mdl_str) if mdl_str else pathlib.Path()
        srv_exe = pathlib.Path(srv_str) if srv_str else pathlib.Path()
        wav_path = REPO / "models" / "sherpa-onnx-streaming-zipformer-zh-14M-2023-02-23" / "test_wavs" / "0.wav"
        if not (dll.is_file() and tdir.is_dir() and mdl.is_file() and srv_exe.is_file()):
            self.skipTest("local TinyASR or rewrite model artifacts not present")

        # Use bundled portable Python if present to verify zero missing deps in runtime/
        py = pathlib.Path(os.environ.get("OUUUTPUT_PYTHON", ""))
        if not py.is_file():
            py = pathlib.Path(sys.executable)

        proc = subprocess.Popen(
            [
                str(py), "-B", str(TOOLS / "asr_sidecar.py"),
                "--engine", "tinyasr",
                "--tinyasr-dir", str(tdir),
                "--tinyasr-dll", str(dll),
                "--rewrite-mode", "local",
                "--rewrite-local-model", str(mdl),
                "--rewrite-local-server", str(srv_exe),
                "--rewrite-local-threads", "8",
                "--no-auto-learn",
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        assert proc.stdin is not None and proc.stdout is not None
        try:
            ready_line = proc.stdout.readline()
            ready = json.loads(ready_line)
            self.assertEqual(ready["type"], "ready")
            self.assertEqual(ready["model"], "tinyasr-zh-35mb")
            self.assertEqual(ready["rewrite_mode"], "local")

            # Wait briefly for local llama-server warmup to complete, then feed real WAV
            time.sleep(2.5)
            with wave.open(str(wav_path), "rb") as wf:
                pcm = wf.readframes(wf.getnframes())
            proc.stdin.write(json.dumps({"cmd": "reset", "turn": 1}) + "\n")
            proc.stdin.flush()
            self.assertEqual(json.loads(proc.stdout.readline())["type"], "reset")

            chunk = 1600 * 2  # 100ms PCM16
            for i in range(0, len(pcm), chunk):
                b64 = base64.b64encode(pcm[i:i + chunk]).decode("ascii")
                proc.stdin.write(json.dumps({"cmd": "audio", "pcm": b64}) + "\n")
            proc.stdin.write(json.dumps({"cmd": "finish"}) + "\n")
            proc.stdin.flush()

            msgs = []
            deadline = time.monotonic() + 15.0
            while time.monotonic() < deadline:
                ln = proc.stdout.readline()
                if not ln:
                    break
                obj = json.loads(ln)
                msgs.append(obj)
                if obj.get("type") == "final":
                    break
            finals = [m for m in msgs if m.get("type") == "final"]
            self.assertEqual(len(finals), 1, f"expected final, got {msgs}")
            self.assertTrue(finals[0]["text"], "expected non-empty transcription")
            self.assertEqual(finals[0].get("rewrite_mode"), "local")
            self.assertNotIn("error", [m.get("type") for m in msgs])

            # Hot switch rewrite_mode -> off (must ack and keep sidecar responsive)
            proc.stdin.write(json.dumps({"cmd": "set", "key": "rewrite_mode", "value": "off"}) + "\n")
            proc.stdin.flush()
            ack = json.loads(proc.stdout.readline())
            self.assertEqual(ack, {"type": "set_ack", "key": "rewrite_mode", "ok": True})

            proc.stdin.write(json.dumps({"cmd": "quit"}) + "\n")
            proc.stdin.flush()
            proc.wait(timeout=10)
            self.assertEqual(proc.returncode, 0)
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)
            for pipe in (proc.stdin, proc.stdout, proc.stderr):
                if pipe is not None:
                    pipe.close()


class DiffSpansAndCloudIntegrationTests(unittest.TestCase):
    def test_diff_rewritten_spans_tracks_edits_precisely(self):
        self.assertEqual(sr.diff_rewritten_spans("", "abc"), [])
        self.assertEqual(sr.diff_rewritten_spans("abc", "abc"), [])
        # Single homophone replacement
        s1 = sr.diff_rewritten_spans("因为我们是流逝输出。", "因为我们是流式输出。")
        self.assertEqual(s1, [[6, 7]])
        self.assertEqual("因为我们是流式输出。"[6:7], "式")
        # Two disjoint replacements + English swap
        base = "这个私化效果，我在吉特哈布看过。"
        rewritten = "这个丝滑效果，我在GitHub看过。"
        s2 = sr.diff_rewritten_spans(base, rewritten)
        self.assertEqual([rewritten[a:b] for a, b in s2], ["丝滑", "GitHub"])
        # Trailing punctuation stripped consistently keeps span exact
        self.assertEqual(
            sr.diff_rewritten_spans("这个效果非常私化", "这个效果非常丝滑"),
            [[6, 8]],
        )

    def test_tinyasr_sidecar_emits_cloud_spans_only_in_cloud_mode(self):
        dll = REPO / "tools" / "tinyasr.dll"
        tdir = REPO / "models" / "tinyasr-zh"
        wav_path = REPO / "models" / "sherpa-onnx-streaming-zipformer-zh-14M-2023-02-23" / "test_wavs" / "0.wav"
        if not (dll.is_file() and tdir.is_dir() and wav_path.is_file()):
            self.skipTest("TinyASR artifacts or test wav not present")

        # Use OUUUTPUT_PYTHON if set to verify custom/portable Python runtime
        py = pathlib.Path(os.environ.get("OUUUTPUT_PYTHON", ""))
        if not py.is_file():
            py = pathlib.Path(sys.executable)

        # Pick an allowed homophone swap dynamically so filter_rewrite always accepts it.
        def pick_homophone_edit(text: str) -> str:
            tbl = pf._load_table()
            for idx, ch in enumerate(text):
                if ch in ("的", "地", "得"):
                    return text[:idx] + ("得" if ch == "的" else "的") + text[idx + 1 :]
                pys = tbl.get(ch, ())
                if not pys:
                    continue
                for cand, cpys in tbl.items():
                    if cand != ch and pys[0] in cpys:
                        return text[:idx] + cand + text[idx + 1 :]
            return text

        def handle(_path, body):
            text = body["messages"][-1]["content"]
            return 200, {"content": [{"type": "text", "text": pick_homophone_edit(text)}]}

        srv = _MockLLMServer(handle)
        proc = subprocess.Popen(
            [
                str(py), "-B", str(TOOLS / "asr_sidecar.py"),
                "--engine", "tinyasr",
                "--tinyasr-dir", str(tdir),
                "--tinyasr-dll", str(dll),
                "--rewrite-mode", "cloud",
                "--rewrite-cloud-url", srv.anthropic_url,
                "--rewrite-cloud-model", "mock-cloud",
                "--no-auto-learn",
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            env={**os.environ, "OUUUTPUT_REWRITE_API_KEY": "test-cloud-token"},
        )
        assert proc.stdin is not None and proc.stdout is not None
        out_q: list[dict] = []
        out_cv = threading.Condition()
        reader_done = [False]

        def _drain_stdout():
            try:
                assert proc.stdout is not None
                for ln in proc.stdout:
                    ln = ln.strip()
                    if not ln:
                        continue
                    obj = json.loads(ln)
                    with out_cv:
                        out_q.append(obj)
                        out_cv.notify_all()
            finally:
                with out_cv:
                    reader_done[0] = True
                    out_cv.notify_all()

        reader = threading.Thread(target=_drain_stdout, daemon=True)
        reader.start()

        def next_msg(timeout_sec: float = 10.0) -> dict:
            deadline = time.monotonic() + timeout_sec
            with out_cv:
                while not out_q and not reader_done[0]:
                    rem = deadline - time.monotonic()
                    if rem <= 0:
                        raise TimeoutError("timed out waiting for sidecar stdout")
                    out_cv.wait(rem)
                if not out_q:
                    raise EOFError("sidecar stdout closed unexpectedly")
                return out_q.pop(0)

        try:
            ready = next_msg()
            self.assertEqual(ready["type"], "ready")
            self.assertEqual(ready["rewrite_mode"], "cloud")

            with wave.open(str(wav_path), "rb") as wf:
                pcm = wf.readframes(wf.getnframes())
            proc.stdin.write(json.dumps({"cmd": "reset", "turn": 1}) + "\n")
            proc.stdin.flush()
            self.assertEqual(next_msg()["type"], "reset")

            chunk = 1600 * 2  # 100ms
            for i in range(0, len(pcm), chunk):
                b64 = base64.b64encode(pcm[i:i + chunk]).decode("ascii")
                proc.stdin.write(json.dumps({"cmd": "audio", "pcm": b64}) + "\n")
            # Feed 500ms silence so pause-triggered cloud rewrite runs mid-turn
            silent_b64 = base64.b64encode(b"\x00" * (1600 * 2)).decode("ascii")
            for _ in range(5):
                proc.stdin.write(json.dumps({"cmd": "audio", "pcm": silent_b64}) + "\n")
                proc.stdin.flush()
                time.sleep(0.03)
            # Wait briefly for mock HTTP response to trigger on_rewrite_update
            time.sleep(0.25)
            proc.stdin.write(json.dumps({"cmd": "finish"}) + "\n")
            proc.stdin.flush()

            msgs = []
            deadline = time.monotonic() + 10.0
            while time.monotonic() < deadline:
                obj = next_msg(max(0.1, deadline - time.monotonic()))
                msgs.append(obj)
                if obj.get("type") == "final":
                    break

            finals = [m for m in msgs if m.get("type") == "final"]
            self.assertEqual(len(finals), 1)
            final = finals[0]
            self.assertTrue(srv.calls, "expected cloud endpoint to be called")
            self.assertTrue(final.get("cloud_spans"), f"expected cloud_spans in final: {final}")
            for a, b in final["cloud_spans"]:
                self.assertGreater(b, a)
                self.assertLessEqual(b, len(final["text"]))

            cloud_partials = [m for m in msgs if m.get("type") == "partial" and m.get("cloud_spans")]
            self.assertTrue(cloud_partials, f"expected partial with cloud_spans, got {msgs}")

            # Switch to off -> next turn must never emit cloud_spans
            proc.stdin.write(json.dumps({"cmd": "set", "key": "rewrite_mode", "value": "off"}) + "\n")
            proc.stdin.flush()
            self.assertEqual(next_msg()["type"], "set_ack")

            proc.stdin.write(json.dumps({"cmd": "reset", "turn": 2}) + "\n")
            proc.stdin.flush()
            self.assertEqual(next_msg()["type"], "reset")
            for i in range(0, len(pcm), chunk):
                b64 = base64.b64encode(pcm[i:i + chunk]).decode("ascii")
                proc.stdin.write(json.dumps({"cmd": "audio", "pcm": b64}) + "\n")
            proc.stdin.write(json.dumps({"cmd": "finish"}) + "\n")
            proc.stdin.flush()
            msgs2 = []
            deadline2 = time.monotonic() + 10.0
            while time.monotonic() < deadline2:
                obj = next_msg(max(0.1, deadline2 - time.monotonic()))
                msgs2.append(obj)
                if obj.get("type") == "final":
                    break
            self.assertFalse(any(m.get("cloud_spans") for m in msgs2), f"unexpected cloud_spans when off: {msgs2}")

            proc.stdin.write(json.dumps({"cmd": "quit"}) + "\n")
            proc.stdin.flush()
            proc.wait(timeout=10)
        finally:
            srv.close()
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)
            reader.join(timeout=2)
            for pipe in (proc.stdin, proc.stdout, proc.stderr):
                if pipe is not None:
                    pipe.close()


class PostRewriteV3Tests(unittest.TestCase):
    def test_filter_rewrite_v3_guards_and_punct_preservation(self):
        # Legitimate comma/space insertions must still work (no regression for post_rewrite=off).
        self.assertEqual(
            pf.filter_rewrite("我们测一下这个功能", "我们，测一下这个功能", allow_ascii_swap=True),
            "我们，测一下这个功能",
        )
        # Never delete or alter question marks.
        self.assertEqual(
            pf.filter_rewrite("这个功能能用吗？", "这个功能能用吗", allow_ascii_swap=True),
            "这个功能能用吗？",
        )
        self.assertEqual(
            pf.filter_rewrite("这个功能能用吗？", "这个功能能用吗。", allow_ascii_swap=True),
            "这个功能能用吗？",
        )
        # Never split ASCII technical tokens by inserting spaces or replacing internal dot.
        self.assertEqual(
            pf.filter_rewrite("请打开CLAUDE.md文件", "请打开CLAUDE .md文件", allow_ascii_swap=True),
            "请打开CLAUDE.md文件",
        )
        self.assertEqual(
            pf.filter_rewrite("请打开CLAUDE.md文件", "请打开CLAUDE、md文件", allow_ascii_swap=True),
            "请打开CLAUDE.md文件",
        )
        # Multiline LLM replies must be rejected wholly instead of truncating.
        self.assertEqual(
            pf.filter_rewrite("第一句测试一下", "第一句测试一下\n解释说明", allow_ascii_swap=True),
            "第一句测试一下",
        )
        # Negation polarity flips must be blocked bidirectionally even in multi-char spans.
        self.assertEqual(
            pf.filter_rewrite("今天不去看电影", "今天步去看电影", allow_ascii_swap=True),
            "今天不去看电影",
        )
        self.assertEqual(
            pf.filter_rewrite("我们没有办法了", "我们每有办法了", allow_ascii_swap=True),
            "我们没有办法了",
        )
        # max_cjk_changed counts replace + delete + insert cumulatively.
        src = "啊我们测一下全全自动流逝输出效果"
        cand = "我们测一下全自动的流式输出效果"  # delete 啊(1) + delete 全(1) + insert 的(1) + replace 逝->式(1) = 4
        self.assertEqual(pf.filter_rewrite(src, cand, allow_ascii_swap=True, max_cjk_changed=3), src)
        self.assertEqual(pf.filter_rewrite(src, cand, allow_ascii_swap=True, max_cjk_changed=4), cand)

    def test_five_stage_post_rewrite_normalization_and_space_mode(self):
        corr = asr.compile_corrections(([], [("CLOD", "CLAUDE.md")], ["CLAUDE.md"], ["语音输入法"]))
        fuzzy = pf.compile_fuzzy_hotwords(["语音输入法"])
        # Halfwidth comma in CJK prose is stripped in space mode while CLAUDE.md, 3D, and ? survive.
        base = "我们 测一下 3D 和 CLAUDE.md 怎么用？"
        cand = "我们,测一下 3D 和 CLAUDE.md 怎么用？"
        out = asr.normalize_post_rewrite_output(
            base, cand, use_itn=True, punct_mode="space",
            merge_terms=True, fix_case=True, corrections=corr, fuzzy_hotwords=fuzzy,
        )
        self.assertIn("3D", out)
        self.assertIn("CLAUDE.md", out)
        self.assertTrue(out.endswith("？"))
        self.assertNotIn(",", out)
        # Trailing newly added halfwidth '!' in CJK prose is stripped in space mode.
        out2 = asr.normalize_post_rewrite_output(
            "今天效果很私化", "今天效果很丝滑!", use_itn=True, punct_mode="space",
            merge_terms=True, fix_case=True, corrections=corr, fuzzy_hotwords=fuzzy,
        )
        self.assertEqual(out2, "今天效果很丝滑")

    def test_keepalive_client_timeout_no_retry_and_no_body_leak(self):
        def slow_or_err(path, _body):
            if path.endswith("/slow"):
                time.sleep(0.55)
                return 200, {"ok": True}
            return 500, {"secret": "SENSITIVE_SECRET_TOKEN_XYZ"}

        srv = _MockLLMServer(slow_or_err)
        try:
            c_slow = sr._KeepAliveClient(f"http://127.0.0.1:{srv.port}/slow", timeout=0.2)
            t0 = time.monotonic()
            with self.assertRaises((TimeoutError, OSError)):
                c_slow.post_json({"a": 1}, {}, timeout=0.2)
            dt = time.monotonic() - t0
            self.assertLess(dt, 0.5, f"timeout should not retry and double wait, took {dt:.3f}s")
            self.assertEqual(len(srv.calls), 1, "timeout must not trigger retry")
            c_slow.close()

            c_err = sr._KeepAliveClient(f"http://127.0.0.1:{srv.port}/err", timeout=1.0)
            with self.assertRaises(sr._HttpStatusError) as cm:
                c_err.post_json({"a": 1}, {}, timeout=1.0)
            self.assertEqual(str(cm.exception), "HTTP 500")
            self.assertNotIn("SENSITIVE_SECRET_TOKEN_XYZ", str(cm.exception))
            c_err.close()
        finally:
            srv.close()

    def test_post_rewrite_worker_isolation_context_cancel_and_auto_learn(self):
        seen_sys: list[str] = []

        def handle(_path, body):
            seen_sys.append(body["messages"][0]["content"])
            text = body["messages"][-1]["content"]
            return 200, {"choices": [{"message": {"content": text.replace("流逝", "流式")}}]}

        srv = _MockLLMServer(handle)
        results: list[dict] = []
        learned: list[tuple] = []
        ev = threading.Event()

        def on_post(obj):
            results.append(obj)
            ev.set()

        rw = sr.SemanticRewriter(
            mode="cloud",
            post_rewrite="auto",
            cloud_url=srv.openai_url,
            cloud_model="fast-test",
            cloud_api_key="test-token",
            on_learned=lambda s, d, m, p: learned.append((s, d, m)),
            on_post_rewrite=on_post,
        )
        try:
            # Hold-phase APIs must stay strictly local (zero cloud calls).
            rw.reset_turn()
            rw.observe("因为我们是流逝输出，请检查一下。", idle_sec=0.5)
            self.assertEqual(rw.apply_cached("因为我们是流逝输出，请检查一下。"), "因为我们是流逝输出，请检查一下。")
            out, ms, changed = rw.finish_rewrite("因为我们是流逝输出，请检查一下。")
            self.assertEqual(out, "因为我们是流逝输出，请检查一下。")
            self.assertFalse(changed)
            self.assertEqual(len(srv.calls), 0)

            # Enqueue post-rewrite: wakes quickly via Condition, emits post_rewrite, zero auto_learn.
            t0 = time.perf_counter()
            rw.enqueue_post_rewrite(11, "因为我们是流逝输出。", ctx_key="0x1:100:Edit")
            self.assertTrue(ev.wait(timeout=1.5))
            dt_ms = (time.perf_counter() - t0) * 1000.0
            self.assertLess(dt_ms, 250.0, f"expected prompt Condition wakeup, took {dt_ms:.1f}ms")
            r1 = results[-1]
            self.assertEqual(r1["post_id"], 11)
            self.assertEqual(r1["status"], "ok")
            self.assertTrue(r1["changed"])
            self.assertEqual(r1["text"], "因为我们是流式输出。")
            self.assertEqual(r1["cloud_spans"], [[6, 7]])
            self.assertEqual(learned, [], "post_rewrite must never auto-learn before Rust confirms")

            # Same ctx_key sees confirmed base ("流逝"), NOT unverified rewritten ("流式").
            ev.clear()
            rw.enqueue_post_rewrite(12, "第二句也是流逝输出。", ctx_key="0x1:100:Edit")
            self.assertTrue(ev.wait(timeout=1.5))
            self.assertIn("因为我们是流逝输出", seen_sys[-1])
            self.assertNotIn("因为我们是流式输出", seen_sys[-1])

            # Switching ctx_key clears prior window context completely.
            ev.clear()
            rw.enqueue_post_rewrite(13, "新窗口的流逝输出。", ctx_key="0x2:200:Chrome_WidgetWin_1")
            self.assertTrue(ev.wait(timeout=1.5))
            self.assertNotIn("因为我们是流逝输出", seen_sys[-1])
            self.assertNotIn("第二句也是流逝输出", seen_sys[-1])
            # set_mode clears recent context completely; inactive enqueue must not mutate it.
            rw.set_mode("off")
            self.assertEqual(
                rw.enqueue_post_rewrite(15, "关闭后不应入队也不应污染语境。", ctx_key="0x3:300:Edit"),
                0,
            )
            self.assertEqual(list(rw._recent_context), [])
            rw.set_mode("cloud")
            rw.set_post_rewrite("auto")
            ev.clear()
            rw.enqueue_post_rewrite(14, "切模式后的流逝输出。", ctx_key="0x2:200:Chrome_WidgetWin_1")
            self.assertTrue(ev.wait(timeout=1.5))
            self.assertNotIn("新窗口的流逝输出", seen_sys[-1])
        finally:
            rw.close()
            srv.close()

        # Missing API key returns status="nokey" without 5s backoff.
        nokey_res: list[dict] = []
        ev_nk = threading.Event()
        rw_nk = sr.SemanticRewriter(
            mode="cloud",
            post_rewrite="auto",
            cloud_url="http://127.0.0.1:1/v1/chat/completions",
            cloud_model="fast-test",
            cloud_key_env="OUUUTPUT_TEST_MISSING_KEY_ENV_XYZ",
            on_post_rewrite=lambda obj: (nokey_res.append(obj), ev_nk.set()),
        )
        try:
            rw_nk.enqueue_post_rewrite(21, "测试缺失密钥返回状态。", ctx_key="0x9:1:Edit")
            self.assertTrue(ev_nk.wait(timeout=1.5))
            self.assertEqual(nokey_res[-1]["status"], "nokey")
            self.assertFalse(nokey_res[-1]["changed"])
        finally:
            rw_nk.close()

        # auto_learn: cloud_post rejects CJK->ASCII blind swap and requires cnt >= 2 even for >=4 chars.
        with tempfile.TemporaryDirectory() as td:
            jpath = os.path.join(td, al.FILE_NAME)
            learner = al.AutoLearner(jpath)
            self.assertEqual(
                learner.learn_from_pair("我在吉特哈布看过", "我在GitHub看过", source="cloud_post"),
                [],
            )
            # Defense-in-depth: negation flip must never be learned even if passed directly.
            self.assertEqual(
                learner.learn_from_pair("请不要删掉这行", "请部要删掉这行", source="cloud_post"),
                [],
            )
            learner.learn_from_pair("测试刘是书处", "测试流式输出", source="cloud_post")
            self.assertEqual(learner.active_rules(), ([], []))
            learner.learn_from_pair("这是刘是书处", "这是流式输出", source="cloud_post")
            repls, _ = learner.active_rules()
            self.assertIn(("刘是书处", "流式输出"), repls)

    def test_tinyasr_sidecar_post_rewrite_end_to_end_and_vad_isolation(self):
        dll = REPO / "tools" / "tinyasr.dll"
        tdir = REPO / "models" / "tinyasr-zh"
        wav_path = REPO / "models" / "sherpa-onnx-streaming-zipformer-zh-14M-2023-02-23" / "test_wavs" / "0.wav"
        if not (dll.is_file() and tdir.is_dir() and wav_path.is_file()):
            self.skipTest("TinyASR artifacts or test wav not present")

        # Use OUUUTPUT_PYTHON if set to verify custom/portable Python runtime
        py = pathlib.Path(os.environ.get("OUUUTPUT_PYTHON", ""))
        if not py.is_file():
            py = pathlib.Path(sys.executable)

        def pick_homophone_edit(text: str) -> str:
            tbl = pf._load_table()
            for idx, ch in enumerate(text):
                if ch in ("的", "地", "得"):
                    return text[:idx] + ("得" if ch == "的" else "的") + text[idx + 1 :]
                pys = tbl.get(ch, ())
                if not pys:
                    continue
                for cand, cpys in tbl.items():
                    if cand != ch and pys[0] in cpys and cand not in pf._NEGATION_CHARS and ch not in pf._NEGATION_CHARS:
                        return text[:idx] + cand + text[idx + 1 :]
            return text

        def handle(_path, body):
            text = body["messages"][-1]["content"]
            return 200, {"content": [{"type": "text", "text": pick_homophone_edit(text)}]}

        srv = _MockLLMServer(handle)
        proc = subprocess.Popen(
            [
                str(py), "-B", str(TOOLS / "asr_sidecar.py"),
                "--engine", "tinyasr",
                "--tinyasr-dir", str(tdir),
                "--tinyasr-dll", str(dll),
                "--rewrite-mode", "cloud",
                "--post-rewrite", "auto",
                "--rule2", "0.4",
                "--rewrite-cloud-url", srv.anthropic_url,
                "--rewrite-cloud-model", "mock-cloud",
                "--no-auto-learn",
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            env={**os.environ, "OUUUTPUT_REWRITE_API_KEY": "test-cloud-token"},
        )
        assert proc.stdin is not None and proc.stdout is not None
        out_q: list[dict] = []
        out_cv = threading.Condition()
        reader_done = [False]

        def _drain():
            try:
                assert proc.stdout is not None
                for ln in proc.stdout:
                    ln = ln.strip()
                    if not ln:
                        continue
                    obj = json.loads(ln)
                    with out_cv:
                        out_q.append(obj)
                        out_cv.notify_all()
            finally:
                with out_cv:
                    reader_done[0] = True
                    out_cv.notify_all()

        reader = threading.Thread(target=_drain, daemon=True)
        reader.start()

        def next_msg(timeout_sec: float = 10.0) -> dict:
            deadline = time.monotonic() + timeout_sec
            with out_cv:
                while not out_q and not reader_done[0]:
                    rem = deadline - time.monotonic()
                    if rem <= 0:
                        raise TimeoutError("timed out waiting for sidecar stdout")
                    out_cv.wait(rem)
                if not out_q:
                    raise EOFError("sidecar stdout closed unexpectedly")
                return out_q.pop(0)

        try:
            ready = next_msg()
            self.assertEqual(ready["type"], "ready")
            self.assertEqual(ready["post_rewrite"], "auto")

            with wave.open(str(wav_path), "rb") as wf:
                pcm = wf.readframes(wf.getnframes())
            proc.stdin.write(json.dumps({"cmd": "reset", "turn": 1}) + "\n")
            proc.stdin.flush()
            self.assertEqual(next_msg()["type"], "reset")

            chunk = 1600 * 2
            for i in range(0, len(pcm), chunk):
                b64 = base64.b64encode(pcm[i:i + chunk]).decode("ascii")
                proc.stdin.write(json.dumps({"cmd": "audio", "pcm": b64}) + "\n")
            # Feed 500ms silence -> triggers TinyASR VAD endpoint (>= 0.4s)
            silent_b64 = base64.b64encode(b"\x00" * (1600 * 2)).decode("ascii")
            for _ in range(5):
                proc.stdin.write(json.dumps({"cmd": "audio", "pcm": silent_b64}) + "\n")
            proc.stdin.write(json.dumps({"cmd": "finish"}) + "\n")
            proc.stdin.flush()

            msgs = []
            deadline = time.monotonic() + 10.0
            while time.monotonic() < deadline:
                obj = next_msg(max(0.1, deadline - time.monotonic()))
                msgs.append(obj)
                if obj.get("type") == "final" and obj.get("reason") == "finish":
                    break

            # Hold + VAD endpoint + finish must make ZERO cloud calls and emit ZERO cloud_spans.
            self.assertEqual(len(srv.calls), 0, f"expected zero cloud calls before rewrite_after_commit, got {srv.calls}")
            self.assertFalse(any(m.get("cloud_spans") for m in msgs), f"unexpected cloud_spans before commit: {msgs}")
            finals_text = "".join(m.get("text", "") for m in msgs if m.get("type") == "final" and m.get("text"))
            self.assertTrue(finals_text)

            # Now Rust commits and requests post-rewrite.
            proc.stdin.write(json.dumps({
                "cmd": "rewrite_after_commit",
                "post_id": 42,
                "text": finals_text,
                "ctx_key": "0x1234:999:Edit",
            }) + "\n")
            proc.stdin.flush()

            pr = next_msg(5.0)
            self.assertEqual(pr["type"], "post_rewrite")
            self.assertEqual(pr["post_id"], 42)
            self.assertEqual(pr["base"], finals_text)
            self.assertEqual(pr["status"], "ok")
            self.assertTrue(pr["changed"])
            self.assertTrue(pr.get("cloud_spans"))
            self.assertNotIn("turn", pr, "post_rewrite must bypass TurnSequence wrapping")
            self.assertEqual(len(srv.calls), 1)

            proc.stdin.write(json.dumps({"cmd": "quit"}) + "\n")
            proc.stdin.flush()
            proc.wait(timeout=10)
        finally:
            srv.close()
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)
            reader.join(timeout=2)
            for pipe in (proc.stdin, proc.stdout, proc.stderr):
                if pipe is not None:
                    pipe.close()

    def test_tinyasr_sidecar_sensitive_turn_blocks_cloud_and_autolearn(self):
        dll = REPO / "tools" / "tinyasr.dll"
        tdir = REPO / "models" / "tinyasr-zh"
        wav_path = REPO / "models" / "sherpa-onnx-streaming-zipformer-zh-14M-2023-02-23" / "test_wavs" / "0.wav"
        if not (dll.is_file() and tdir.is_dir() and wav_path.is_file()):
            self.skipTest("TinyASR artifacts or test wav not present")

        # Use OUUUTPUT_PYTHON if set to verify custom/portable Python runtime
        py = pathlib.Path(os.environ.get("OUUUTPUT_PYTHON", ""))
        if not py.is_file():
            py = pathlib.Path(sys.executable)

        def pick_homophone_edit(text: str) -> str:
            tbl = pf._load_table()
            for idx, ch in enumerate(text):
                if ch in ("的", "地", "得"):
                    return text[:idx] + ("得" if ch == "的" else "的") + text[idx + 1 :]
                pys = tbl.get(ch, ())
                if not pys:
                    continue
                for cand, cpys in tbl.items():
                    if cand != ch and pys[0] in cpys and cand not in pf._NEGATION_CHARS and ch not in pf._NEGATION_CHARS:
                        return text[:idx] + cand + text[idx + 1 :]
            return text

        seen_prompts: list[str] = []

        def handle(_path, body):
            seen_prompts.append(str(body.get("system", "")))
            text = body["messages"][-1]["content"]
            return 200, {"content": [{"type": "text", "text": pick_homophone_edit(text)}]}

        srv = _MockLLMServer(handle)
        with tempfile.TemporaryDirectory() as td:
            pw_path = pathlib.Path(td) / "personal-words.txt"
            pw_path.write_text("", encoding="utf-8")
            al_path = pathlib.Path(td) / al.FILE_NAME
            proc = subprocess.Popen(
                [
                    str(py), "-B", str(TOOLS / "asr_sidecar.py"),
                    "--engine", "tinyasr",
                    "--tinyasr-dir", str(tdir),
                    "--tinyasr-dll", str(dll),
                    "--personal-words", str(pw_path),
                    "--rewrite-mode", "cloud",
                    "--post-rewrite", "off",
                    "--rewrite-cloud-url", srv.anthropic_url,
                    "--rewrite-cloud-model", "mock-cloud",
                    "--auto-learned-path", str(al_path),
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
                env={**os.environ, "OUUUTPUT_REWRITE_API_KEY": "test-cloud-token"},
            )
            assert proc.stdin is not None and proc.stdout is not None
            out_q: list[dict] = []
            out_cv = threading.Condition()
            reader_done = [False]

            def _drain():
                try:
                    assert proc.stdout is not None
                    for ln in proc.stdout:
                        ln = ln.strip()
                        if not ln:
                            continue
                        obj = json.loads(ln)
                        with out_cv:
                            out_q.append(obj)
                            out_cv.notify_all()
                finally:
                    with out_cv:
                        reader_done[0] = True
                        out_cv.notify_all()

            reader = threading.Thread(target=_drain, daemon=True)
            reader.start()

            def next_msg(timeout_sec: float = 10.0) -> dict:
                deadline = time.monotonic() + timeout_sec
                with out_cv:
                    while not out_q and not reader_done[0]:
                        rem = deadline - time.monotonic()
                        if rem <= 0:
                            raise TimeoutError("timed out waiting for sidecar stdout")
                        out_cv.wait(rem)
                    if not out_q:
                        raise EOFError("sidecar stdout closed unexpectedly")
                    return out_q.pop(0)

            try:
                ready = next_msg()
                self.assertEqual(ready["type"], "ready")
                with wave.open(str(wav_path), "rb") as wf:
                    pcm = wf.readframes(wf.getnframes())
                chunk = 1600 * 2
                silent_b64 = base64.b64encode(b"\x00" * (1600 * 2)).decode("ascii")

                # Turn 1: sensitive=True even with rewrite_mode=cloud & post_rewrite=off
                proc.stdin.write(json.dumps({"cmd": "reset", "turn": 1, "sensitive": True}) + "\n")
                proc.stdin.flush()
                self.assertEqual(next_msg()["type"], "reset")
                for i in range(0, len(pcm), chunk):
                    b64 = base64.b64encode(pcm[i:i + chunk]).decode("ascii")
                    proc.stdin.write(json.dumps({"cmd": "audio", "pcm": b64}) + "\n")
                for _ in range(5):
                    proc.stdin.write(json.dumps({"cmd": "audio", "pcm": silent_b64}) + "\n")
                    proc.stdin.flush()
                    time.sleep(0.03)
                time.sleep(0.25)
                proc.stdin.write(json.dumps({"cmd": "finish"}) + "\n")
                proc.stdin.flush()

                msgs1 = []
                dl1 = time.monotonic() + 10.0
                while time.monotonic() < dl1:
                    obj = next_msg(max(0.1, dl1 - time.monotonic()))
                    msgs1.append(obj)
                    if obj.get("type") == "final":
                        break
                finals1 = [m for m in msgs1 if m.get("type") == "final"]
                self.assertEqual(len(finals1), 1)
                sens_text = finals1[0]["text"]
                self.assertTrue(sens_text)

                # Explicit learn & rewrite_after_commit during sensitive turn must also be ignored
                proc.stdin.write(json.dumps({
                    "cmd": "learn",
                    "before": "测试敏感改写",
                    "after": "测试隐私改写",
                    "source": "user_edit",
                }) + "\n")
                proc.stdin.write(json.dumps({
                    "cmd": "rewrite_after_commit",
                    "post_id": 77,
                    "text": sens_text,
                    "ctx_key": "0x1:1:Edit",
                }) + "\n")
                proc.stdin.flush()
                time.sleep(0.25)

                self.assertEqual(len(srv.calls), 0, f"sensitive turn leaked to cloud: {srv.calls}")
                self.assertFalse(any(m.get("cloud_spans") for m in msgs1))
                self.assertFalse(al_path.exists(), "sensitive turn wrote auto-learned.json")

                # Turn 2: normal turn resumes cloud rewrite with ZERO context leak from Turn 1
                proc.stdin.write(json.dumps({"cmd": "reset", "turn": 2, "sensitive": False}) + "\n")
                proc.stdin.flush()
                while True:
                    m = next_msg()
                    self.assertNotEqual(m.get("type"), "post_rewrite")
                    if m.get("type") == "reset":
                        break

                for i in range(0, len(pcm), chunk):
                    b64 = base64.b64encode(pcm[i:i + chunk]).decode("ascii")
                    proc.stdin.write(json.dumps({"cmd": "audio", "pcm": b64}) + "\n")
                for _ in range(5):
                    proc.stdin.write(json.dumps({"cmd": "audio", "pcm": silent_b64}) + "\n")
                    proc.stdin.flush()
                    time.sleep(0.03)
                time.sleep(0.25)
                proc.stdin.write(json.dumps({"cmd": "finish"}) + "\n")
                proc.stdin.flush()

                msgs2 = []
                dl2 = time.monotonic() + 10.0
                while time.monotonic() < dl2:
                    obj = next_msg(max(0.1, dl2 - time.monotonic()))
                    msgs2.append(obj)
                    if obj.get("type") == "final":
                        break
                self.assertTrue(srv.calls, "expected normal turn 2 to resume cloud calls")
                self.assertNotIn(sens_text, seen_prompts[0])

                proc.stdin.write(json.dumps({"cmd": "quit"}) + "\n")
                proc.stdin.flush()
                proc.wait(timeout=10)
            finally:
                srv.close()
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(timeout=5)
                reader.join(timeout=2)
                for pipe in (proc.stdin, proc.stdout, proc.stderr):
                    if pipe is not None:
                        pipe.close()

    def test_keepalive_reused_timeout_recovery_key_resilience_and_filtered_status(self):
        # 1) Fresh timeout must still raise immediately without retry; reused socket timeout recovers once.
        def reused_slow(_path, _body):
            if len(srv.calls) == 1:
                return 200, {"choices": [{"message": {"content": "ok1"}}]}
            if len(srv.calls) == 2:
                time.sleep(0.35)
                return 200, {"choices": [{"message": {"content": "stale"}}]}
            return 200, {"choices": [{"message": {"content": "ok2"}}]}

        real_mono = time.monotonic
        clock_offset = [0.0]

        def shifted_mono():
            return real_mono() + clock_offset[0]

        srv = _MockLLMServer(reused_slow)
        orig_reused_to = sr._KeepAliveClient.REUSED_ATTEMPT_TIMEOUT_SEC
        orig_sr_mono = sr.time.monotonic
        try:
            sr.time.monotonic = shifted_mono
            sr._KeepAliveClient.REUSED_ATTEMPT_TIMEOUT_SEC = 0.15
            cli = sr._KeepAliveClient(srv.openai_url, timeout=1.2)
            r1 = cli.post_json({"x": 1}, {})
            self.assertEqual(r1["choices"][0]["message"]["content"], "ok1")
            r2 = cli.post_json({"x": 2}, {})
            self.assertEqual(r2["choices"][0]["message"]["content"], "ok2")
            self.assertEqual(len(srv.calls), 3)
            # Idle > IDLE_REFRESH_SEC drops old socket proactively (advance virtual clock,
            # never subtract into negative timestamps on freshly-booted CI VMs)
            clock_offset[0] += sr._KeepAliveClient.IDLE_REFRESH_SEC + 1.0
            r3 = cli.post_json({"x": 3}, {})
            self.assertEqual(r3["choices"][0]["message"]["content"], "ok2")
            cli.close()
        finally:
            sr.time.monotonic = orig_sr_mono
            sr._KeepAliveClient.REUSED_ATTEMPT_TIMEOUT_SEC = orig_reused_to
            srv.close()

        # 2) Key cmd negative backoff + stale key reuse on refresh failure
        clock_offset[0] = 0.0
        with tempfile.TemporaryDirectory() as td:
            cnt_file = pathlib.Path(td) / "count.txt"
            key_script = pathlib.Path(td) / "key_helper.py"
            key_script.write_text(
                "import pathlib, sys\n"
                f"cf = pathlib.Path({str(cnt_file)!r})\n"
                "n = int(cf.read_text()) + 1 if cf.exists() else 1\n"
                "cf.write_text(str(n))\n"
                "if n == 1:\n"
                "    print('first-key-123')\n"
                "else:\n"
                "    sys.exit(1)\n",
                encoding="utf-8",
            )
            sr.time.monotonic = shifted_mono
            rw_k = sr.SemanticRewriter(
                mode="cloud",
                post_rewrite="auto",
                cloud_url="http://127.0.0.1:1/v1/chat/completions",
                cloud_model="fast-test",
                cloud_key_env="OUUUTPUT_TEST_NONEXISTENT_KEY_ENV_999",
                cloud_key_cmd=f'"{sys.executable}" "{key_script}"',
            )
            try:
                k1 = rw_k._resolve_cloud_key()
                self.assertEqual(k1, "first-key-123")
                with rw_k._key_cmd_lock:
                    pass
                # Advance virtual clock past 300s hard TTL -> fails on run 2 -> enters 5s backoff & reuses stale key
                clock_offset[0] += 320.0
                k2 = rw_k._resolve_cloud_key()
                self.assertEqual(k2, "first-key-123")
                # Call again immediately -> backoff avoids spawning key_cmd a 3rd time
                k3 = rw_k._resolve_cloud_key()
                self.assertEqual(k3, "first-key-123")
                self.assertEqual(int(cnt_file.read_text()), 2)
            finally:
                sr.time.monotonic = orig_sr_mono
                rw_k.close()

            # 3) OUUUTPUT_LLAMA_SERVER overrides local server discovery
            fake_srv = pathlib.Path(td) / "llama-server.exe"
            fake_srv.write_bytes(b"")
            old_env = os.environ.get("OUUUTPUT_LLAMA_SERVER")
            try:
                os.environ["OUUUTPUT_LLAMA_SERVER"] = str(fake_srv)
                _, resolved_srv = sr.find_local_paths()
                self.assertEqual(resolved_srv, str(fake_srv))
            finally:
                if old_env is None:
                    os.environ.pop("OUUUTPUT_LLAMA_SERVER", None)
                else:
                    os.environ["OUUUTPUT_LLAMA_SERVER"] = old_env

        # 4) _run_post_rewrite distinguishes "filtered" vs "unchanged"
        mode_resp = ["hallucinate"]

        def filter_handle(_path, body):
            text = body["messages"][-1]["content"]
            if mode_resp[0] == "hallucinate":
                return 200, {"choices": [{"message": {"content": "我完全改写成了一句毫不相干的话"}}]}
            return 200, {"choices": [{"message": {"content": text}}]}

        srv2 = _MockLLMServer(filter_handle)
        res2: list[dict] = []
        ev2 = threading.Event()
        rw2 = sr.SemanticRewriter(
            mode="cloud",
            post_rewrite="auto",
            cloud_url=srv2.openai_url,
            cloud_model="fast-test",
            cloud_api_key="test-token",
            on_post_rewrite=lambda o: (res2.append(o), ev2.set()),
        )
        try:
            rw2.enqueue_post_rewrite(101, "今天测试本地识别结果。", ctx_key="0x1:1:Edit")
            self.assertTrue(ev2.wait(timeout=1.5))
            self.assertEqual(res2[-1]["status"], "filtered")
            self.assertFalse(res2[-1]["changed"])

            ev2.clear()
            mode_resp[0] = "same"
            rw2.enqueue_post_rewrite(102, "今天测试本地识别结果。", ctx_key="0x1:1:Edit")
            self.assertTrue(ev2.wait(timeout=1.5))
            self.assertEqual(res2[-1]["status"], "unchanged")
            self.assertFalse(res2[-1]["changed"])
        finally:
            rw2.close()
            srv2.close()


if __name__ == "__main__":
    unittest.main(verbosity=2)

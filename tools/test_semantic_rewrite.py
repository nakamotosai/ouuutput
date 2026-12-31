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
                self.wfile.write(raw)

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
        hw = pf.compile_fuzzy_hotwords(["语音输入法", "流式输出", "核验", "提示词", "帧率"])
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
            # Cloud 2-char fix requires 2 hits before auto-promotion
            learner.learn_from_pair("但是上品很慢", "但是上屏很慢", source="cloud")
            self.assertEqual(learner.active_rules(), ([], []))
            learner.learn_from_pair("才会上品啊", "才会上屏啊", source="cloud")
            repls, targets = learner.active_rules()
            self.assertIn(("上品", "上屏"), repls)
            self.assertIn("上屏", targets)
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
        mdl = REPO / "models" / "rewrite" / "chinese-text-correction-1.5b.Q4_K_M.gguf"
        srv_exe = pathlib.Path(r"F:\Tools\llama-embed\bin\llama-server.exe")
        wav_path = REPO / "models" / "sherpa-onnx-streaming-zipformer-zh-14M-2023-02-23" / "test_wavs" / "0.wav"
        if not (dll.is_file() and tdir.is_dir() and mdl.is_file() and srv_exe.is_file()):
            self.skipTest("local TinyASR or rewrite model artifacts not present")

        # Use bundled portable Python if present to verify zero missing deps in runtime/
        py = pathlib.Path(r"F:\Tools\ouuutput\runtime\python.exe")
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


if __name__ == "__main__":
    unittest.main(verbosity=2)

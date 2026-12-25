"""Targeted, microphone-free regressions for the shipped dictation sidecar."""
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import asr_sidecar as asr
import polish
import repair
import textfix
import xasr_vocab


class FixedPunctuation:
    def __init__(self, result):
        self.result = result

    def add_punctuation(self, _text):
        return self.result


class TextContract(unittest.TestCase):
    def test_period_boundaries(self):
        self.assertEqual(polish.polish("hello. Next time."), "hello. Next time.")
        self.assertEqual(polish.polish("Version 2. Next."), "Version 2. Next.")
        self.assertEqual(polish.polish("99 . 99 / 192 . 168 . 1 . 1"), "99.99 / 192.168.1.1")
        self.assertEqual(asr.render_text("AGENTS . M D", use_itn=False, final=True), "AGENTS.md")
        self.assertEqual(asr.render_text("READ . NEXT", use_itn=False, final=True), "read. next")

    def test_punctuation_must_not_lose_numeric_or_technical_symbols(self):
        for source, damaged in [
            ("收入37.5%和3.14", "收入37.5和314。"),
            ("A+B", "AB。"), ("C++ 和 C#", "C 和 C。"),
            ("邮箱 a@b.com", "邮箱 ab.com。"), ("你好🦜", "你好。"),
            ("价格3.14", "价格31.4。"), ("1/3", "13。"),
        ]:
            with self.subTest(source=source):
                self.assertEqual(asr.punctuate_guarded(FixedPunctuation(damaged), source),
                                 (source, True))
        result = "保持 3 . 14 和 8 %。"
        self.assertEqual(asr.punctuate_guarded(FixedPunctuation(result), "保持3.14和8%"),
                         (result, False))

    def test_space_mode_question_and_ascii_are_independent(self):
        self.assertEqual(textfix.cjk_punct_to_space("没问题！？"), "没问题？")
        self.assertEqual(textfix.cjk_punct_to_space("开始， 下一句。"), "开始 下一句")
        self.assertEqual(textfix.cjk_punct_to_space("前一句  ，后一句"), "前一句  后一句")
        self.assertEqual(textfix.cjk_punct_to_space("域名 a.com；价格3.14？"), "域名 a.com 价格3.14？")
        self.assertEqual(asr.render_text("HELLO，WORLD！ WHY？", punct_mode="space",
                                         use_itn=False, final=True), "hello world why?")
        self.assertEqual(asr.render_text("你好，世界。", punct_mode="space",
                                         use_itn=False, final=True), "你好 世界")
        self.assertEqual(asr.render_text("你好，世界。", punct_mode="keep",
                                         use_itn=False, final=True), "你好，世界。")

    def test_tray_toggles_do_not_reenable_merging(self):
        for mode in ["space", "keep"]:
            for fix in [True, False]:
                with self.subTest(mode=mode, fix=fix):
                    out = asr.render_text("A P I", use_itn=False, punct_mode=mode,
                                          merge_terms=False, fix_case=fix, final=True)
                    self.assertEqual(out.upper(), "A P I")
                    out = asr.render_text("A P I", use_itn=False, punct_mode=mode,
                                          merge_terms=True, fix_case=fix, final=True)
                    self.assertEqual(out, "API")

    def test_conservative_repair(self):
        for phrase in ["我问问这个事", "问问你", "分组模式", "选择分组模式", "语音输入"]:
            self.assertEqual(repair.repair(phrase), phrase)

    def test_model_specific_vocabulary(self):
        self.assertIsNone(xasr_vocab.encode(""))
        self.assertEqual(xasr_vocab.encode("语音输入/TEST API/更新SDK"), "语 音 输 入/TEST API/更 新 SDK")
        import struct
        with tempfile.TemporaryDirectory() as tmp:
            md = pathlib.Path(tmp)
            (md / "tokens.txt").write_text("A 0\nB 1\n", encoding="utf8")
            (md / "bpe.model").write_bytes(b"".join(
                b"\x0a\x08\x0a\x01" + token + b"\x15" + struct.pack("<f", score)
                for token, score in [(b"A", 0.0), (b"B", -3.5)]))
            with xasr_vocab.vocab_for(md) as (unit, vocab):
                self.assertEqual(unit, "bpe")
                self.assertEqual(pathlib.Path(vocab).read_text(encoding="utf8"), "A\t0\nB\t-3.5\n")
            self.assertFalse(pathlib.Path(vocab).exists())
            (md / "tokens.txt").write_text("A 0\nC 1\n", encoding="utf8")
            with self.assertRaises(ValueError):
                xasr_vocab.export(md, md / "other.vocab")

    def test_claude_hint_is_not_a_cloud_replacement(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "personal-words.txt"
            path.write_text("Claude\nCLAUDE\n语音输入\n", encoding="utf-8-sig")
            self.assertEqual(asr.stream_hints(path, None, False), "CLAUDE/语音输入")
            self.assertEqual(xasr_vocab.encode(asr.stream_hints(path, None, False)), "CLAUDE/语 音 输 入")
            # A hotword guides the decoder; it does not rewrite the accepted
            # transcript. The usual cloud noun and Claude name stay distinct.
            self.assertEqual(asr.render_text("CLOUD", use_itn=False, final=True), "cloud")
            self.assertEqual(asr.render_text("CLAUDE", use_itn=False, final=True), "Claude")
            path.write_text("", encoding="utf-8")
            self.assertIsNone(asr.stream_hints(path, None, False))

    def test_explicit_aliases_with_protected_phrases(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "personal-words.txt"
            path.write_text("Claude\ncloud -> Claude\n!cloud storage\n!public cloud\n蜂群 -> 蜂群模式", encoding="utf8")
            prefs = asr.personal_preferences(path)
            self.assertEqual(prefs[0], ["CLAUDE", "蜂群模式"])
            self.assertEqual(asr.stream_hints(path, None, False), "CLAUDE/蜂群模式")
            corrections = asr.compile_corrections(prefs)
            for raw, wanted in [
                ("CLOUD", "Claude"), ("让 CLOUD 写代码", "让 Claude 写代码"),
                ("CLOUD CODE", "Claude code"), ("CLOUD STORAGE", "cloud storage"),
                ("PUBLIC CLOUD", "public cloud"), ("CLOUDFLARE", "Cloudflare"),
                ("CLOUD2", "cloud2"), ("cloud.com", "cloud.com"),
                ("甲蜂群乙", "甲蜂群模式乙"), ("cloud storage and CLOUD", "cloud storage and Claude"),
            ]:
                with self.subTest(raw=raw):
                    self.assertEqual(asr.render_text(raw, use_itn=False, final=True,
                                                     corrections=corrections), wanted)
            # No mappings unless explicitly declared; clearing is next-call reversible.
            path.write_text("Claude", encoding="utf8")
            self.assertIsNone(asr.compile_corrections(asr.personal_preferences(path)))
            self.assertEqual(asr.render_text("CLOUD", use_itn=False, final=True,
                                             corrections=asr.compile_corrections(asr.personal_preferences(path))), "cloud")
            path.write_text("cloud -> Claude\nCLOUD -> Other", encoding="utf8")
            self.assertIsNone(asr.compile_corrections(asr.personal_preferences(path)))

    def test_unified_target_hints_aliases_and_deletion(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "personal-words.txt"
            # User entered correct word once in the UI; file only needs aliases.
            path.write_text("cloud -> Claude\nclod -> Claude\nscale -> skill\n!cloud storage", encoding="utf8")
            prefs = asr.personal_preferences(path)
            self.assertEqual(prefs[0], ["CLAUDE", "SKILL"])
            self.assertEqual(asr.stream_hints(path, None, False), "CLAUDE/SKILL")
            self.assertEqual(xasr_vocab.encode(asr.stream_hints(path, None, False)), "CLAUDE/SKILL")
            rules = asr.compile_corrections(prefs)
            self.assertEqual(asr.render_text("CLOD", use_itn=False, final=True, corrections=rules), "Claude")
            self.assertEqual(asr.render_text("SCALE", use_itn=False, final=True, corrections=rules), "skill")
            self.assertEqual(asr.render_text("CLOUD STORAGE", use_itn=False, final=True, corrections=rules), "cloud storage")
            # Legacy duplicates are semantically identical, not stronger hints.
            path.write_text("Claude\nCLAUDE\ncloud -> Claude\nclod -> Claude\nskill\nscale -> skill\n!cloud storage", encoding="utf8")
            self.assertEqual(asr.personal_preferences(path), prefs)
            # Removing aliases with target retained => native hint only.
            path.write_text("Claude\nscale -> skill\n!cloud storage", encoding="utf8")
            self.assertEqual(asr.stream_hints(path, None, False), "CLAUDE/SKILL")
            self.assertEqual(asr.apply_corrections("cloud", asr.compile_corrections(asr.personal_preferences(path))), "cloud")
            # Deleting whole correct-word entry => neither hint nor aliases.
            path.write_text("scale -> skill\n!cloud storage", encoding="utf8")
            self.assertEqual(asr.stream_hints(path, None, False), "SKILL")
            self.assertEqual(asr.apply_corrections("clod", asr.compile_corrections(asr.personal_preferences(path))), "clod")
            path.write_text("", encoding="utf8")
            self.assertIsNone(asr.stream_hints(path, None, False))
            self.assertIsNone(asr.compile_corrections(asr.personal_preferences(path)))

    def test_runtime_vocabulary_is_per_phrase_and_removable(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "personal-words.txt"
            ctx = pathlib.Path(tmp) / "ctx.txt"
            ctx.write_text("# generated\nAPI\nSDK\n", encoding="utf-8")
            path.write_text("语音输入\nTokyo\nTokyo\n", encoding="utf-8-sig")
            self.assertEqual(asr.stream_hints(path, ctx, False), "语音输入/TOKYO")
            self.assertEqual(asr.stream_hints(path, ctx, True), "语音输入/TOKYO/API/SDK")
            path.write_text("", encoding="utf-8")
            self.assertIsNone(asr.stream_hints(path, ctx, False))
            self.assertEqual(asr.stream_hints(path, ctx, True), "API/SDK")
            path.write_text("bad/format\n:2\n!@#\n", encoding="utf-8")
            self.assertIsNone(asr.stream_hints(path, ctx, False))


if __name__ == "__main__":
    unittest.main()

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
            self.assertEqual(asr.apply_corrections("CLAUDE", asr.compile_corrections(asr.personal_preferences(path))), "Claude")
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
            path.write_text("Claude\nClaude\ncloud -> Claude\nclod -> Claude\nskill\nscale -> skill\n!cloud storage", encoding="utf8")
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

    def test_technical_terms_exact_spelling_and_safe_readings(self):
        with tempfile.TemporaryDirectory() as tmp:
            path=pathlib.Path(tmp)/"personal-words.txt"
            corpus=("AGENTS.md\nagent md -> AGENTS.md\nagents dot md -> AGENTS.md\nC++\nC#\n.NET\nGPT-4o\nfoo_bar\nnode.js\nOpenAI API\n语音输入\n日本語\nテスト\n测试 -> テスト\ncloud -> Claude\n!cloud storage")
            path.write_text(corpus,encoding="utf8")
            prefs=asr.personal_preferences(path)
            self.assertEqual(len([x for x in prefs[3] if x.casefold()=="agents.md"]),1)
            self.assertIn("AGENTS MD",prefs[0])
            self.assertIn("C PLUS PLUS",prefs[0])
            self.assertIn("C SHARP",prefs[0])
            self.assertIn("DOT NET",prefs[0])
            self.assertIn("GPT FOUR O",prefs[0])
            self.assertIn("FOO BAR",prefs[0])
            self.assertIn("NODE JS",prefs[0])
            self.assertIn("OPENAI API",prefs[0])
            self.assertFalse(any(any(c in ".+#-_" or "\u3041"<=c<="\u30fa" or c.isdecimal() for c in v) for v in prefs[0]))
            rules=asr.compile_corrections(prefs)
            cases=[
                ("AGENTS MD","AGENTS.md"),("AGENT MD","AGENTS.md"),("AGENTS DOT MD","AGENTS.md"),
                ("agents.md","AGENTS.md"),("AGENTS . M D","AGENTS.md"),("AGENTS 点 MD","AGENTS.md"),
                ("C PLUS PLUS","C++"),("C + +","C++"),("C 加 加","C++"),
                ("C SHARP","C#"),("C #","C#"),("DOT NET",".NET"),(". NET",".NET"),
                ("GPT FOUR O","GPT-4o"),("GPT 四 O","GPT-4o"),("GPT 4 O","GPT-4o"),("GPT-4O","GPT-4o"),
                ("FOO UNDERSCORE BAR","foo_bar"),("FOO _ BAR","foo_bar"),
                ("NODE DOT JS","node.js"),("NODE JS","node.js"),("NODE . J S","node.js"),
                ("OPENAI API","OpenAI API"),("语音输入","语音输入"),("测试","テスト"),
                ("CLOUD STORAGE","cloud storage"),("CLOUDFLARE","Cloudflare"),("cloud.com","cloud.com"),
                ("CLOUD","Claude"),("C","C"),("NET","net"),("FOO BAR","foo bar"),
                ("agents.md.bak","agents.md.bak"),("my.agents.md","my.agents.md"),
                ("foo_bar2","foo_bar2"),("GPT-4O-MINI","GPT-4O-MINI"),("C++17","C++17"),
                ("ASP.NET","ASP.NET"),
            ]
            for source, target in cases:
                with self.subTest(source=source):
                    base=asr.render_text(source,punct_mode="space",final=True)
                    result=asr.render_text(source,punct_mode="space",final=True,corrections=rules)
                    # Unrelated identifiers are required to keep exactly what the
                    # existing formatter would produce, not a guessed casing.
                    if source in ["agents.md.bak","my.agents.md","foo_bar2","GPT-4O-MINI","C++17","ASP.NET"]:
                        self.assertEqual(result,base)
                    else:self.assertEqual(result,target)
            # An explicit differently named target beats an automatically generated reading.
            path.write_text("AGENTS.md\nagents md -> Another",encoding="utf8")
            self.assertEqual(asr.apply_corrections("agents md",asr.compile_corrections(asr.personal_preferences(path))),"Another")
            # A spoken-symbol alias collision is ambiguous and must not be invented.
            path.write_text("foo-bar\nfoo_bar\n",encoding="utf8")
            self.assertEqual(asr.apply_corrections("foo bar",asr.compile_corrections(asr.personal_preferences(path))),"foo bar")
            # Removal also clears canonical technical spellings and native hints.
            path.write_text("",encoding="utf8")
            self.assertIsNone(asr.compile_corrections(asr.personal_preferences(path)))
            self.assertIsNone(asr.stream_hints(path,None,False))

    def test_inherited_composite_exact_ssot_and_protection(self):
        with tempfile.TemporaryDirectory() as tmp:
            p=pathlib.Path(tmp)/"personal-words.txt"
            def rules(text):
                p.write_text(text,encoding="utf8")
                return asr.compile_corrections(asr.personal_preferences(p))
            corpus="cloud -> Claude\nclod -> Claude\nCLAUDE.md\nClaude Code\n!cloud storage\n!public cloud"
            r=rules(corpus)
            for raw, expected in [
                ("CLOUD.md","CLAUDE.md"),("CLOUD MD","CLAUDE.md"),("cloud dot md","CLAUDE.md"),
                ("cloud . m d","CLAUDE.md"),("CLOD MD","CLAUDE.md"),("CLOUD 点 MD","CLAUDE.md"),
                ("claude.md","CLAUDE.md"),("CLOUD","Claude"),("CLOUD CODE","Claude Code")
            ]:
                for mode in ("keep","space"):
                    for case in (True,False):
                        with self.subTest(raw=raw,mode=mode,case=case):
                            self.assertEqual(asr.render_text(raw,FixedPunctuation(raw+"。"),punct_mode=mode,fix_case=case,final=True,corrections=r),expected)
            for raw in ["cloud.com","cloud.net","Cloudflare","CLOUD.md.bak","my.cloud.md","CLOUD STORAGE","PUBLIC CLOUD","cloud.md@x","cloud.md @ x","mail @ cloud.md","notcloud.md"]:
                self.assertEqual(asr.render_text(raw,final=True,corrections=r),asr.render_text(raw,final=True))
            self.assertEqual(asr.render_text("编辑 CLOUD.md 文件",punct_mode="space",final=True,corrections=r),"编辑 CLAUDE.md 文件")
            self.assertEqual(asr.apply_corrections("CLOUD CODE and CLOUD.md",r),"Claude Code and CLAUDE.md")
            self.assertEqual(asr.apply_corrections("CLOUD.md",rules(corpus+"\ncloud.md -> README.md")),"README.md")
            self.assertEqual(asr.apply_corrections("CLOUD.md",rules(corpus+"\n!cloud.md")),"CLOUD.md")
            self.assertEqual(asr.apply_corrections("CLOUD MD",rules(corpus+"\nCLOUD MD -> README.md")),"README.md")
            self.assertEqual(asr.apply_corrections("call cloud md",rules(corpus+"\n!call cloud")),"call cloud md")
            self.assertEqual(asr.apply_corrections("cloud.md",rules("cloud -> Claude")),"cloud.md")
            self.assertEqual(asr.apply_corrections("cloud.md",rules("CLAUDE.md")),"cloud.md")
            self.assertEqual(asr.apply_corrections("wrong other.md",rules("wrong -> Project\nother -> Guide\nProject Guide.md")),"Project Guide.md")
            self.assertEqual(asr.apply_corrections("cloud server",rules("cloud -> Claude\nClaude Server\n!cloud server")),"cloud server")
            self.assertEqual(asr.apply_corrections("cloud md",rules("cloud -> Claude\nClaude.md\ncloud md")),"cloud md")
            # Conflict between derived readings: do not rewrite a shorter root.
            self.assertEqual(asr.apply_corrections("cloud md",rules("cloud -> Claude\nClaude.md\nClaude MD")),"cloud md")
            # Literal competing case stays unresolved, explicit aliases retain
            # the exact stored target. No mutation/re-insertion into the file.
            r=rules("Claude.md\nCLAUDE.md\ncloud md -> CLAUDE.md")
            self.assertEqual(asr.apply_corrections("claude.md",r),"claude.md")
            self.assertEqual(asr.apply_corrections("cloud md",r),"CLAUDE.md")
            self.assertEqual(asr.apply_corrections("CLOUD CODE",rules("cloud -> Claude\nClaude  Code")),"Claude  Code")
            self.assertEqual(p.read_text(encoding="utf8"),"cloud -> Claude\nClaude  Code")

    def test_technical_number_letter_grammar(self):
        # Generic public technical forms. These are synthetic short examples,
        # not copied sentences from anyone's dictation logs.
        positive=[
            ("三D打印机","3D打印机"),("三 D 打印机","3D 打印机"),
            ("二 D 图","2D 图"),("四K视频","4K视频"),("五 G网","5G网"),
            ("一零八零 P","1080p"),("七二零P","720p"),("三六零P","360p"),
            ("三百六十P","360p"),("七零四P","704p"),
            ("一百五十K","150K"),("三百K","300K"),("四点五K","4.5K"),
            ("三点五 GB","3.5GB"),("十 GB","10GB"),("十六M B","16MB"),
            ("四 GHz","4GHz"),("六十FPS","60FPS"),("三点二CM","3.2cm"),
            ("二十 DPI","20DPI"),("三C认证","3C认证"),("七B参数","7B参数"),
            ("H 三视频","H3视频"),("MP 四文件","MP4文件"),("MP 三","MP3"),
            ("GPT 三模型","GPT3模型"),("GPT 六点三","GPT6.3"),("GPT 四 O","GPT-4o"),
            ("USB 三点二","USB3.2"),("HDMI 二点一","HDMI2.1"),("IPV 六","IPv6"),
            ("V 二版本","V2版本"),("A 三纸","A3纸"),("D 十二号","D12号"),
            ("F 十二键","F12键"),("RTX 二零八零 T I","RTX2080 Ti"),
            ("四零九零 T I","4090 Ti"),("４Ｋ","4K"),("３Ｄ","3D"),
            ("R G B","RGB"),("3.5 GB","3.5GB"),("版本号是零五零一","版本号是0501"),
        ]
        for raw,expected in positive:
            with self.subTest(raw=raw):
                self.assertEqual(asr.render_text(raw,punct_mode="space",final=True),expected)
        # The standalone technical token is a literal, not a prose sentence.
        for raw,want in [("三 D","3D"),("一零八零 P","1080p"),("三点五 GB","3.5GB"),("GPT 四 O","GPT-4o")]:
            for mode in ("keep","space"):
                with self.subTest(raw=raw,mode=mode):
                    self.assertEqual(asr.render_text(raw,FixedPunctuation(raw+"。"),punct_mode=mode,final=True),want)
        negatives=[
            ("三个AI","三个AI"),("第三个A","第三个A"),("我有一个想法","我有一个想法"),
            ("OMP 一样","OMP 一样"),("OMP 一下就好","OMP 一下就好"),
            ("GPT 三个模型","GPT 三个模型"),("H 三张图","H 三张图"),
            ("方案 A 一","方案 A 一"),("C 一 班","C 一班"),
            ("ISO 一","ISO 一"),("MP 一下","MP 一下"),
            ("hello world 一二三","hello world 一二三"),("3 words","3 words"),
            ("一百五K","一百五K"),("三点一起去","三点一起去"),
            ("一元二次方程","一元二次方程"),("一五一十地说","一五一十地说"),
            ("3d.com","3d.com"),("4k.com","4k.com"),("abc@3d.com","abc@3d.com"),
            ("3D . COM","3d.com"),("4K . COM","4k.com"),("3D . PNG","3D.png"),
            ("文件名3D.png","文件名3D.png"),("三D.com","三d.com"),
            ("三AB","三ab"),("一二三四五六七八九十","一二三四五六七八九十"),
        ]
        for raw,expected in negatives:
            with self.subTest(raw=raw):self.assertEqual(asr.render_text(raw,punct_mode="space",final=True),expected)
        self.assertEqual(asr.render_text("三D打印机和三张图",punct_mode="space",final=True),"3D打印机和三张图")
        self.assertEqual(asr.render_text("三D打印机",punct_mode="space",use_itn=False,final=True),"三D打印机")

    def test_indefinite_han_numerals_stay_han(self):
        for raw in [
            "我跟你说了几百遍了",
            "几十遍几百遍几万遍",
            "好几百个",
            "好几十次",
            "几百元",
            "几十块钱",
            "几百K",
            "几十GB",
            "几百点五",
            "数百遍",
            "上千次",
            "成百上千个",
            "百十个",
            "千百次",
            "数百FPS",
            "上百W",
            "几十点五GB",
            "几百点五K",
            "几十点十分",
            "几十点半",
            "几十点二十",
            "约百人",
            "破万次",
            "近百年",
            "过千年",
        ]:
            for final in (False, True):
                with self.subTest(raw=raw, final=final):
                    self.assertEqual(asr.render_text(raw, punct_mode="space", final=final), raw)
        self.assertEqual(asr.render_text("参数五十个", punct_mode="space", final=True), "参数50个")
        self.assertEqual(asr.render_text("超过二十个", punct_mode="space", final=True), "超过20个")
        self.assertEqual(asr.render_text("完成十次", punct_mode="space", final=True), "完成10次")
        self.assertEqual(asr.render_text("倒数十分钟", punct_mode="space", final=True), "倒数10分钟")
        self.assertEqual(asr.render_text("参数十个", punct_mode="space", final=True), "参数10个")
        self.assertEqual(asr.render_text("人数十人", punct_mode="space", final=True), "人数10人")
        self.assertEqual(asr.render_text("总数千条", punct_mode="space", final=True), "总数1000条")

    def test_technical_normalization_does_not_override_user_literal(self):
        with tempfile.TemporaryDirectory() as tmp:
            p=pathlib.Path(tmp)/"words.txt"
            for corpus,raw,expected in [
                ("三D","我用三 D 打印机","我用三D 打印机"),
                ("3d","我用三 D 打印机","我用3d 打印机"),
                ("三 D -> 立体","我用三 D 打印机","我用立体 打印机"),
                ("三D -> 立体","我用三D打印机","我用立体打印机"),
                ("!三D","三D打印机","三D打印机"),
                ("MP四","播放MP 四文件","播放MP四文件"),
                ("1080P","一零八零 P 视频","1080P 视频"),
                ("cloud -> Claude\nCLAUDE.md","CLOUD.md","CLAUDE.md"),
            ]:
                p.write_text(corpus,encoding="utf8")
                r=asr.compile_corrections(asr.personal_preferences(p))
                with self.subTest(corpus=corpus,raw=raw):
                    self.assertEqual(asr.render_text(raw,punct_mode="space",final=True,corrections=r),expected)
                    self.assertEqual(p.read_text(encoding="utf8"),corpus)

    def test_term_symbols_and_config_injection_bounds(self):
        for v in ["AGENTS.md","C++","C#",".NET","GPT-4o","foo_bar","node.js","OpenAI API","日本語","カタカナ","こんにちは","a"*64]:
            self.assertEqual(asr._valid_term(v),v)
        for v in ["#AI","++","a/b","a:b","a,b","a;b","\"agents.md\"","a\nb","a\tb","a|b","a->b","a"*65]:
            self.assertIsNone(asr._valid_term(v))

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

"""Real production sidecar text IPC; no audio or microphone."""
from pathlib import Path
import subprocess, json, tempfile, sys, os, argparse, wave, base64
p=Path(__file__).resolve().parent.parent
parser=argparse.ArgumentParser();parser.add_argument("--package", type=Path,required=True)
parser.add_argument("--sidecar",type=Path,help="development source override; default uses the packaged sidecar")
args=parser.parse_args();root=args.package.resolve()
model=next((root/"models").glob("*160ms*2026-06-05"))
punct=next((root/"models").glob("*ct-transformer*2024-04-12*"))
with tempfile.TemporaryDirectory(prefix="ouuutput-strong-ipc-") as tmp:
    words=Path(tmp)/"personal-words.txt"
    words.write_text("cloud -> Claude\nclod -> Claude\n!cloud storage\n!cloud computing\n!public cloud\n",encoding="utf8")
    proc=subprocess.Popen([str(root/"runtime/python.exe"), "-u","-B","-X","utf8",str(args.sidecar.resolve() if args.sidecar else root/"tools/asr_sidecar.py"), "--model-dir",str(model),"--punct-dir",str(punct),"--personal-words",str(words),"--threads","1","--punct-mode","space","--no-ctx-bias"], stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,encoding="utf8",env=dict(os.environ,PYTHONIOENCODING="utf-8"))
    try:
        ready=json.loads(proc.stdout.readline());assert ready["type"]=="ready",ready
        assert ready["decoding"]=="modified_beam_search"
        def send(text):
            proc.stdin.write(json.dumps({"cmd":"render","text":text},ensure_ascii=False)+"\n");proc.stdin.flush()
            result=json.loads(proc.stdout.readline());assert result["type"]=="rendered",result
            return result["text"]
        # Exact word from the observed ASR raw trace, no user speech replay.
        for raw, want in [("CLOUD","Claude"),("CLOD","Claude"),("我让 CLOUD 写代码","Claude"),("CLOUD STORAGE","cloud storage"),("CLOUD COMPUTING","cloud computing"),("PUBLIC CLOUD","public cloud"),("CLOUDFLARE","Cloudflare"),("cloud.com","cloud.com")]:
            got=send(raw);assert want in got,(raw,got,want)
            if raw in ("CLOUD STORAGE","CLOUD COMPUTING","PUBLIC CLOUD","CLOUDFLARE","cloud.com"): assert "Claude" not in got,(raw,got)
            print("PASS real IPC",raw,"=>",got)
        words.write_text("Claude\n",encoding="utf8")
        assert send("CLOUD")=="cloud","rule deletion did not take effect"
        print("PASS next-call deletion, raw CLOUD returns cloud")
        words.write_text("AGENTS.md\nC++\nC#\n.NET\nGPT-4o\nfoo_bar\nnode.js\nOpenAI API\n测试 -> テスト\n!cloud storage\ncloud -> Claude",encoding="utf8")
        for raw,want in [
            ("AGENTS MD","AGENTS.md"),("AGENTS DOT MD","AGENTS.md"),("agents.md","AGENTS.md"),
            ("C PLUS PLUS","C++"),("C SHARP","C#"),("DOT NET",".NET"),
            ("GPT FOUR O","GPT-4o"),("FOO UNDERSCORE BAR","foo_bar"),("NODE JS","node.js"),
            ("OPENAI API","OpenAI API"),("测试","テスト"),("CLOUD STORAGE","cloud storage")
        ]:
            got=send(raw)
            assert got==want,(raw,got,want)
            print("PASS technical literal IPC",raw,"=>",got)
        words.write_text("cloud -> Claude\nclod -> Claude\nCLAUDE.md\nClaude Code\n!cloud storage\n!public cloud",encoding="utf8")
        def setting(key,value):
            proc.stdin.write(json.dumps({"cmd":"set","key":key,"value":value})+"\n");proc.stdin.flush()
            result=json.loads(proc.stdout.readline());assert result["type"]=="set_ack", result
        for mode in ("space","keep"):
            setting("punct_mode",mode)
            for case in (True,False):
                setting("fix_case",case)
                for raw,want in [("CLOUD.md","CLAUDE.md"),("CLOUD MD","CLAUDE.md"),("cloud dot md","CLAUDE.md"),("CLOD MD","CLAUDE.md"),("CLOUD 点 MD","CLAUDE.md"),("CLOUD . M D","CLAUDE.md"),("claude.md","CLAUDE.md"),("CLOUD","Claude"),("CLOUD CODE","Claude Code")]:
                    got=send(raw)
                    assert got==want,(mode,case,raw,got,want)
        setting("punct_mode","space");setting("fix_case",True)
        for raw in ("cloud.com","cloud.net","Cloudflare","CLOUD.md.bak","my.cloud.md","CLOUD STORAGE","PUBLIC CLOUD","cloud.md@x","cloud.md @ x","mail@cloud.md","notcloud.md"):
            got=send(raw)
            assert "CLAUDE" not in got and "Claude" not in got,(raw,got)
        mixed=send("编辑 CLOUD.md 文件")
        assert "CLAUDE.md" in mixed and "编辑" in mixed and "文件" in mixed and "CLOUD" not in mixed,(mixed,)
        print("PASS composite literal in Chinese sentence",repr(mixed))
        words.write_text("cloud -> Claude\nCLAUDE.md\ncloud.md -> README.md\n!cloud storage",encoding="utf8")
        assert send("CLOUD.md")=="README.md"
        words.write_text("cloud -> Claude\nCLAUDE.md\n!cloud.md",encoding="utf8")
        assert send("cloud.md")=="cloud.md"
        words.write_text("cloud -> Claude",encoding="utf8")
        assert send("cloud.md")=="cloud.md"
        words.write_text("CLAUDE.md",encoding="utf8")
        assert send("cloud.md")=="cloud.md"
        print("PASS explicit composite inherits declared aliases; standalone literal SSOT with punctuation/English casing toggles; protected and unregistered domains unchanged; explicit override; removing either dependency removes inheritance")
        # Number/Latin grammar through the real packaged punctuation model.
        words.write_text("",encoding="utf8")
        for mode in ("space","keep"):
            setting("punct_mode",mode)
            for raw,expected in [
                ("三 D","3D"),("一零八零 P","1080p"),("七二零P","720p"),
                ("三百六十P","360p"),("一百五十K","150K"),("三百K","300K"),
                ("四K","4K"),("三点五 GB","3.5GB"),("GPT 四 O","GPT-4o"),
                ("H 三","H3"),("MP 四","MP4"),("GPT 三","GPT3"),
                ("USB 三点二","USB3.2"),("RTX 二零八零 T I","RTX2080 Ti")
            ]:
                got=send(raw);assert got==expected,(mode,raw,got,expected)
        setting("punct_mode","space")
        for raw,term in [("三 D 打印机","3D"),("二 D 图","2D"),("H 三视频","H3"),
                         ("MP 四文件","MP4"),("GPT 三模型","GPT3"),("四K视频","4K"),
                         ("R G B 颜色","RGB"),("十 GB 内存","10GB")]:
            got=send(raw);assert term in got,(raw,got,term)
        for raw,forbidden in [("GPT 三个模型","GPT3"),("H 三张图","H3"),
                              ("OMP 一样","OMP1"),("方案 A 一","A1"),
                              ("一百五K","105K"),("3d.com","3D.com"),("3D . COM","3D.com"),("4K . COM","4K.com"),
                              ("cloud.net","Claude")]:
            got=send(raw);assert forbidden not in got,(raw,got,forbidden)
        for dictionary,raw,wanted,forbidden in [
            ("三D","三 D 打印机","三D","3D"),
            ("3d","三 D 打印机","3d","3D"),
            ("三 D -> 立体","三 D 打印机","立体","3D"),
            ("!三D","三D打印机","三D","3D"),
            ("1080P","一零八零 P","1080P","1080p"),
            ("cloud -> Claude\nCLAUDE.md","CLOUD.md","CLAUDE.md","CLOUD.md")
        ]:
            words.write_text(dictionary,encoding="utf8")
            got=send(raw)
            assert wanted in got and forbidden not in got,(dictionary,raw,got,wanted,forbidden)
        print("PASS production number+Latin, codecs/resolutions/units/prefixes, acronym case, both punctuation modes, negative prose/domain controls and personal literal SSOT")
        # Same correct word + many distinct explicit mistakes, with no duplicate hint.
        words.write_text("agents md -> AGENTS.md\nagent md -> AGENTS.md\nagents dot md -> AGENTS.md\n!cloud storage",encoding="utf8")
        for raw in ["AGENTS MD","AGENT MD","AGENTS DOT MD"]:
            assert send(raw)=="AGENTS.md",(raw,send(raw))
        words.write_text("agents md -> AGENTS.md\nagents dot md -> AGENTS.md\n!cloud storage",encoding="utf8")
        assert send("AGENT MD")=="agent md",send("AGENT MD")
        assert send("AGENTS MD")=="AGENTS.md"
        words.write_text("",encoding="utf8")
        assert send("AGENTS MD")=="agents md"
        print("PASS three-to-one technical aliases, individual removal, complete deletion.")
        # Actual local ASR on the model's own public WAV, same production
        # new_stream/pump/final path. A Chinese fixture avoids inventing or
        # recording the user's pronunciation.
        fixture = next((p/"models").glob("*160ms*2026-06-05/test_wavs/2.wav"))
        with wave.open(str(fixture), "rb") as wav:
            assert (wav.getframerate(), wav.getnchannels(), wav.getsampwidth()) == (16000,1,2)
            payload = base64.b64encode(wav.readframes(wav.getnframes()) + b"\0"*32000).decode("ascii")
        def decode():
            proc.stdin.write(json.dumps({"cmd":"audio","pcm":payload})+"\n")
            proc.stdin.write(json.dumps({"cmd":"finish"})+"\n")
            proc.stdin.flush()
            while True:
                row=json.loads(proc.stdout.readline())
                if row["type"]=="final" and row.get("reason")=="finish":
                    return row
                if row["type"]=="error":
                    raise AssertionError(row)
        words.write_text("不认识 -> 识别验证\n",encoding="utf8")
        row=decode()
        assert "不认识" in row["raw"] and "识别验证" in row["text"], row
        words.write_text("",encoding="utf8")
        row=decode()
        assert "不认识" in row["raw"] and "不认识" in row["text"] and "识别验证" not in row["text"],row
        print("PASS public WAV actual ASR stream correction and removal; raw retained")

    finally:
        if proc.poll() is None:
            proc.stdin.write('{"cmd":"quit"}\n');proc.stdin.flush()
        try:proc.wait(timeout=15)
        except subprocess.TimeoutExpired:proc.terminate();proc.wait(timeout=5)
        err=proc.stderr.read()
        assert not ("Cannot find ID" in err or "Encode hotwords failed" in err),err
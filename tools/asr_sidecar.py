# -*- coding: utf-8 -*-
"""ouuutput ASR sidecar —— 流式识别 + 标点 + ITN。全本地，零网络。

协议（stdin/stdout 各一行一个 JSON）：
  in : {"cmd":"audio","pcm":"<base64 i16le mono 16k>"}
       {"cmd":"render","text":"..."}   只跑「ITN + 标点」，不碰 ASR（自检用）
       {"cmd":"finish"}                结束当前话音，出 final
       {"cmd":"reset"}                 丢弃当前会话
       {"cmd":"quit"}
  out: {"type":"ready","model":...,"decoding":...,"punct":bool,"itn":bool,"hotwords":int,
        "twopass":bool,"errors":int}
       {"type":"partial","text":渲染结果,"raw":ASR原文,"ms":渲染耗时,"errors":int}
       {"type":"final","text":渲染结果,"raw":ASR原文,"reason":"endpoint"|"finish","tail_chunks":int}
                                     tail_chunks = 定稿时补解了多少帧(收尾不再限 4 帧/轮)
                                     finish 还会带 "twopass"(本句是否真用了二遍)与 "twopass_ms"
       {"type":"rendered","text":...}
       {"type":"dbg","n":int,"still_ready":bool}   仅在 OUUUTPUT_PUMP_DEBUG=1 时发(探针用)
       {"type":"error","msg":...,"n":int}          n = 本进程累计错误条数(同类错误 1s 只发一条)

为什么标点内联、不再拆一个进程:CT-Transformer int8 在 ~20 字上 p50 只有 5ms、
80 字 ~21ms,而一帧音频是 32ms,占用可以忽略。

用法: python asr_sidecar.py --model-dir <dir> [--punct-dir <dir>] [--hotwords f.txt]
                            [--threads N] [--beam] [--no-itn] [--throttle-ms N]
                            [--twopass --twopass-model-dir <dir>]
"""
import sys, os, glob, json, base64, argparse, time, traceback, unicodedata, re, threading
from functools import lru_cache

sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)

try:
    import numpy as np
except ImportError:
    np = None

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import auto_learn
import itn as itn_mod
import pinyin_fuzzy
import polish as polish_mod
import repair as repair_mod
import semantic_rewrite
import textfix as textfix_mod
import xasr_vocab

RATE = 16000


def pick(md, kind):
    for pat in (f"{kind}*.int8.onnx", f"{kind}*.onnx"):
        g = sorted(glob.glob(os.path.join(md, pat)))
        if g:
            return g[0]
    raise SystemExit(f"model dir 里找不到 {kind}*.onnx: {md}")


# Optional V2 envelopes. Legacy CLI, offline replay and HTTP clients keep the old schema.
class TurnSequence:
    def __init__(self):
        self.reset(None)

    def reset(self, turn):
        self.turn = turn
        self.seq = self.segment = 0

    def wrap(self, obj):
        if self.turn is None or obj.get("type") not in ("partial", "final", "error"):
            return obj
        self.seq += 1
        obj = dict(obj, turn=self.turn, segment=self.segment, seq=self.seq)
        if obj["type"] == "final" and obj.get("reason") == "endpoint":
            self.segment += 1
        return obj


_sequence = TurnSequence()
_emit_lock = threading.Lock()


def emit(obj):
    with _emit_lock:
        obj = _sequence.wrap(obj)
        sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
        sys.stdout.flush()


def _emit_locked(obj):
    obj = _sequence.wrap(obj)
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def _make_learner(a):
    path = (getattr(a, "auto_learned_path", "") or "").strip()
    if not path:
        pw = (getattr(a, "personal_words", "") or "").strip()
        if pw:
            path = os.path.join(os.path.dirname(os.path.abspath(pw)), auto_learn.FILE_NAME)
        else:
            root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
            path = os.path.join(root, auto_learn.FILE_NAME)
    return auto_learn.AutoLearner(path, note_fn=note)


def _make_rewriter(a, on_update, on_learned=None, on_post_rewrite=None):
    return semantic_rewrite.SemanticRewriter(
        mode=getattr(a, "rewrite_mode", "off"),
        local_model=getattr(a, "rewrite_local_model", "") or "",
        local_server=getattr(a, "rewrite_local_server", "") or "",
        local_threads=getattr(a, "rewrite_local_threads", 4) or 4,
        cloud_url=getattr(a, "rewrite_cloud_url", "") or "",
        cloud_model=getattr(a, "rewrite_cloud_model", "") or "",
        cloud_key_env=getattr(a, "rewrite_cloud_key_env", "OUUUTPUT_REWRITE_API_KEY") or "OUUUTPUT_REWRITE_API_KEY",
        cloud_key_cmd=(
            getattr(a, "rewrite_cloud_key_cmd", "")
            or os.environ.get("OUUUTPUT_REWRITE_KEY_CMD", "")
        ),
        note_fn=note,
        on_update=on_update,
        on_learned=on_learned,
        post_rewrite=getattr(a, "post_rewrite", "off") or "off",
        on_post_rewrite=on_post_rewrite,
    )


def note(msg):
    """stderr 上的一行说明。写不进去(控制台已 detach / 句柄失效)**绝不能**影响
    识别 —— 上屏永远比日志重要,所以这里吞掉一切异常。"""
    try:
        print(msg, file=sys.stderr, flush=True)
    except Exception:
        pass


# ------------------------------------------------------------------ 兜底报错
# 每条命令的兜底异常 → error JSON。**必须限流**:Rust 收到 error 就 cancel_buffer()
# 取消整段组合;若某类异常每帧必现(比如句柄坏了),原来的行为就是「输入法完全不能用,
# 而且只有隐藏的 stderr 里有日志」。现在同类错误 1s 只报一条,并把累计条数带在
# ready/partial 上 —— 用户至少能看出「它一直在报同一个错」。
_err = {"sig": None, "at": 0.0, "count": 0}


def err_signature(exc):
    """同类错误的指纹:异常类型 + 最内层抛出位置(文件名:行号)。"""
    tb = exc.__traceback__
    where = ""
    while tb is not None:
        where = f"{os.path.basename(tb.tb_frame.f_code.co_filename)}:{tb.tb_lineno}"
        tb = tb.tb_next
    return f"{type(exc).__name__}@{where}"


def report_error(exc=None, sig=None, msg=None):
    """报一条 error 并计数(限流:同一类错误 1s 最多一条)。

    `exc` 走异常路径时必须在 except 块里调用(traceback.format_exc 要读当前异常);
    协议层的错误(bad json / unknown cmd)直接给 sig + msg。
    """
    _err["count"] += 1
    if sig is None:
        sig = err_signature(exc)
    now = time.monotonic()
    if sig == _err["sig"] and (now - _err["at"]) < 1.0:
        return                      # 同类错误 1s 内只报一条,别把 Rust 侧的整句刷掉
    _err["sig"], _err["at"] = sig, now
    if msg is None:
        msg = traceback.format_exc(limit=2)
    if _err["count"] > 1:
        msg += f"(本进程累计第 {_err['count']} 条错误)"
    emit({"type": "error", "msg": msg, "n": _err["count"]})


# ------------------------------------------------------------------ 标点守卫
def content_key(t):
    """正文指纹:去掉空白 / 标点 / 符号,大小写归一。

    用 Unicode 类别判,而不是手写一张标点表 —— 手写的表一定会漏(半角标点、全角
    标点、省略号、波浪号这类符号各算一类),漏一个就会把**正常加了标点的结果**
    误判成「吃掉了正文」,守卫反而把标点丢掉。

    类别 P*(标点)/Z*(分隔)/S*(符号)都不算正文,剩下的(汉字、字母、数字……)
    才是「正文」。标点模型只许动这些,动了就说明它把话吃了。
    """
    out = []
    for c in t:
        if c.isspace():
            continue
        if unicodedata.category(c)[0] in ("P", "Z", "S"):
            continue
        out.append(c)
    return "".join(out).casefold()


def _preserves_source(source, candidate):
    """Allow the model to insert punctuation, not remove or move meaningful
    source symbols. A letters-only fingerprint treats 3.14 and 31.4 alike.
    Ignore layout spaces since the punctuation model usually adds them.
    """
    original = iter(ch for ch in source.casefold() if not ch.isspace())
    expected = next(original, None)
    for ch in candidate.casefold():
        if ch.isspace():
            continue
        if ch == expected:
            expected = next(original, None)
        elif ch not in _TAIL_PUNCT:
            return False
    return expected is None


def punctuate_guarded(punct, t):
    """跑标点模型,但**验一遍正文有没有缺**。返回 (文本, 是否吃掉了正文)。

    为什么要这道闸:sherpa 的 CT-Transformer 会偶发只回**前一小段** ——
    实测 `我理解不了的你怎么报错了我现在就在 OPEN CODE 里面你居然跟我说必须用
    OPEN CODE 才能用免费模型我现`(59 字)只回了 `我理解不了的,你怎么报错了?`
    (14 字),而只差一个字的邻居输入就正常。直接采信等于把用户刚说的话从屏幕上
    删掉(下游上屏器只会按「文本变短了」去退格),而这条路径**一声不响**。
    标点和热词一样只是加分项:宁可这句不带标点,也不能少一个字。
    """
    if punct is None:
        return t, False
    try:
        out = punct.add_punctuation(t)
    except Exception as e:
        note(f"[sidecar] 标点模型报错,本句退回未加标点的文本: {e}")
        return t, False
    if out and content_key(out) == content_key(t) and _preserves_source(t, out):
        return out, False
    return t, True


# 标点模型每一拍都在**不完整的前缀**上重算,末尾那几个字的断句还没定型 ——
# 实测(2026-11-10,用户语料 `logs/corpus`):前缀 `所以他那些奇怪的逗号的`
# 会被加成一个 `、`(在「的」后面),下一帧再补一个字,那一笔就没了。
# 开着「标点转空格」时,这一笔先变成一个**空格**上了屏又被撤销 —— 用户看到的就是
# 「不该插入空格的时候又插进去了」;keep 模式下则是逗号一闪一闪。
# 所以流式(partial)阶段只认**离句尾足够远**的那部分标点,末尾这几字里的新标点先按住,
# 等后面的字补上来再判定。定稿(final)整句一次算准,不受影响。
_UNSETTLED_TAIL_CHARS = 6
# 只处理「标点模型会插的那几个字符」;正文(含 `%`、`+`、小数点等符号)一个字都不动。
_TAIL_PUNCT = frozenset("，。！？、；：,.!?;:…")


def drop_unsettled_tail_punctuation(punctuated, raw,
                                    settle=_UNSETTLED_TAIL_CHARS):
    """partial 阶段:丢掉落在**原文末尾 settle 字以内**的标点。

    为什么是「按原文位置」而不是「按输出位置」:输出里的标点是模型插进来的,
    只有对应回原文才知道它离句尾有多远。

    安全边界(两条,都不能省):
      1. **raw 里本来就有标点就整句不动** —— 那种情况标点是正文的一部分
         (`cd ..` / `3.14` / 域名),按住它等于把用户说的话删掉。
      2. 只删 `_TAIL_PUNCT` 里的字符;正文与空白原样保留。
    """
    if not punctuated:
        return punctuated
    if any(ch in _TAIL_PUNCT for ch in raw):
        return punctuated
    n = len("".join(raw.split()))
    out = []
    seen = 0                      # 已经数过的**正文**字数(= 对应到原文的位置)
    for ch in punctuated:
        if ch.isspace():
            out.append(ch)
            continue
        if ch in _TAIL_PUNCT:
            if seen > n - settle:
                continue          # 落在还没定型的尾巴里:这一帧先不发
            out.append(ch)
            continue
        seen += 1
        out.append(ch)
    return "".join(out)


def _is_bare_number(t):
    """整句就是一个数 —— 纯数字、小数、可带百分号(`12345` / `99.99` / `37.5%`)。

    为什么要认小数:它和纯数字是同一种东西(读价签 / 验证码 / 号码)。标点模型会给
    它补一个句号,而整句没有 CJK 时 `polish` 还会把那个句号排成英文句点 ——
    上屏就成了 `99.99.`,用户要「直接贴进数字框」,多一个句点同样贴不进去。
    IP 那种多段点号(`192.168.1.1`)一并认下:同样是「一个数」,同样不该被加句号。
    """
    body = t[:-1] if t.endswith('%') else t
    if not body or not body.isascii():
        return False
    return all(p.isdigit() for p in body.split('.'))


def finalize_rendered_tail(t, use_itn=True, punct_mode="keep",
                           merge_terms=True, fix_case=True,
                           corrections=None, fuzzy_hotwords=None):
    """5-stage post-punctuation normalization shared by render_text and post_rewrite."""
    t = polish_mod.polish(t, space_mode=punct_mode == "space")
    # 排版整形放最后:标点已经落定,才轮到「标点转空格」和「英文拆字合并」。
    # 反过来做的话,标点模型会看到被抹掉标点的句子,断句会变差。
    if merge_terms or punct_mode != "keep" or fix_case:
        t = textfix_mod.normalize(t, punct_mode, fix_case=fix_case, merge_terms=merge_terms)
    # 句尾空白一律砍掉:开「标点转空格」时句末的「。」会变成空格(定稿也留着),
    # 上屏就变成「12345 」—— 用户要「读验证码直接贴」,尾巴上多一个空格就贴不进去。
    # 流式阶段也一样:句尾那个空格下一帧还要重算,本来就不该显示。
    if use_itn:
        # The punctuation/case stages can reinsert spaces or lower unit case.
        # Reapply only the same idempotent technical grammar; keep personal
        # matches protected and apply their literal outputs the very last.
        t = itn_mod.normalize_technical(t, correction_spans(t, corrections))
    out = apply_corrections(t.rstrip(), corrections)
    if fuzzy_hotwords:
        out = pinyin_fuzzy.apply_fuzzy_hotwords(out, fuzzy_hotwords, correction_spans(out, corrections))
    return out


def normalize_post_rewrite_output(base, candidate, use_itn=True, punct_mode="keep",
                                  merge_terms=True, fix_case=True,
                                  corrections=None, fuzzy_hotwords=None,
                                  max_cjk_changed=12):
    """Apply the final 5-stage normalization to a post-commit cloud candidate
    and re-verify numeric/symbol, question-mark, newline, and CJK-change guards."""
    if not candidate or candidate == base:
        return base
    out = finalize_rendered_tail(
        candidate,
        use_itn=use_itn,
        punct_mode=punct_mode,
        merge_terms=merge_terms,
        fix_case=fix_case,
        corrections=corrections,
        fuzzy_hotwords=fuzzy_hotwords,
    )
    if punct_mode == "space":
        out = pinyin_fuzzy.revert_unwanted_halfwidth_punct(
            base, out, protected_spans=correction_spans(out, corrections)
        )
    if not out or any(c in "\r\n" for c in out):
        return base
    if pinyin_fuzzy._question_marks(base) != pinyin_fuzzy._question_marks(out):
        return base
    if pinyin_fuzzy._numbers_and_symbols(base) != pinyin_fuzzy._numbers_and_symbols(out):
        return base
    if max_cjk_changed is not None and pinyin_fuzzy.count_cjk_diff(base, out) > max_cjk_changed:
        return base
    return out


def _handle_post_rewrite_cmd(cmd, msg, rewriter, live, use_itn, load_prefs):
    if cmd == "rewrite_after_commit":
        if rewriter.is_sensitive_turn:
            return True
        post_id = int(msg.get("post_id") or 0)
        text = str(msg.get("text") or "")
        ctx_key = str(msg.get("ctx_key") or "")
        punct_mode = live["punct_mode"]
        merge_terms = live["merge_terms"]
        fix_case = live["fix_case"]
        prefs = load_prefs()
        corrections = compile_corrections(prefs)
        fuzzy = pinyin_fuzzy.compile_fuzzy_hotwords(prefs[3])
        exact_hit = exact_correction(text, corrections) is not None

        def _norm(base, cand):
            return normalize_post_rewrite_output(
                base,
                cand,
                use_itn=use_itn,
                punct_mode=punct_mode,
                merge_terms=merge_terms,
                fix_case=fix_case,
                corrections=corrections,
                fuzzy_hotwords=fuzzy,
            )

        rewriter.enqueue_post_rewrite(
            post_id,
            text,
            ctx_key=ctx_key,
            personal_targets=prefs[3],
            protected_terms=prefs[2],
            normalize_fn=_norm,
            exact_hit=exact_hit,
        )
        return True
    if cmd == "cancel_post_rewrite":
        rewriter.cancel_post_rewrite(int(msg.get("post_id") or 0))
        return True
    return False


def render_text(t, punct=None, use_itn=True, punct_mode="keep",
                merge_terms=True, fix_case=True, final=False, corrections=None,
                fuzzy_hotwords=None):
    """ITN -> 标点 -> 排版整形。render() 的纯函数版本(不碰 live 状态,好测)。

    `final=True` 表示这是**定稿**(整句已说完):标点整句一次算准,不做尾巴守卫。
    流式(默认)会把末尾未定型的标点按住,见 `drop_unsettled_tail_punctuation`。
    """
    if not t:
        return t
    # 顺序有讲究:先去重复循环,再做 ITN 和标点 ——
    # 让标点模型看到的是干净文本,不然它会给打转的片段也加标点。
    t = repair_mod.repair(t)
    # A whole explicitly configured word/file is not a sentence. Preserve the
    # exact saved spelling (including case and punctuation) before punctuation
    # can add a trailing full stop or alter an identifier.
    if final:
        exact = exact_correction(t, corrections)
        if exact is not None:
            return exact
    if use_itn:
        t = itn_mod.normalize(t, final=final,
                              technical_skip=correction_spans(t, corrections))
        if final:
            exact = exact_correction(t, corrections)
            if exact is not None:
                return exact
    if final and corrections:
        # Matching-only pass for separated spoken letters (e.g. ". M D").
        # This is not an output formatter: even with merge/case toggled off,
        # an explicitly chosen correct word keeps its exact saved spelling.
        normalized = textfix_mod.normalize(polish_mod.polish(t), "keep",
                                            fix_case=False, merge_terms=True)
        exact = exact_correction(normalized, corrections)
        if exact is not None:
            return exact
    # 整句就是一个数(读验证码 / 号码 / 价签):**不加标点**。
    # 标点模型会给它补一个句号(而且整句没有 CJK 时 polish 会把它排成英文句点),
    # 上屏就成了「12345.」—— 用户要的是「直接贴」,多一个句点就贴不进去。
    # 读数字本来也不是句子,断句信息没有任何价值。
    # 2026-11-10 扩到**小数与百分数**:`99.99` / `37.5%` 是同一回事,判据见 `_is_bare_number`。
    bare_number = _is_bare_number(t) or (use_itn and itn_mod.is_technical_token(t))
    if punct is not None and not bare_number:
        before_punct = t          # 尾巴守卫要按「加标点之前」的原文位置判距离
        t, dropped = punctuate_guarded(punct, t)
        if dropped:
            note("[sidecar] 标点模型丢了正文,本句退回未加标点的文本")
        elif not final:
            t = drop_unsettled_tail_punctuation(t, before_punct)
    return finalize_rendered_tail(
        t,
        use_itn=use_itn,
        punct_mode=punct_mode,
        merge_terms=merge_terms,
        fix_case=fix_case,
        corrections=corrections,
        fuzzy_hotwords=fuzzy_hotwords,
    )


def _word_lines(path, limit):
    """Bounded config only; whitespace/comments compatible with older lists."""
    if not path:
        return []
    try:
        with open(path, "rb") as f:
            raw = f.read(32769)
        if len(raw) > 32768:
            return []
        content = raw.decode("utf-8-sig")
    except FileNotFoundError:
        return []
    except (OSError, UnicodeError):
        note("[sidecar] 无法读取本地词表，忽略本次偏置")
        return []
    return [line.strip() for line in content.splitlines()
            if line.strip() and not line.lstrip().startswith("#")][:limit]


def _lexical(c):
    return ((c.isascii() and c.isalnum()) or "\u4e00" <= c <= "\u9fff"
            or "\u3041" <= c <= "\u3096" or "\u30a1" <= c <= "\u30fa"
            or c in "々ー")


_TECH = frozenset(".+#-_")
_DIGIT_EN = ("ZERO","ONE","TWO","THREE","FOUR","FIVE","SIX","SEVEN","EIGHT","NINE")
_DIGIT_ZH = "零一二三四五六七八九"


def _valid_term(word):
    word = word.strip()
    if not 2 <= len(word) <= 64 or word.startswith("#") or " # " in word or not any(map(_lexical, word)) or not all(
            _lexical(c) or c == " " or c in _TECH for c in word):
        return None
    return word


def _match_key(word):
    # Normalize only the matching side, never the saved output spelling.
    return " ".join(word.casefold().split())


def _native_projections(word):
    """Project only pronounceable text into the bundled zh/en graph.
    The literal spelling lives separately, never send symbol syntax or kana.
    Digits are not pieces in the shipped model; use spoken en/zh forms.
    """
    if any("\u3041" <= c <= "\u30fa" or c in "々ー" for c in word):
        return []
    s = word.upper()
    s = re.sub(r"^\.", "DOT ", s)
    s = s.replace("+", " PLUS ").replace("#", " SHARP ")
    s = re.sub(r"[._-]", " ", s)
    variants = []
    for names in (_DIGIT_EN, _DIGIT_ZH) if re.search(r"[0-9]", s) else (_DIGIT_EN,):
        spoken = re.sub(r"[0-9]", lambda m: " " + names[int(m.group())] + " ", s)
        phrase = " ".join(spoken.split())
        if phrase and phrase not in variants:
            variants.append(phrase)
    return variants


def personal_preferences(path):
    """(native hints, explicit alias pairs, protected, exact desired words).
    All entries are user-declared. The native recognizer is not a spelling
    engine, so retain the exact user-specified spelling separately.
    """
    plains, replacements, protected = {}, {}, {}
    conflicts = set()
    for line in _word_lines(path, 64):
        if line.startswith("!"):
            phrase = _valid_term(line[1:].strip())
            if phrase:
                protected[_match_key(phrase)] = phrase
        elif "->" in line:
            if line.count("->") != 1:
                continue
            before, after = (_valid_term(v.strip()) for v in line.split("->", 1))
            if not before or not after:
                continue
            key = _match_key(before)
            if key in replacements and replacements[key][1] != after:
                conflicts.add(key)
            else:
                replacements[key] = (before, after)
        else:
            word = _valid_term(line)
            if word:
                plains.setdefault(_match_key(word), set()).add(word)
    for key in conflicts:
        replacements.pop(key, None)
    # Retain all distinct legacy output spellings. A case/space conflict
    # cannot be resolved by acoustic matching. Explicit aliases still emit
    # their exact saved target; automatic canonicalization is suppressed.
    variants = {key:set(forms) for key,forms in plains.items()}
    for _, target in replacements.values():
        variants.setdefault(_match_key(target), set()).add(target)
    exact = [t for forms in variants.values() for t in sorted(forms)]
    hints = {}
    for target in exact:
        for projection in _native_projections(target):
            hints[projection] = None
    return list(hints), list(replacements.values()), list(protected.values()), exact


def _term_pattern(phrase):
    # Match exact lexical boundaries, including surrounding technical symbols.
    # A suffix of a longer identifier/filename/domain/email is not our word.
    chunks = []
    numeric_tech = itn_mod.is_technical_token(phrase) or itn_mod.normalize_technical(phrase)!=phrase
    for i,c in enumerate(phrase):
        if numeric_tech and i:
            prev=phrase[i-1]
            nums=itn_mod._TECH_DIGITS
            if ((c in nums and prev.isascii() and prev.isalpha())
                    or (prev in nums and c.isascii() and c.isalpha())):
                chunks.append(r"\s*")
        if c == " ":
            if not chunks or chunks[-1] != r"\s+":
                chunks.append(r"\s+")
        elif c in _TECH:
            chunks.append(r"\s*" + re.escape(c) + r"\s*")
        else:
            chunks.append(re.escape(c))
    body = "".join(chunks)
    # Do not consume outer whitespace for leading/trailing punctuation.
    if phrase[0] in _TECH:
        body = body.removeprefix(r"\s*")
    if phrase[-1] in _TECH:
        body = body.removesuffix(r"\s*")
    if phrase[0].isascii() and (phrase[0].isalnum() or phrase[0] in _TECH):
        body = r"(?<![A-Za-z0-9_@+#.-])" + body
    if phrase[-1].isascii() and (phrase[-1].isalnum() or phrase[-1] in _TECH):
        body += r"(?![A-Za-z0-9_@+#-]|\.[A-Za-z0-9])"
    return body


_FILE_SUFFIXES = frozenset(("md","js","ts","jsx","tsx","py","json","yaml","yml","toml","txt","html","css","rs","xml","csv","ini","exe","zip","sh","ps1"))


@lru_cache(maxsize=256)
def _technical_forms(target):
    """Finite spoken/typographic readings of an explicitly saved technical term.
    Do not infer arbitrary homophones; only these symbol readings.
    """
    # Numeric technical spellings are matching candidates only: a user who
    # deliberately entered e.g. 三D or 3d still gets precisely that spelling.
    numeric_form=itn_mod.normalize_technical(target)
    forms = set()
    if numeric_form != target:
        forms.add(numeric_form)
    if not any(c in _TECH for c in target):
        return sorted(forms)
    # An exact filename-like extension is a distinct, bounded spoken phrase.
    m = re.fullmatch(r"([A-Za-z0-9_+-]+)\.([A-Za-z0-9]+)", target)
    if m and m.group(2).casefold() in _FILE_SUFFIXES and all(c.isalnum() for c in m.group(1)):
        forms.add(m.group(1) + " " + m.group(2))
    symbols = {".":" DOT ", "+":" PLUS ", "#":" SHARP ", "-":" DASH ", "_":" UNDERSCORE "}
    spoken = " ".join("".join(symbols.get(c, c) for c in target).split())
    forms.add(spoken)
    # Common Mandarin symbol readings, never a bare letter for C++/C#/.NET.
    zh_symbols = {".":" 点 ", "+":" 加 ", "#":" 井号 ", "-":" 横杠 ", "_":" 下划线 "}
    forms.add(" ".join("".join(zh_symbols.get(c, c) for c in target).split()))
    # Bounded equivalent format for identifiers with a separator. Only allow a
    # bare spaces form for a version number or a known filename extension,
    # not arbitrary ordinary words such as "foo bar".
    if re.fullmatch(r"[A-Za-z]+-[0-9][A-Za-z0-9]*",target):
        forms.add(target.replace("-"," "))
        forms.add(target.replace("-",""))
        forms.add(re.sub(r"([0-9])([A-Za-z])",r"\1 \2",target.replace("-"," ")))
        forms.add(re.sub(r"([0-9])([A-Za-z])",r"\1 \2",target.replace("-","")))
        for names in (_DIGIT_EN, _DIGIT_ZH):
            forms.add(" ".join(re.sub(r"[0-9]",lambda m:" "+names[int(m.group())]+" ",target.replace("-"," ")).split()))
    # The existing repair/polish/ITN pipeline may collapse adjacent Han or
    # punctuation spaces. Generate those exact rendered equivalents, with no
    # correction rules applied, instead of inventing fuzzy matches.
    expanded=set(forms)
    for form in forms:
        for itn in (False, True):
            expanded.add(render_text(form,use_itn=itn,punct_mode="space",final=True))
    return sorted(f for f in expanded if f and f.casefold()!=target.casefold())


def _component_pattern(root):
    # Only actual separator-delimited components of a saved target may be
    # inherited. Never substring-replace inside a product name/domain.
    body = r"\s+".join(re.escape(s) for s in root.split())
    return re.compile(r"(?<![^ .+#_\-])" + body + r"(?![^ .+#_\-])", re.I)


def _inherited_forms(target, root_aliases):
    """Bounded, one-generation combination of declared component aliases.

    No recursive closure, general homophones, or persisted generated targets.
    A filename or multi-word technical target must itself have been saved.
    """
    if not any(c in _TECH or c == " " for c in target):
        return ()
    slots = {}
    for source, root in root_aliases:
        if _match_key(root) == _match_key(target):
            continue
        for m in _component_pattern(root).finditer(target):
            if m.span() != (0,len(target)):
                slots.setdefault(m.span(), set()).add(source)
    if not slots:
        return ()
    # Always include single-component substitutions. For repeated/distinct
    # components also permit a small, bounded number of two-slot combinations.
    variants = set()
    singles = [(span,source) for span,sources in sorted(slots.items())
               for source in sorted(sources)]
    for (start,end),source in singles:
        variants.add(target[:start]+source+target[end:])
    pair_budget=32
    for i,((a,b),first) in enumerate(singles):
        for (c,d),second in singles[i+1:]:
            if b>c:
                continue
            if pair_budget<=0:
                break
            variants.add(target[:a]+first+target[b:c]+second+target[d:])
            pair_budget-=1
        if pair_budget<=0:
            break
    # Source strings are still guesses, never output text. Restrict length
    # and total derived surfaces; direct/manual mappings are never capped.
    forms=set()
    for variant in sorted(variants)[:128]:
        if len(variant)>128:
            continue
        forms.add(variant)
        forms.update(_technical_forms(variant))
        # A multi-word mistaken filename stem is a valid spoken form too.
        m=re.fullmatch(r"([A-Za-z0-9_+ -]+)\.([A-Za-z0-9]+)",variant)
        if m and m.group(2).casefold() in _FILE_SUFFIXES:
            forms.add(m.group(1)+" "+m.group(2))
    return sorted(forms)[:512]


def compile_corrections(preferences):
    _, replacements, protected, targets = preferences
    return _compile_cached(tuple(replacements),tuple(protected),tuple(targets))


@lru_cache(maxsize=8)
def _compile_cached(replacements, protected, targets):
    # All destinations are the saved literal, not a projection or root case.
    # Explicit mappings and literals beat inferred forms. Protection is a
    # separate overlap guard, not a length-dependent tie-breaker.
    protected = tuple(dict.fromkeys(list(protected)+[
        itn_mod.normalize_technical(p) for p in protected
        if itn_mod.normalize_technical(p)!=p]))
    reserved = {_match_key(p) for p in protected}
    explicit = {_match_key(p): (p,t) for p,t in replacements}
    forms_by_key={}
    for t in targets:
        forms_by_key.setdefault(_match_key(t),set()).add(t)
    literals = {k:(next(iter(v)),next(iter(v))) for k,v in forms_by_key.items() if len(v)==1}
    ambiguous = {k for k,v in forms_by_key.items() if len(v)>1}
    conflicting_targets=set(ambiguous)
    roots=[(p,t) for p,t in replacements if _match_key(p) not in reserved
           and _match_key(t) in literals]
    automatic={}
    # A legacy case conflict must not silently select a spelling, including
    # alternate spoken forms of that conflicting word.
    for t in targets:
        k=_match_key(t)
        candidates=list(_technical_forms(t))
        if k in literals:
            candidates.extend(_inherited_forms(t,roots))
        for form in candidates:
            q=_match_key(form)
            if q in reserved or q in explicit or q in literals:
                continue
            if k in conflicting_targets or (q in automatic and automatic[q][1]!=t):
                ambiguous.add(q)
            else:
                automatic[q]=(form,t)
    for source,t in replacements:
        form=itn_mod.normalize_technical(source)
        q=_match_key(form)
        if form==source or q in reserved or q in explicit or q in literals:
            continue
        if q in automatic and automatic[q][1]!=t:
            ambiguous.add(q)
        else:
            automatic[q]=(form,t)
    for k in ambiguous:
        automatic.pop(k,None)
    entries = [(p,t,0) for k,(p,t) in explicit.items() if k not in reserved]
    entries += [(p,t,1) for k,(p,t) in literals.items() if k not in reserved and k not in explicit]
    entries += [(p,t,2) for p,t in automatic.values()]
    # Blocking an ambiguous compound also prevents a shorter component alias
    # from rewriting its prefix, unless the full surface has an explicit rule.
    entries += [(k,None,3) for k in ambiguous if k not in explicit and k not in literals and k not in reserved]
    # A protection-only vocabulary still matters to the numeric formatter.
    if not entries and not protected:
        return None
    entries.sort(key=lambda v:(-len(v[0]),v[2]))
    pattern = re.compile("|".join(f"(?P<t{i}>{_term_pattern(phrase)})"
                                 for i,(phrase,_,_) in enumerate(entries)) or r"(?!)", re.I)
    guards = (re.compile("|".join(_term_pattern(p) for p in sorted(protected,key=len,reverse=True)),re.I)
              if protected else None)
    return pattern,tuple(v for _,v,_ in entries),guards


def correction_spans(text,rules):
    """Protect explicit literals/aliases/exceptions during numeric formatting.
    Return offsets only; no utterances or generated rules are persisted."""
    if not rules or not text:return ()
    pattern,_,guards=rules
    spans=[m.span() for m in pattern.finditer(text)]
    if guards:spans.extend(m.span() for m in guards.finditer(text))
    return spans


def exact_correction(text,rules):
    if not rules or not text:
        return None
    pattern,targets,guards=rules
    text=text.strip()
    if guards and guards.search(text):
        return None
    m=pattern.fullmatch(text)
    return targets[int(m.lastgroup[1:])] if m else None


def apply_corrections(text,rules):
    if not rules or not text:
        return text
    pattern,targets,guards=rules
    protected_spans=[m.span() for m in guards.finditer(text)] if guards else ()
    def replace(m):
        target=targets[int(m.lastgroup[1:])]
        if target is None or any(a<m.end() and m.start()<b for a,b in protected_spans):
            return m.group()
        # The actual punctuation model can insert spaces around an email's @.
        # Retain the original boundary guard even after that formatting.
        if (text[:m.start()].rstrip().endswith("@")
                or text[m.end():].lstrip().startswith("@")):
            return m.group()
        return target
    return pattern.sub(replace,text)


def stream_hints(personal_path,context_path,context_enabled,preferences=None):
    """Only pronounceable phrase projections go to the native recognizer."""
    if preferences is None:
        preferences=personal_preferences(personal_path)
    result=dict.fromkeys(preferences[0])
    for line in _word_lines(context_path if context_enabled else None,24):
        word=_valid_term(line)
        if word:
            for projection in _native_projections(word):
                result[projection]=None
    return "/".join(result) or None

def _join_tiny_words(words):
    out = []
    for w in words or ():
        t = w.get("text") or ""
        if not t:
            continue
        if out and not w.get("join", False):
            prev = out[-1][-1]
            nxt = t[0]
            if prev.isascii() and prev.isalnum() and nxt.isascii() and nxt.isalnum():
                out.append(" ")
            elif prev.isascii() and nxt.isascii() and prev not in " \t" and nxt not in ".,!?;:)]\"'":
                out.append(" ")
        out.append(t)
    return "".join(out)


def _join_tiny_parts(*parts):
    out = ""
    for p in parts:
        if not p:
            continue
        if not out:
            out = p
        else:
            prev = out[-1]
            nxt = p[0]
            if prev.isascii() and prev.isalnum() and nxt.isascii() and nxt.isalnum():
                out += " " + p
            else:
                out += p
    return out


class _TinyAsrEngine:
    """Thin ctypes wrapper over tools/tinyasr.dll (Apache-2.0, zero external deps)."""

    def __init__(self, dll_path, model_dir, threads=4, beam=2, lang="zh"):
        import ctypes
        self._ct = ctypes
        self.lang = lang.encode("utf-8")
        self.beam = int(beam) if int(beam) > 0 else 2
        if not os.path.isfile(dll_path):
            raise SystemExit(f"找不到 TinyASR 动态库: {dll_path}")
        asr_path = os.path.join(model_dir, "zh.tzf")
        vad_path = os.path.join(model_dir, "silero_vad.onnx")
        if not os.path.isfile(asr_path):
            raise SystemExit(f"找不到 TinyASR 模型文件: {asr_path}")
        if not os.path.isfile(vad_path):
            raise SystemExit(f"找不到 Silero VAD 文件: {vad_path}")

        dll = ctypes.CDLL(dll_path)
        dll.tinyasr_load_file.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_size_t]
        dll.tinyasr_load_file.restype = ctypes.c_void_p
        dll.tinyasr_set_threads.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
        dll.tinyasr_free.argtypes = [ctypes.c_void_p]
        dll.tinyasr_session_new.argtypes = [
            ctypes.c_void_p, ctypes.c_char_p, ctypes.c_void_p,
            ctypes.c_uint32, ctypes.c_int, ctypes.c_char_p, ctypes.c_size_t,
        ]
        dll.tinyasr_session_new.restype = ctypes.c_void_p
        dll.tinyasr_session_push.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_float), ctypes.c_size_t]
        dll.tinyasr_session_push.restype = ctypes.c_char_p
        dll.tinyasr_session_finish.argtypes = [ctypes.c_void_p]
        dll.tinyasr_session_finish.restype = ctypes.c_char_p
        dll.tinyasr_session_set_context.argtypes = [
            ctypes.c_void_p, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_float,
        ]
        dll.tinyasr_session_free.argtypes = [ctypes.c_void_p]
        self._dll = dll

        err = ctypes.create_string_buffer(512)
        self._model = dll.tinyasr_load_file(asr_path.encode("utf-8"), vad_path.encode("utf-8"), err, 512)
        if not self._model:
            raise SystemExit(f"TinyASR 加载失败: {err.value.decode('utf-8', 'replace')}")
        dll.tinyasr_set_threads(self._model, max(1, min(8, int(threads))))
        self._session = None

    def new_session(self, hints=None):
        self.free_session()
        err = self._ct.create_string_buffer(512)
        # low_cpu=2 enables push-to-talk dictation mode: 160ms greedy live refreshes,
        # gentle VAD hangover, no mid-hold auto-freeze, and full beam on finish().
        s = self._dll.tinyasr_session_new(self._model, self.lang, None, self.beam, 2, err, 512)
        if not s:
            raise RuntimeError(f"TinyASR 会话创建失败: {err.value.decode('utf-8', 'replace')}")
        self._session = s
        if hints:
            ctx = ", ".join(p.strip() for p in hints.split("/") if p.strip())
            if ctx:
                self._dll.tinyasr_session_set_context(s, ctx.encode("utf-8"), b"", b"", 0.0)

    def push(self, pcm_f32):
        if self._session is None or len(pcm_f32) == 0:
            return []
        arr = np.ascontiguousarray(pcm_f32, dtype=np.float32)
        res = self._dll.tinyasr_session_push(
            self._session, arr.ctypes.data_as(self._ct.POINTER(self._ct.c_float)), len(arr)
        )
        return json.loads(res.decode("utf-8")) if res else []

    def finish(self):
        if self._session is None:
            return []
        res = self._dll.tinyasr_session_finish(self._session)
        evs = json.loads(res.decode("utf-8")) if res else []
        self.free_session()
        return evs

    def free_session(self):
        if self._session is not None:
            self._dll.tinyasr_session_free(self._session)
            self._session = None

    def close(self):
        self.free_session()
        if self._model:
            self._dll.tinyasr_free(self._model)
            self._model = None


def _run_tinyasr(a):
    if np is None:
        raise SystemExit("缺少 numpy 依赖，无法启动 TinyASR 引擎")
    script_dir = os.path.dirname(os.path.abspath(__file__))
    dll_path = a.tinyasr_dll or os.path.join(script_dir, "tinyasr.dll")
    model_dir = a.tinyasr_dir or os.path.join(os.path.dirname(script_dir), "models", "tinyasr-zh")
    threads = max(1, min(8, int(a.threads or 4)))
    beam = 4
    throttle_ms = min(int(a.throttle_ms), 40)

    hw_static = []
    n_hot = 0
    if a.hotwords and os.path.isfile(a.hotwords):
        with open(a.hotwords, encoding="utf-8-sig") as f:
            hw_static = [ln.strip() for ln in f if ln.strip() and not ln.lstrip().startswith("#")]
        n_hot = len(hw_static)
    static_hints = "/".join(dict.fromkeys(hw_static)) or None

    eng = _TinyAsrEngine(dll_path, model_dir, threads=threads, beam=beam, lang="zh")
    use_itn = not a.no_itn
    live = {
        "punct_mode": a.punct_mode,
        "merge_terms": not a.no_merge_terms,
        "ctx_bias": not a.no_ctx_bias,
        "fix_case": not a.no_fix_case,
        "silence_sec": float(a.rule2),
        "auto_learn": not getattr(a, "no_auto_learn", False),
    }

    learner = _make_learner(a)

    def _on_learned(src, dst, source, protected):
        if not live.get("auto_learn") or turn_sensitive:
            return
        prefs = personal_preferences(a.personal_words)
        manual_srcs = [s for s, _ in prefs[1]]
        learner.learn_from_pair(src, dst, source=source, protected_terms=protected, manual_sources=manual_srcs)

    def _load_prefs():
        prefs = personal_preferences(a.personal_words)
        if live.get("auto_learn"):
            prefs = learner.merge_into_preferences(prefs)
        return prefs

    current_corrections = None
    current_fuzzy = None
    has_session = False
    committed_text = ""
    open_text = ""
    tail_text = ""
    last_raw = ""
    last_out = ""
    last_tick = 0.0
    silence_sec = 0.0
    turn_sensitive = False
    turn_guard = {"rw_id": None, "done": True, "last_out": "", "last_base": "", "last_raw": ""}

    def on_rewrite_update(rw_id, latest_raw, rewritten_text):
        nonlocal last_out
        if turn_sensitive or rewriter.is_post_cloud_active:
            return
        with _emit_lock:
            if turn_guard["done"] or rw_id != turn_guard["rw_id"] or not rewritten_text:
                return
            as_space = live["punct_mode"] == "space"
            disp = polish_mod.strip_terminal(rewritten_text, as_space=as_space)
            if not disp or disp == turn_guard["last_out"]:
                return
            base_disp = polish_mod.strip_terminal(latest_raw, as_space=as_space) if latest_raw else ""
            spans = (
                semantic_rewrite.diff_rewritten_spans(base_disp, disp)
                if rewriter.mode == "cloud" and base_disp
                else []
            )
            turn_guard["last_out"] = disp
            last_out = disp
            payload = {
                "type": "partial", "text": disp, "raw": latest_raw,
                "ms": 0.0, "rewrite": True, "errors": _err["count"],
            }
            if spans:
                payload["cloud_spans"] = spans
            _emit_locked(payload)

    rewriter = _make_rewriter(a, on_rewrite_update, on_learned=_on_learned, on_post_rewrite=emit)

    def ensure_session():
        nonlocal has_session, current_corrections, current_fuzzy
        if not has_session:
            preferences = _load_prefs()
            current_corrections = compile_corrections(preferences)
            current_fuzzy = pinyin_fuzzy.compile_fuzzy_hotwords(preferences[3])
            rw_id = rewriter.reset_turn(preferences[3], preferences[2], sensitive=turn_sensitive)
            with _emit_lock:
                turn_guard["rw_id"] = rw_id
                turn_guard["done"] = False
                turn_guard["last_out"] = ""
                turn_guard["last_base"] = ""
                turn_guard["last_raw"] = ""
            live_hints = stream_hints(a.personal_words, a.hotwords_extra, live["ctx_bias"], preferences)
            hints = "/".join(filter(None, (static_hints, live_hints))) or None
            if hints:
                hints = "/".join(dict.fromkeys(hints.split("/")))
            eng.new_session(hints)
            has_session = True

    def reset_state():
        nonlocal has_session, committed_text, open_text, tail_text, last_raw, last_out, last_tick, current_corrections, current_fuzzy
        eng.free_session()
        has_session = False
        committed_text = ""
        open_text = ""
        tail_text = ""
        last_raw = ""
        last_out = ""
        last_tick = 0.0
        current_corrections = None
        current_fuzzy = None
        with _emit_lock:
            turn_guard["done"] = True
            turn_guard["last_out"] = ""
            turn_guard["last_base"] = ""
            turn_guard["last_raw"] = ""

    def apply_events(evs):
        nonlocal committed_text, open_text, tail_text
        for ev in evs:
            et = ev.get("type")
            if et == "commit":
                seg = _join_tiny_words(ev.get("words"))
                if seg:
                    committed_text = _join_tiny_parts(committed_text, seg)
                open_text = ""
                tail_text = ""
            elif et == "partial":
                open_text = _join_tiny_words(ev.get("open"))
                tail_text = _join_tiny_words(ev.get("tail"))

    def render_cur(final=False):
        raw_txt = _join_tiny_parts(committed_text, open_text, tail_text)
        if not raw_txt:
            return "", "", 0.0
        t0 = time.perf_counter()
        out = render_text(
            raw_txt, None, use_itn, live["punct_mode"],
            live["merge_terms"], live["fix_case"],
            final=final, corrections=current_corrections,
            fuzzy_hotwords=current_fuzzy,
        )
        return raw_txt, out, (time.perf_counter() - t0) * 1000.0

    def emit_partial(force=False, idle_sec=0.0):
        nonlocal last_raw, last_out, last_tick
        raw_txt = _join_tiny_parts(committed_text, open_text, tail_text)
        if raw_txt == last_raw and not force:
            if not turn_sensitive and idle_sec >= 0.35 and turn_guard["last_base"]:
                rewriter.observe(turn_guard["last_base"], idle_sec=idle_sec)
            return
        now = time.monotonic()
        if not force and (now - last_tick) * 1000.0 < throttle_ms:
            return
        last_tick = now
        last_raw = raw_txt
        _, base_out, ms = render_cur(final=force)
        if not base_out:
            return
        if not force:
            if turn_sensitive:
                spliced = base_out
            else:
                rewriter.observe(base_out, idle_sec=idle_sec)
                spliced = rewriter.apply_cached(base_out)
            as_space = live["punct_mode"] == "space"
            out = polish_mod.strip_terminal(spliced, as_space=as_space)
            base_disp = polish_mod.strip_terminal(base_out, as_space=as_space)
            spans = (
                semantic_rewrite.diff_rewritten_spans(base_disp, out)
                if not turn_sensitive and rewriter.mode == "cloud" and spliced != base_out
                else []
            )
        else:
            out = base_out if turn_sensitive else rewriter.apply_cached(base_out)
            spans = (
                semantic_rewrite.diff_rewritten_spans(base_out, out)
                if not turn_sensitive and rewriter.mode == "cloud" and out != base_out
                else []
            )
        if not out:
            return
        with _emit_lock:
            turn_guard["last_base"] = base_out
            turn_guard["last_raw"] = raw_txt
            if force or out != last_out:
                last_out = out
                turn_guard["last_out"] = out
                payload = {"type": "partial", "text": out, "raw": raw_txt, "ms": round(ms, 2), "errors": _err["count"]}
                if spans:
                    payload["cloud_spans"] = spans
                _emit_locked(payload)

    emit({
        "type": "ready",
        "revision_protocol": 2,
        "model": "tinyasr-zh-35mb",
        "decoding": f"tinyasr-beam{beam}",
        "punct": True,
        "itn": use_itn,
        "hotwords": n_hot,
        "twopass": False,
        "rewrite_mode": rewriter.mode,
        "post_rewrite": rewriter.post_rewrite,
        "errors": _err["count"],
    })

    try:
        for raw in sys.stdin.buffer:
            raw = raw.strip()
            if not raw:
                continue
            try:
                msg = json.loads(raw)
            except Exception as e:
                report_error(sig="bad json", msg=f"bad json: {e}")
                continue
            cmd = msg.get("cmd")
            try:
                if cmd == "audio":
                    b = base64.b64decode(msg.get("pcm") or "")
                    if b:
                        x = np.frombuffer(b, dtype="<i2").astype("float32") / 32768.0
                        dur = len(x) / float(RATE)
                        rms = float(np.sqrt(np.mean(np.square(x)))) if len(x) else 0.0
                        silence_sec = silence_sec + dur if rms < 0.015 else 0.0
                        ensure_session()
                        apply_events(eng.push(x))
                        emit_partial(idle_sec=silence_sec)
                        threshold = float(live.get("silence_sec") or 0.0)
                        if threshold > 0 and silence_sec >= threshold:
                            apply_events(eng.finish())
                            raw_txt, base_out, _ = render_cur(final=True)
                            if turn_sensitive or rewriter.is_post_cloud_active:
                                out, rw_ms, rw_changed = base_out, 0.0, False
                            else:
                                out, rw_ms, rw_changed = rewriter.finish_rewrite(base_out)
                                rewriter.record_context(out)
                            spans = (
                                semantic_rewrite.diff_rewritten_spans(base_out, out)
                                if not turn_sensitive and rewriter.mode == "cloud" and rw_changed
                                else []
                            )
                            with _emit_lock:
                                turn_guard["done"] = True
                                payload = {
                                    "type": "final", "text": out, "raw": raw_txt,
                                    "reason": "endpoint", "tail_chunks": 0,
                                    "rewrite_mode": rewriter.mode, "rewrite_ms": round(rw_ms, 1),
                                }
                                if spans:
                                    payload["cloud_spans"] = spans
                                _emit_locked(payload)
                            reset_state()
                            silence_sec = 0.0
                elif cmd == "pad":
                    # TinyASR's final pass already appends 800ms internal TAIL padding;
                    # skip pushing redundant noise here so key-release doesn't run two full decodes.
                    emit({"type": "padded", "ms": 0})
                elif cmd == "finish":
                    silence_sec = 0.0
                    if has_session:
                        apply_events(eng.finish())
                    raw_txt, base_out, _ = render_cur(final=True)
                    if turn_sensitive or rewriter.is_post_cloud_active:
                        out, rw_ms, rw_changed = base_out, 0.0, False
                    else:
                        out, rw_ms, rw_changed = rewriter.finish_rewrite(base_out)
                        rewriter.record_context(out)
                    spans = (
                        semantic_rewrite.diff_rewritten_spans(base_out, out)
                        if not turn_sensitive and rewriter.mode == "cloud" and rw_changed
                        else []
                    )
                    with _emit_lock:
                        turn_guard["done"] = True
                        payload = {
                            "type": "final", "text": out, "raw": raw_txt,
                            "reason": "finish", "tail_chunks": 0,
                            "twopass": False, "twopass_ms": 0.0,
                            "rewrite_mode": rewriter.mode, "rewrite_ms": round(rw_ms, 1),
                        }
                        if spans:
                            payload["cloud_spans"] = spans
                        _emit_locked(payload)
                    reset_state()
                elif _handle_post_rewrite_cmd(cmd, msg, rewriter, live, use_itn, _load_prefs):
                    pass
                elif cmd == "learn":
                    learned = []
                    if live.get("auto_learn") and not turn_sensitive:
                        prefs = personal_preferences(a.personal_words)
                        learned = learner.learn_from_pair(
                            str(msg.get("before") or ""),
                            str(msg.get("after") or ""),
                            source=str(msg.get("source") or "user_edit"),
                            protected_terms=prefs[2],
                            manual_sources=[s for s, _ in prefs[1]],
                        )
                    emit({"type": "learn_ack", "learned": len(learned)})
                elif cmd == "render":
                    t0 = time.perf_counter()
                    prefs = _load_prefs()
                    out = render_text(
                        msg.get("text") or "", None, use_itn,
                        live["punct_mode"], live["merge_terms"], live["fix_case"],
                        final=True, corrections=compile_corrections(prefs),
                        fuzzy_hotwords=pinyin_fuzzy.compile_fuzzy_hotwords(prefs[3]),
                    )
                    emit({"type": "rendered", "text": out, "ms": round((time.perf_counter() - t0) * 1000.0, 2)})
                elif cmd == "set":
                    k = (msg.get("key") or "").strip()
                    v = msg.get("value")
                    if k == "punct_mode":
                        live["punct_mode"] = str(v) if v is not None else a.punct_mode
                    elif k == "merge_terms":
                        live["merge_terms"] = bool(v) if v is not None else (not a.no_merge_terms)
                    elif k == "silence_sec":
                        try:
                            live["silence_sec"] = float(v)
                        except (TypeError, ValueError):
                            pass
                    elif k == "fix_case":
                        live["fix_case"] = bool(v) if v is not None else True
                    elif k == "ctx_bias":
                        live["ctx_bias"] = bool(v) if v is not None else True
                    elif k == "auto_learn":
                        live["auto_learn"] = bool(v) if v is not None else True
                    elif k == "rewrite_mode":
                        rewriter.set_mode(str(v) if v is not None else "off")
                    elif k == "post_rewrite":
                        rewriter.set_post_rewrite(str(v) if v is not None else "off")
                    emit({"type": "set_ack", "key": k, "ok": True})
                elif cmd == "reset":
                    turn_sensitive = bool(msg.get("sensitive", False))
                    with _emit_lock:
                        turn_guard["done"] = True
                        _sequence.reset(msg.get("turn"))
                    silence_sec = 0.0
                    reset_state()
                    rewriter.reset_turn(sensitive=turn_sensitive)
                    emit({"type": "reset", "ok": True})
                elif cmd == "quit":
                    break
                else:
                    report_error(sig=f"unknown cmd {cmd}", msg=f"unknown cmd {cmd}")
            except Exception as e:
                report_error(e)
    finally:
        rewriter.close()
        eng.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--engine", default="xasr", choices=["xasr", "tinyasr"], help="识别引擎: xasr(默认) 或 tinyasr(35MB)")
    ap.add_argument("--tinyasr-dir", default=None, help="TinyASR 模型目录（含 zh.tzf 与 silero_vad.onnx）")
    ap.add_argument("--tinyasr-dll", default=None, help="tinyasr.dll 路径（默认脚本同目录）")
    ap.add_argument("--model-dir", required=False, default="")
    ap.add_argument("--punct-dir", default=None, help="CT-Transformer 标点模型目录")
    ap.add_argument("--hotwords", default=None, help="热词文件（一行一个词）")
    ap.add_argument("--personal-words", default=None, help="本地确认的个人词库，每句重读")
    ap.add_argument("--no-ctx-bias", action="store_true", help="启动时关闭历史上下文，仅用主动登记的词")
    # 默认 2。**实测增加线程反而更慢**（本机 24 逻辑核）：
    #   1 线程 8.6ms/帧，2 线程 7.5ms，4 线程 10.5ms，12 线程 13.7ms。
    # 这个小模型的线程调度开销大于并行收益，2 是最优区间。
    ap.add_argument("--threads", type=int, default=2)
    ap.add_argument("--beam", action="store_true", help="modified_beam_search（热词需要）")
    ap.add_argument("--no-itn", action="store_true", help="关闭阿拉伯数字归一化")
    ap.add_argument("--punct-mode", default="keep", choices=["keep", "space"],
                    help="标点策略：keep=原样（默认）/ space=中文标点转空格（保留问号）")
    ap.add_argument("--hotwords-extra", default=None,
                    help="额外热词文件（每行一个词）—— 用于上下文偏置：把光标前的词临时喂给识别器")
    ap.add_argument("--no-fix-case", action="store_true",
                    help="不修英文大小写（默认开：本仓库模型词表没有小写字母，常见词会被改回小写）")
    ap.add_argument("--no-merge-terms", action="store_true",
                    help="关闭英文拆字合并（默认开：'R E A' -> 'REA'）")
    ap.add_argument("--rule1", type=float, default=10.0,
                    help="还没识别出任何字时的静音断句阈值（秒）")
    ap.add_argument("--rule2", type=float, default=10.0,
                    help="已经识别出字之后的静音断句阈值（秒）。调大 = 句中停顿不容易被切句")
    ap.add_argument("--rule3", type=float, default=20.0,
                    help="最长一句（秒），超了就强制断句")
    ap.add_argument("--blank-penalty", type=float, default=0.0,
                    help="压重复循环：>0 让空白更可能出现，循环会被打断")
    ap.add_argument("--throttle-ms", type=int, default=150,
                    help="流式渲染节拍:至少隔这么久才重算标点并刷新屏幕")
    # 二遍重打:流式照旧用主模型(保首字手感),松键后用更准的模型把这**一整句**
    # 重解一遍覆盖 final。默认关 —— 不传 --twopass 就**不加载**二遍模型,启动不拖慢。
    ap.add_argument("--twopass", action="store_true",
                    help="松键后用 --twopass-model-dir 的模型对本句整段音频重解一遍")
    ap.add_argument("--twopass-model-dir", default=None,
                    help="二遍用的模型目录(只有 --twopass 时才加载)")
    ap.add_argument("--rewrite-mode", default="off", choices=["off", "local", "cloud"],
                    help="流式语义纠错模式: off(默认) / local(本地CPU小模型) / cloud(云端快模型)")
    ap.add_argument("--post-rewrite", default="off", choices=["off", "hud", "auto"],
                    help="贴后云端改写模式: off(默认) / hud / auto")
    ap.add_argument("--rewrite-local-model", default="", help="本地纠错 GGUF 模型路径")
    ap.add_argument("--rewrite-local-server", default="", help="llama-server.exe 路径")
    ap.add_argument("--rewrite-local-threads", type=int, default=4, help="本地纠错 CPU 线程数")
    ap.add_argument("--rewrite-cloud-url", default="", help="云端纠错 API 地址（/v1/messages 或 /v1/chat/completions）")
    ap.add_argument("--rewrite-cloud-model", default="", help="云端纠错模型名")
    ap.add_argument("--rewrite-cloud-key-env", default="OUUUTPUT_REWRITE_API_KEY", help="云端 API 密钥环境变量名")
    ap.add_argument("--rewrite-cloud-key-cmd", default="", help="读取云端密钥的本地命令（可选）")
    ap.add_argument("--no-auto-learn", action="store_true", help="关闭自动学习词库（auto-learned.json）")
    ap.add_argument("--auto-learned-path", default="", help="自动学习词库 JSON 路径")
    a = ap.parse_args()
    if a.engine == "tinyasr":
        _run_tinyasr(a)
        return
    if np is None:
        raise SystemExit("缺少 numpy 依赖，无法启动 X-ASR 引擎")
    if not a.model_dir:
        raise SystemExit("--engine xasr 需要 --model-dir")
    import sherpa_onnx
    if a.twopass and not a.twopass_model_dir:
        raise SystemExit("--twopass 必须配 --twopass-model-dir")

    # ---- 热词 ----------------------------------------------------------
    n_hot = 0
    if a.hotwords:
        if not os.path.exists(a.hotwords):
            raise SystemExit(f"热词文件不存在: {a.hotwords}")
        with open(a.hotwords, encoding="utf-8") as f:
            n_hot = sum(1 for ln in f if ln.strip() and not ln.startswith("#"))
        if n_hot:
            a.beam = True    # 热词只在 modified_beam_search 下生效；空表就别白白慢下来

    # ---- ASR -----------------------------------------------------------
    # X-ASR 的中文 token 每个字都有词首标记；常规英文仍按单词分词。
    # 旧代码把 token ID 当成 BPE 的分词分数，识别器不报错却给热词打零分。
    hw = a.hotwords if (a.hotwords and n_hot) else ""
    # 上下文偏置会**按句**给 per-stream 热词，所以只要可能在运行时用热词
    # （静态热词表非空 · 或前端配了偏置文件 · 或 --beam），识别器就必须**建在
    # modified_beam_search + 正确的 BPE 分词配置上**。
    # 否则 per-stream 热词会撞上不是 BPE 的识别器 → sherpa `Cannot find ID for token` → 静默跳过。
    want_hotwords = bool(hw or a.hotwords_extra or a.personal_words or a.beam)

    marked = bool(want_hotwords and xasr_vocab.marked_han(a.model_dir))
    # Plain one-phrase-per-line X-ASR lists use the same in-memory encoder
    # as dynamic hints. Leave advanced files with custom syntax to sherpa.
    static_hints = None
    if marked and hw:
        with open(hw, encoding="utf-8-sig") as f:
            words = [line.strip() for line in f if line.strip() and not line.lstrip().startswith("#")]
        if all(all(ch.isalnum() or ch == " " for ch in w) for w in words):
            static_hints = "/".join(dict.fromkeys(word.upper() for word in words))
            hw = ""

    def build(hw_file, method, md=None):
        md = md or a.model_dir
        if not want_hotwords:
            return build_native(hw_file, method, md, "", "")
        with xasr_vocab.vocab_for(md) as (unit, vocab):
            return build_native(hw_file, method, md, unit, vocab)

    def build_native(hw_file, method, md, unit, vocab):
        """按某个模型目录建识别器。md 省略 = 主模型;二遍重打会传二遍目录。"""
        extra = {}
        if marked:
            # A larger boost can turn genuine near-homophones into the hint.
            extra["hotwords_score"] = xasr_vocab.HINT_SCORE
        if want_hotwords:
            # 即使这次没有静态热词文件，也把 BPE 分词配置带上 —— per-stream 热词要用它。
            extra["modeling_unit"] = unit
            if vocab:
                extra["bpe_vocab"] = vocab
        if hw_file:
            extra["hotwords_file"] = hw_file
            extra.setdefault("hotwords_score", 1.5)
        return sherpa_onnx.OnlineRecognizer.from_transducer(
            tokens=os.path.join(md, "tokens.txt"),
            encoder=pick(md, "encoder"),
            decoder=pick(md, "decoder"),
            joiner=pick(md, "joiner"),
            num_threads=a.threads,
            sample_rate=RATE,
            feature_dim=80,
            decoding_method=method,
            blank_penalty=a.blank_penalty,
            # ⚠️ 内置 endpoint 关掉 —— 它的门槛是**构造参数**，改一次要重建识别器（重载模型几秒）。
            # 用户要求托盘里能随时换 5/10/15/30 秒，所以改由我们自己按帧计时判定。
            # 语义保持不变：连续静音超过 threshold 就定稿；`--rule1/--rule2` 仍然生效，
            # 作为启动时的初始值（托盘改了会覆盖 live 值）。
            enable_endpoint_detection=False,
            rule1_min_trailing_silence=a.rule1,
            rule2_min_trailing_silence=a.rule2,
            rule3_min_utterance_length=a.rule3,
            provider="cpu",
            **extra,
        )

    method = "modified_beam_search" if want_hotwords else "greedy_search"
    try:
        rec = build(hw, method)
    except Exception as e:
        if not hw:
            raise
        # 热词只是加分项,绝不能因为它把整个语音输入搞挂。
        # (走 note() 而不是裸 print:句柄失效时裸 print 抛 OSError,会被外层兜底捕获
        #  → 发 error JSON → Rust 直接 cancel_buffer()。日志绝不能反噬上屏。)
        note(f"[sidecar] 热词加载失败,本次不带热词继续: {e}")
        hw = ""
        n_hot = 0
        method = "modified_beam_search" if want_hotwords else "greedy_search"
        rec = build("", method)

    # ---- 标点 ----------------------------------------------------------
    punct = None
    if a.punct_dir:
        if not os.path.isdir(a.punct_dir):
            raise SystemExit(f"标点模型目录不存在: {a.punct_dir}")
        cands = glob.glob(os.path.join(a.punct_dir, "model*.onnx"))
        if not cands:
            raise SystemExit(f"标点模型目录里没有 model*.onnx: {a.punct_dir}")
        cands.sort(key=lambda p: (".int8" not in p, p))   # 优先 int8
        cfg = sherpa_onnx.OfflinePunctuationConfig(
            model=sherpa_onnx.OfflinePunctuationModelConfig(
                ct_transformer=cands[0], num_threads=1
            )
        )
        punct = sherpa_onnx.OfflinePunctuation(cfg)

    # ---- 二遍重打(可选,默认关)----------------------------------------
    # 流式阶段仍然用主模型(保 960ms 首字手感);松键(finish)时才用这里的模型把
    # **本句整段音频**重解一遍,用更准的结果覆盖 final。
    # 依据(实测):同仓库的 480ms 档整段解码明显更准
    #   `TODAY AFTER TOMORROW` → `THE DAY AFTER TOMORROW`、`时态先上去` → `时态写上去`;
    # 代价:10s 语音约 +1.0s(实测整段解码 480ms 档 0.97s / 960ms 档 0.70s)。
    #
    # 用 **OnlineRecognizer** 而不是 OfflineRecognizer:480ms 档是**流式**模型
    # (encoder 带流式状态),拿 OfflineRecognizer 加载它会直接把 python 进程打崩
    # (2026-10-31 实测:进程退出码 255)。整段喂给流式识别器 + input_finished,
    # 走的 chunk 序列与流式完全一致,只是不再边收边出。
    tp = None
    tp_marked = False
    if a.twopass:
        if not os.path.isdir(a.twopass_model_dir):
            # 目录不对也**不退出**(退出 = 整个语音输入没了):安静地退回单遍。
            note(f"[sidecar] 二遍模型目录不存在,--twopass 本次失效: {a.twopass_model_dir}")
        else:
            try:
                tp_marked = want_hotwords and xasr_vocab.marked_han(a.twopass_model_dir)
                tp = build(hw, method, md=a.twopass_model_dir)
            except (Exception, SystemExit) as e:
                # 二遍只是「更准」的加分项:加载不了就一路退化回流式结果,绝不因此不出字。
                # (pick() 找不到 onnx 时抛的是 SystemExit —— 它不算 Exception,得单独接住。)
                note(f"[sidecar] 二遍模型加载失败,--twopass 本次失效: {e}")
                tp = None

    # 本句 PCM:二遍要重解**整段音频**,所以流式阶段必须在内存里留一份。
    # 16k float32 = 64KB/秒,10 秒一句才 640KB,句末(reset_stream)立刻释放 ——
    # 但**必须有上限**:VAD 断句是兜底(阈值可被托盘调大),不能让它无限攒着。
    # 超上限就把本句标记成放弃二遍,安静退化,不丢句。
    PCM_MAX = int(RATE * 180)
    pcm = {"buf": [], "n": 0, "skip": False}

    def pcm_clear():
        pcm["buf"].clear()
        pcm["n"] = 0
        pcm["skip"] = False

    def pcm_push(x):
        if tp is None or pcm["skip"]:
            return          # 没开二遍(或本句已放弃):一个字都不留
        if pcm["n"] + len(x) > PCM_MAX:
            note("[sidecar] 本句超过 180 秒,放弃二遍重打")
            pcm_clear()
            pcm["skip"] = True
            return
        pcm["buf"].append(x)
        pcm["n"] += len(x)

    def twopass_decode():
        """用二遍模型把本句整段音频重解一遍。返回 (原文 或 None, 耗时ms)。"""
        if tp is None or pcm["skip"] or pcm["n"] <= 0:
            return None, 0.0
        x = np.concatenate(pcm["buf"]) if len(pcm["buf"]) > 1 else pcm["buf"][0]
        t0 = time.perf_counter()
        try:
            s = create_with_hints(tp, tp_marked, current_hints)
            s.accept_waveform(RATE, x)
            s.input_finished()
            # 整段喂完再解:这里不用限流式那个 4 帧上限 —— 本来就在等结果,
            # 一次解完(10 秒音频 = 20 个 chunk)。
            n = 0
            while tp.is_ready(s) and n < 100000:
                tp.decode_stream(s)
                n += 1
            raw = (tp.get_result(s) or "").strip()
        except Exception as e:
            # 失败必须降级:宁可这句用流式结果,也不能把整句弄丢。
            note(f"[sidecar] 二遍重打报错,本句沿用流式结果: {e}")
            return None, (time.perf_counter() - t0) * 1000.0
        return (raw or None), (time.perf_counter() - t0) * 1000.0

    use_itn = not a.no_itn
    # 运行中可改的策略（托盘开关会推过来）。用可变容器而非裸变量，
    # 这样内层函数能直接改，不必到处 nonlocal。
    live = {"punct_mode": a.punct_mode, "merge_terms": not a.no_merge_terms,
            "ctx_bias": not a.no_ctx_bias, "fix_case": not a.no_fix_case,
            # 静音多少秒算一句说完（托盘可改，立刻生效）。0 = 不断句，只认松手。
            "silence_sec": float(a.rule2),
            "auto_learn": not getattr(a, "no_auto_learn", False)}

    learner = _make_learner(a)

    def _on_learned(src, dst, source, protected):
        if not live.get("auto_learn") or turn_sensitive:
            return
        prefs = personal_preferences(a.personal_words)
        learner.learn_from_pair(src, dst, source=source, protected_terms=protected,
                                manual_sources=[s for s, _ in prefs[1]])

    def _load_prefs():
        prefs = personal_preferences(a.personal_words)
        if live.get("auto_learn"):
            prefs = learner.merge_into_preferences(prefs)
        return prefs

    # 标点:每一拍都整句重算(和 2026-10-30 之前的行为一致)。
    #
    # ⚠️ 这里曾经按 500ms 节拍降频 + 复用前缀标点(2026-10-31 体检的「省 CPU」那一项)。
    # 当天就被用户反馈打回来了,实测数据(同一段 8.8s 中英混说音频,各测 2~3 次,结果稳定):
    #
    #   500ms 节拍(降频)          → 退格 24 次
    #   每拍重算(本行)            → 退格 **15** 次
    #
    # 原因是「越晚改越贵」:标点模型会在**句中**插一笔(实测那例是在第 11 个字后面插了个「?」),
    # 插一笔会让后面**整条尾巴位移**,目标窗口上只能退格重打整条尾巴 —— 而重打的长度
    # 等于「插入点之后的尾巴长度」。降频让这一笔更晚落,尾巴更长,重打更贵,用户看到的就是
    # 「回退后重新输入有点慢」。降频省下的 CPU 只有几十毫秒/句(约 0.5% 单核),不划算。
    #
    # 定稿(final)一如既往整句重算,不受任何节拍限制。
    def render(t, final=False):
        """ITN -> 标点 -> 排版整形。返回 (文本, 耗时ms)。"""
        if not t:
            return "", 0.0
        t0 = time.perf_counter()
        out = render_text(t, punct, use_itn,
                          live["punct_mode"], live["merge_terms"], live["fix_case"],
                          final=final, corrections=current_corrections,
                          fuzzy_hotwords=current_fuzzy)
        return out, (time.perf_counter() - t0) * 1000.0

    turn_sensitive = False
    turn_guard = {"rw_id": None, "done": True, "last_out": "", "last_base": "", "last_raw": ""}

    def on_rewrite_update(rw_id, latest_raw, rewritten_text):
        nonlocal last_out
        if turn_sensitive or rewriter.is_post_cloud_active:
            return
        with _emit_lock:
            if turn_guard["done"] or rw_id != turn_guard["rw_id"] or not rewritten_text:
                return
            as_space = live["punct_mode"] == "space"
            disp = polish_mod.strip_terminal(rewritten_text, as_space=as_space)
            if not disp or disp == turn_guard["last_out"]:
                return
            base_disp = polish_mod.strip_terminal(latest_raw, as_space=as_space) if latest_raw else ""
            spans = (
                semantic_rewrite.diff_rewritten_spans(base_disp, disp)
                if rewriter.mode == "cloud" and base_disp
                else []
            )
            turn_guard["last_out"] = disp
            last_out = disp
            payload = {
                "type": "partial", "text": disp, "raw": latest_raw,
                "ms": 0.0, "rewrite": True, "errors": _err["count"],
            }
            if spans:
                payload["cloud_spans"] = spans
            _emit_locked(payload)

    rewriter = _make_rewriter(a, on_rewrite_update, on_learned=_on_learned, on_post_rewrite=emit)

    emit({
        "type": "ready",
        "revision_protocol": 2,
        "model": os.path.basename(a.model_dir.rstrip("\\/")),
        "decoding": method,
        "punct": punct is not None,
        "itn": use_itn,
        "hotwords": n_hot,
        "twopass": tp is not None,
        "rewrite_mode": rewriter.mode,
        "post_rewrite": rewriter.post_rewrite,
        "errors": _err["count"],
    })

    # 主动保存的个人词与上下文记忆分开控制；上下文关闭时不读临时词文件。
    # 关键：流要**惰性**创建（在收到这一句的第一帧音频时才建），不能在上句 finish 后就建。
    # 因为 Rust 侧是在「按下热键开始新一句」那一刻才写偏置文件的；如果 sidecar 在上句
    # finish 时就建流，读到的还是上一轮的旧文件 —— 偏置会整整晚一句生效（静默失效）。
    _stream = [None]
    current_hints = None
    current_corrections = None
    current_fuzzy = None
    primary_filter = xasr_vocab.phrase_filter(a.model_dir) if marked else None
    tp_filter = xasr_vocab.phrase_filter(a.twopass_model_dir) if tp is not None and tp_marked else None

    def create_with_hints(model, marked_han, hints):
        if marked_han:
            filt = tp_filter if model is tp else primary_filter
            hints = filt(hints) if filt else None
        hw_str = xasr_vocab.encode(hints) if marked_han else hints
        if hw_str:
            try:
                return model.create_stream(hotwords=hw_str)
            except Exception:
                note("[sidecar] 热词注入失败，退回普通流")
        return model.create_stream()

    def new_stream():
        """Read the current terms before the first frame, never at app exit."""
        nonlocal current_hints, current_corrections, current_fuzzy
        preferences = _load_prefs()
        current_corrections = compile_corrections(preferences)
        current_fuzzy = pinyin_fuzzy.compile_fuzzy_hotwords(preferences[3])
        rw_id = rewriter.reset_turn(preferences[3], preferences[2], sensitive=turn_sensitive)
        with _emit_lock:
            turn_guard["rw_id"] = rw_id
            turn_guard["done"] = False
            turn_guard["last_out"] = ""
            turn_guard["last_base"] = ""
            turn_guard["last_raw"] = ""
        live_hints = stream_hints(a.personal_words, a.hotwords_extra, live["ctx_bias"], preferences)
        current_hints = "/".join(filter(None, (static_hints, live_hints))) or None
        if current_hints:
            current_hints = "/".join(dict.fromkeys(current_hints.split("/")))
        return create_with_hints(rec, marked, current_hints)

    def ensure_stream():
        """惰性：本句还没有流就现在建（这时偏置文件已是最新）。"""
        if _stream[0] is None:
            _stream[0] = new_stream()
        return _stream[0]

    # ⚠️ 启动时**不建**流:见上面注释 —— 此刻偏置文件还是上一轮的,建了也用不上,
    #    白白多建一条(下一条第一帧还会再建一次),只会晚一句生效。
    stream = None
    last_raw = ""       # 上一次 ASR 原文(已渲染/已发出去的那一版)
    last_out = ""       # 上一次渲染后、已经发给前端的文本
    last_tick = 0.0
    # 连续静音时长（秒）。内置 endpoint 已关，断句由我们自己按这个计时判。
    # ⚠️ 必须在循环**之前**初始化：早先漏了这行，`silence_sec += dur` 抛 NameError，
    #    被外层 except 吞掉 —— 识别照常，但静音断句**从来没生效过**，而且没有任何日志。
    silence_sec = 0.0
    # 上一次 pump 实际解了多少帧 —— finish 用它报告定稿时解码是否落后过。
    pump_last_decodes = [0]

    def is_silent_frame(x):
        """按 RMS 判这一帧算不算安静。阈值与 Rust 侧 `tail_rms` 同量级。"""
        if len(x) == 0:
            return True
        rms = float(np.sqrt(np.mean(np.square(x))))
        return rms < 0.012

    def pump(force=False, drain_all=False):
        """吃音频 -> 出 partial。force=True 时忽略节流(final 用)。

        drain_all=True 时**不限每轮解码帧数**:只在定稿(finish)用。
        """
        nonlocal last_raw, last_out, last_tick, stream
        stream = ensure_stream()      # 本句第一帧到这里才建流 —— 此时偏置文件已是最新
        # 一次 pump 最多解这么多帧,剩下的留给下一轮 —— **只限流式显示的轮次**。
        #
        # 为什么必须限:单帧解码平均只要 8~10ms,但实测约 20% 的帧会突刺到
        # 40~95ms(sherpa 内部的内存分配/beam 搜索抖动,不是文本变长导致的 ——
        # 0~9 字和 30~39 字的平均耗时都是 10ms)。
        # 不限的话,一帧突刺 → 音频积压 → 下一轮 while 连解好几帧 →
        # 又一次突刺...... 雪球越滚越大,用户看到的就是卡住然后一次全出来。
        # 限量后积压被摊平到多轮,画面是持续小步更新,不会长时间静默。
        #
        # ⚠️ 但**收尾(finish)不能限量**:解码一旦落后(长句、机器忙、模型慢),
        # 限量就等于把还没解的尾巴留在流里,`get_result` 吐出的就是缺尾巴的句子。
        # 所以定稿走 drain_all=True,一次把剩下的全解完 —— 这时本来就没人看画面了。
        _MAX_DECODE_PER_PUMP = 4
        _limit = (1 << 30) if drain_all else _MAX_DECODE_PER_PUMP
        _n = 0
        while _n < _limit and rec.is_ready(stream):
            rec.decode_stream(stream)
            _n += 1
        pump_last_decodes[0] = _n
        if os.environ.get("OUUUTPUT_PUMP_DEBUG"):
            # 只在调试时开(probe_tail.py 会带上这个环境变量):让探针能看见
            # 「这一轮解了几帧 / 解完还剩没解完的帧」,用来判断积压。
            emit({"type": "dbg", "n": _n, "still_ready": bool(rec.is_ready(stream))})
        raw = rec.get_result(stream)
        if raw == last_raw and not force:
            if not turn_sensitive and silence_sec >= 0.35 and turn_guard["last_base"]:
                rewriter.observe(turn_guard["last_base"], idle_sec=silence_sec)
            return raw
        now = time.monotonic()
        if not force and (now - last_tick) * 1000.0 < a.throttle_ms:
            # 还没到节拍,先不刷新屏幕。
            # ⚠️ 这里**绝不能**更新 last_raw(体检报告 §7):被节流的这一版是「延后」,
            # 不是「丢」—— 下一拍它还要重新渲染上屏。早先把 last_raw 写在节流判断之前,
            # 那一版就被记成「已处理」,只要 ASR 不再变它就永远上不了屏
            # (throttle 调大即显形)。
            return raw
        last_tick = now
        last_raw = raw      # 只有真正走完渲染、这一版才算「已处理」
        base_out, ms = render(raw, final=force)
        if not base_out:
            return raw          # 没东西可显示就别发,免得下游把屏上的字擦掉
        if not force:
            if turn_sensitive:
                spliced = base_out
            else:
                rewriter.observe(base_out, idle_sec=silence_sec)
                spliced = rewriter.apply_cached(base_out)
            # 流式阶段不显示句尾还没定稿的标点（否则屏幕上一闪一闪）。
            # 但如果用户开了「标点转空格」，句读本来就应该显示成空格 ——
            # 这时直接剥掉会让屏幕上看到「…是怎么回事尤其是」（词全粘住），
            # 和用户要的效果正好相反。所以那种模式下把标点位置换成空格。
            as_space = live["punct_mode"] == "space"
            out = polish_mod.strip_terminal(spliced, as_space=as_space)
            base_disp = polish_mod.strip_terminal(base_out, as_space=as_space)
            spans = (
                semantic_rewrite.diff_rewritten_spans(base_disp, out)
                if not turn_sensitive and rewriter.mode == "cloud" and spliced != base_out
                else []
            )
        else:
            out = base_out
            spans = []
        if not out:
            return raw
        with _emit_lock:
            turn_guard["last_base"] = base_out
            turn_guard["last_raw"] = raw
            if force or out != last_out:
                last_out = out
                turn_guard["last_out"] = out
                if not force:
                    payload = {"type": "partial", "text": out, "raw": raw, "ms": round(ms, 2),
                               "errors": _err["count"]}
                    if spans:
                        payload["cloud_spans"] = spans
                    _emit_locked(payload)
        if force:
            return raw
        return raw

    def reset_stream():
        nonlocal stream, last_raw, last_out, last_tick, current_corrections, current_fuzzy
        current_corrections = None
        current_fuzzy = None
        # **不要**在这里建流 —— 见 new_stream 上方注释:此刻偏置文件还是上一轮的,
        # 真建了就整整晚一句生效。这里只标记"本句无流",等第一帧音频到了再惰性建。
        _stream[0] = None
        stream = None
        last_raw = ""
        last_out = ""
        last_tick = 0.0
        with _emit_lock:
            turn_guard["done"] = True
            turn_guard["last_out"] = ""
            turn_guard["last_base"] = ""
            turn_guard["last_raw"] = ""
        pcm_clear()                         # 本句 PCM 用完即释放(二遍只重解本句)

    try:
        for raw in sys.stdin.buffer:
            raw = raw.strip()
            if not raw:
                continue
            try:
                msg = json.loads(raw)
            except Exception as e:
                report_error(sig="bad json", msg=f"bad json: {e}")
                continue
            cmd = msg.get("cmd")
            try:
                if cmd == "audio":
                    b = base64.b64decode(msg.get("pcm") or "")
                    if b:
                        x = np.frombuffer(b, dtype="<i2").astype("float32") / 32768.0
                        stream = ensure_stream()
                        stream.accept_waveform(RATE, x)
                        pcm_push(x)         # 二遍重打要用整段音频(没开 --twopass 时是空操作)
                        dur = len(x) / float(RATE)
                        if is_silent_frame(x):
                            silence_sec += dur
                        else:
                            silence_sec = 0.0
                        pump()
                        threshold = float(live.get("silence_sec") or 0.0)
                        if threshold > 0 and silence_sec >= threshold:
                            pump(force=True, drain_all=True)
                            if turn_sensitive or rewriter.is_post_cloud_active:
                                rw_out, rw_ms, rw_changed = last_out, 0.0, False
                            else:
                                rw_out, rw_ms, rw_changed = rewriter.finish_rewrite(last_out)
                                rewriter.record_context(rw_out)
                            spans = (
                                semantic_rewrite.diff_rewritten_spans(last_out, rw_out)
                                if not turn_sensitive and rewriter.mode == "cloud" and rw_changed
                                else []
                            )
                            with _emit_lock:
                                turn_guard["done"] = True
                                payload = {"type": "final", "text": rw_out, "raw": last_raw,
                                           "reason": "endpoint", "tail_chunks": pump_last_decodes[0],
                                           "rewrite_mode": rewriter.mode, "rewrite_ms": round(rw_ms, 1)}
                                if spans:
                                    payload["cloud_spans"] = spans
                                _emit_locked(payload)
                            reset_stream()
                            silence_sec = 0.0
                elif cmd == "pad":
                    ms = int(msg.get("ms") or 0)
                    rms = float(msg.get("rms") or 0.003)
                    n = int(RATE * ms / 1000.0)
                    if n > 0:
                        noise = np.random.normal(0.0, max(rms, 0.0005), n)
                        noise = np.clip(noise, -1.0, 1.0).astype(np.float32)
                        stream = ensure_stream()
                        stream.accept_waveform(RATE, noise)
                        pcm_push(noise)
                        pump()
                    emit({"type": "padded", "ms": ms})
                elif cmd == "finish":
                    silence_sec = 0.0
                    stream = ensure_stream()
                    stream.input_finished()
                    pump(force=True, drain_all=True)
                    tp_used, tp_ms = False, 0.0
                    if tp is not None:
                        raw2, tp_ms = twopass_decode()
                        if raw2:
                            out2, _ = render(raw2, final=True)
                            if out2:
                                last_raw, last_out = raw2, out2
                                tp_used = True
                            else:
                                note("[sidecar] 二遍结果渲染为空,本句沿用流式结果")
                    if turn_sensitive or rewriter.is_post_cloud_active:
                        rw_out, rw_ms, rw_changed = last_out, 0.0, False
                    else:
                        rw_out, rw_ms, rw_changed = rewriter.finish_rewrite(last_out)
                        rewriter.record_context(rw_out)
                    spans = (
                        semantic_rewrite.diff_rewritten_spans(last_out, rw_out)
                        if not turn_sensitive and rewriter.mode == "cloud" and rw_changed
                        else []
                    )
                    with _emit_lock:
                        turn_guard["done"] = True
                        payload = {"type": "final", "text": rw_out, "raw": last_raw,
                                   "reason": "finish", "tail_chunks": pump_last_decodes[0],
                                   "twopass": tp_used, "twopass_ms": round(tp_ms, 1),
                                   "rewrite_mode": rewriter.mode, "rewrite_ms": round(rw_ms, 1)}
                        if spans:
                            payload["cloud_spans"] = spans
                        _emit_locked(payload)
                    reset_stream()
                elif _handle_post_rewrite_cmd(cmd, msg, rewriter, live, use_itn, _load_prefs):
                    pass
                elif cmd == "learn":
                    learned = []
                    if live.get("auto_learn") and not turn_sensitive:
                        prefs = personal_preferences(a.personal_words)
                        learned = learner.learn_from_pair(
                            str(msg.get("before") or ""),
                            str(msg.get("after") or ""),
                            source=str(msg.get("source") or "user_edit"),
                            protected_terms=prefs[2],
                            manual_sources=[s for s, _ in prefs[1]],
                        )
                    emit({"type": "learn_ack", "learned": len(learned)})
                elif cmd == "render":
                    t0 = time.perf_counter()
                    prefs = _load_prefs()
                    out = render_text(msg.get("text") or "", punct, use_itn,
                                      live["punct_mode"], live["merge_terms"], live["fix_case"],
                                      final=True, corrections=compile_corrections(prefs),
                                      fuzzy_hotwords=pinyin_fuzzy.compile_fuzzy_hotwords(prefs[3]))
                    emit({"type": "rendered", "text": out, "ms": round((time.perf_counter()-t0)*1000.0, 2)})
                elif cmd == "set":
                    k = (msg.get("key") or "").strip()
                    v = msg.get("value")
                    if k == "punct_mode":
                        live["punct_mode"] = str(v) if v is not None else a.punct_mode
                    elif k == "merge_terms":
                        live["merge_terms"] = bool(v) if v is not None else (not a.no_merge_terms)
                    elif k == "silence_sec":
                        try:
                            live["silence_sec"] = float(v)
                        except (TypeError, ValueError):
                            pass
                    elif k == "fix_case":
                        live["fix_case"] = bool(v) if v is not None else True
                    elif k == "ctx_bias":
                        live["ctx_bias"] = bool(v) if v is not None else True
                    elif k == "auto_learn":
                        live["auto_learn"] = bool(v) if v is not None else True
                    elif k == "rewrite_mode":
                        rewriter.set_mode(str(v) if v is not None else "off")
                    elif k == "post_rewrite":
                        rewriter.set_post_rewrite(str(v) if v is not None else "off")
                    emit({"type": "set_ack", "key": k, "ok": True})
                elif cmd == "reset":
                    turn_sensitive = bool(msg.get("sensitive", False))
                    with _emit_lock:
                        turn_guard["done"] = True
                        _sequence.reset(msg.get("turn"))
                    silence_sec = 0.0
                    reset_stream()
                    rewriter.reset_turn(sensitive=turn_sensitive)
                    emit({"type": "reset", "ok": True})
                elif cmd == "quit":
                    break
                else:
                    report_error(sig=f"unknown cmd {cmd}", msg=f"unknown cmd {cmd}")
            except Exception as e:
                report_error(e)
    finally:
        rewriter.close()


if __name__ == "__main__":
    main()

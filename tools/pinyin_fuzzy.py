# -*- coding: utf-8 -*-
"""Zero-dependency Mandarin pinyin fuzzy matching and LLM rewrite safety gate.

Uses the bundled 8,105-character tone-free reading table (`pinyin_8105.txt`,
derived from Unicode/mozillazg kMandarin_8105 + polyphones) so it works in
portable Python builds with zero external packages.
"""
from __future__ import annotations

import difflib
import os
import re

_TABLE_PATH = os.path.join(os.path.dirname(os.path.abspath(__file__)), "pinyin_8105.txt")
_PINYIN_MAP: dict[str, tuple[str, ...]] | None = None

_CJK_RE = re.compile(r"^[\u4e00-\u9fff]+$")
_ASCII_TOKEN_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._+-]{0,23}$")
_THINK_RE = re.compile(r"<think>.*?</think>", re.S)
_PREFIX_RE = re.compile(r"^(?:文本纠错|纠错结果|修正后|修改后|输出|结果)\s*[:：]\s*")
_META_REFUSAL = ("无错", "没有错", "无需修改", "无需纠错", "原样输出", "保持不变", "抱歉，", "我无法")

_CONFUSABLE_GROUPS = (
    frozenset("的地得"),
    frozenset("在再"),
    frozenset("他她它"),
    frozenset("那哪"),
    frozenset("做作"),
    frozenset("已以"),
    frozenset("需须"),
    frozenset("像象"),
    frozenset("即既"),
    frozenset("账帐"),
    frozenset("版板"),
    frozenset("度渡"),
    frozenset("炼练"),
    frozenset("联连"),
)
_FILLERS = frozenset("啊嗯哦呃呢吧嘛呀的")
_NEGATION_CHARS = frozenset("不没非勿莫别无")
_PUNCT_OR_SPACE = frozenset("，。？！、；：,.?!;:'\"“”‘’（）()【】[] \t\r\n—…·")
_PUNCT_OR_SPACE_NO_NL = frozenset(c for c in _PUNCT_OR_SPACE if c not in "\r\n")
_ASCII_WORD_CHARS = frozenset("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._+-")


def _load_table() -> dict[str, tuple[str, ...]]:
    global _PINYIN_MAP
    if _PINYIN_MAP is not None:
        return _PINYIN_MAP
    mapping: dict[str, tuple[str, ...]] = {}
    if os.path.isfile(_TABLE_PATH):
        with open(_TABLE_PATH, encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line or " " not in line:
                    continue
                ch, pys = line.split(" ", 1)
                vals = tuple(p for p in pys.split(",") if p)
                if len(ch) == 1 and vals:
                    mapping[ch] = vals
    _PINYIN_MAP = mapping
    return mapping


def is_cjk(ch: str) -> bool:
    return len(ch) == 1 and "\u4e00" <= ch <= "\u9fff"


def char_pinyins(ch: str) -> tuple[str, ...]:
    return _load_table().get(ch, ())


def strict_fuzzy(py: str) -> str:
    """Normalize common Mandarin ASR confusion pairs without collapsing distinct sounds."""
    if not py:
        return py
    s = py.lower().replace("ü", "v")
    for src, dst in (("zh", "z"), ("ch", "c"), ("sh", "s")):
        if s.startswith(src):
            s = dst + s[2:]
            break
    if s.startswith("l"):
        s = "n" + s[1:]
    if s.endswith("ing"):
        s = s[:-1]
    elif s.endswith("eng"):
        s = s[:-1]
    elif s.endswith("ang"):
        s = s[:-1]
    elif s.endswith("iang"):
        s = s[:-1]
    elif s.endswith("uang"):
        s = s[:-1]
    if s == "v":
        s = "u"
    return s


def _edit_dist_le1(a: str, b: str) -> bool:
    if a == b:
        return True
    la, lb = len(a), len(b)
    if abs(la - lb) > 1 or min(la, lb) < 2:
        return False
    if la == lb:
        return sum(x != y for x, y in zip(a, b)) == 1
    if la > lb:
        a, b = b, a
        la, lb = lb, la
    i = j = diff = 0
    while i < la and j < lb:
        if a[i] == b[j]:
            i += 1
            j += 1
        else:
            diff += 1
            if diff > 1:
                return False
            j += 1
    return True


def _same_confusable_group(a: str, b: str) -> bool:
    if a == b:
        return True
    for g in _CONFUSABLE_GROUPS:
        if a in g and b in g:
            return True
    return False


def is_char_homophone(a: str, b: str, allow_near: bool = True) -> bool:
    """Return True if two Chinese characters are homophones or tight ASR confusables."""
    if a == b:
        return True
    if not (is_cjk(a) and is_cjk(b)):
        return False
    if _same_confusable_group(a, b):
        return True
    pa = char_pinyins(a)
    pb = char_pinyins(b)
    if not pa or not pb:
        return False
    fa = {strict_fuzzy(x) for x in pa}
    fb = {strict_fuzzy(y) for y in pb}
    if fa & fb:
        return True
    # Only allow 1-char syllable edit distance when initial consonant matches
    # (prevents e.g. 流逝 liushi -> 留血 liuxue or 合言 heyan -> 讲言 jiangyan).
    if allow_near:
        for xa in fa:
            for xb in fb:
                if xa[:1] == xb[:1] and _edit_dist_le1(xa, xb):
                    return True
    return False


def _phrase_primary_fuzzy(phrase: str) -> tuple[str, ...]:
    out = []
    for ch in phrase:
        pys = char_pinyins(ch)
        if not pys:
            return ()
        out.append(strict_fuzzy(pys[0]))
    return tuple(out)


def _phrase_matches(window: str, target: str, target_fuz: tuple[str, ...]) -> bool:
    if window == target:
        return False
    n = len(target)
    if len(window) != n:
        return False
    if n == 2:
        # 2-char phrases require tone-free pinyin match on common readings
        # (top 2 on input window, top 3 on explicit target) so rare polyphones do not drift.
        for wc, tc in zip(window, target):
            wp = {strict_fuzzy(p) for p in char_pinyins(wc)[:2]}
            tp = {strict_fuzzy(p) for p in char_pinyins(tc)[:3]}
            if not wp or not tp or not (wp & tp):
                return False
        # Require at least one exact raw tone-free match too so fuzzy double-drift cannot fire.
        exact_hits = sum(
            bool(set(char_pinyins(wc)[:2]) & set(char_pinyins(tc)[:3]))
            for wc, tc in zip(window, target)
        )
        return exact_hits >= 1
    # Length == 3: require strict_fuzzy match on every char using common readings ([:2])
    # with zero near-edits (prevents e.g. 都是差 -> 提示词 via rare polyphone + near drift).
    # Length >= 4: allow limited near-edits (1 for 4-char, 2 for >=5-char) while keeping
    # >= 3 strict_fuzzy anchors so multi-char ASR slips like 运营收入法 -> 语音输入法 still match.
    if n == 3:
        near_budget = 0
        min_strict = 3
    elif n == 4:
        near_budget = 1
        min_strict = 3
    else:
        near_budget = 2
        min_strict = 3
    near_used = 0
    for wc, tc, tf in zip(window, target, target_fuz):
        wp = char_pinyins(wc)[:2]
        tp = char_pinyins(tc)[:2]
        if not wp or not tp:
            return False
        wf = {strict_fuzzy(p) for p in wp}
        tf_all = {strict_fuzzy(p) for p in tp} | {tf}
        if wf & tf_all:
            continue
        if near_used < near_budget and any(
            xa[:1] == xb[:1] and _edit_dist_le1(xa, xb) for xa in wf for xb in tf_all
        ):
            near_used += 1
            continue
        return False
    return (n - near_used) >= min_strict


def compile_fuzzy_hotwords(targets: tuple[str, ...] | list[str]) -> tuple[tuple[str, tuple[str, ...]], ...]:
    """Compile pure-Chinese personal-words targets (len 2..12) for fast fuzzy homophone repair."""
    items: list[tuple[str, tuple[str, ...]]] = []
    seen: set[str] = set()
    for t in targets:
        s = (t or "").strip()
        if s in seen or not (2 <= len(s) <= 12) or not _CJK_RE.match(s):
            continue
        fuz = _phrase_primary_fuzzy(s)
        if not fuz:
            continue
        seen.add(s)
        items.append((s, fuz))
    items.sort(key=lambda kv: -len(kv[0]))
    return tuple(items)


def apply_fuzzy_hotwords(
    text: str,
    compiled: tuple[tuple[str, tuple[str, ...]], ...] | None,
    protected_spans: tuple[tuple[int, int], ...] | list[tuple[int, int]] = (),
) -> str:
    """Replace Chinese spans whose pronunciation matches a configured personal term."""
    if not text or not compiled:
        return text
    # Build quick index by length so scan stays O(N * K_len) and <1ms.
    by_len: dict[int, list[tuple[str, tuple[str, ...]]]] = {}
    for target, fuz in compiled:
        by_len.setdefault(len(target), []).append((target, fuz))
    lengths = sorted(by_len.keys(), reverse=True)

    chars = list(text)
    n = len(chars)
    used = [False] * n
    for a, b in protected_spans:
        for i in range(max(0, a), min(n, b)):
            used[i] = True

    replacements: list[tuple[int, int, str]] = []
    i = 0
    while i < n:
        if used[i] or not is_cjk(chars[i]):
            i += 1
            continue
        matched = False
        for L in lengths:
            end = i + L
            if end > n:
                continue
            if any(used[k] or not is_cjk(chars[k]) for k in range(i, end)):
                continue
            window = text[i:end]
            for target, fuz in by_len[L]:
                if _phrase_matches(window, target, fuz):
                    replacements.append((i, end, target))
                    for k in range(i, end):
                        used[k] = True
                    i = end
                    matched = True
                    break
            if matched:
                break
        if not matched:
            i += 1

    if not replacements:
        return text
    out: list[str] = []
    pos = 0
    for a, b, rep in replacements:
        out.append(text[pos:a])
        out.append(rep)
        pos = b
    out.append(text[pos:])
    return "".join(out)


def _strip_wrapper(raw: str, reject_multiline: bool = False) -> str:
    s = _THINK_RE.sub("", raw or "").strip()
    if "\n" in s or "\r" in s:
        if reject_multiline:
            return ""
        lines = [ln.strip() for ln in s.splitlines() if ln.strip()]
        s = lines[0] if lines else ""
    s = _PREFIX_RE.sub("", s).strip()
    if len(s) >= 2 and s[0] in "\"“'‘`" and s[-1] in "\"”'’`":
        s = s[1:-1].strip()
    return s


def _numbers_and_symbols(s: str) -> str:
    out = []
    for i, c in enumerate(s):
        if c.isdigit():
            out.append(c)
        elif c in "+#%@/" and not c.isspace():
            out.append(c)
        elif c == "." and 0 < i < len(s) - 1 and s[i - 1].isdigit() and s[i + 1].isdigit():
            out.append(c)
    return "".join(out)


def _is_punct_or_space_only(s: str) -> bool:
    return all(c in _PUNCT_OR_SPACE_NO_NL for c in s)


def _all_cjk(s: str) -> bool:
    return bool(s) and all(is_cjk(c) for c in s)


def _overlaps(a: int, b: int, spans: tuple[tuple[int, int], ...] | list[tuple[int, int]]) -> bool:
    return any(sa < b and a < sb for sa, sb in spans)


def _question_marks(s: str) -> list[str]:
    return [c for c in s if c in "?？"]


def _is_embedded_tech_punct(s: str, idx: int) -> bool:
    ch = s[idx]
    prev_c = s[idx - 1] if idx > 0 else ""
    next_c = s[idx + 1] if idx + 1 < len(s) else ""
    prev_alnum = bool(prev_c) and prev_c.isascii() and prev_c.isalnum()
    next_alnum = bool(next_c) and next_c.isascii() and next_c.isalnum()
    if ch == ".":
        if prev_alnum and next_alnum:
            return True
        if (not prev_c or prev_c.isspace()) and bool(next_c) and next_c.isascii() and next_c.isalpha():
            return True
        return False
    if ch == ":":
        if prev_alnum and (next_alnum or next_c in "/\\"):
            return True
        return False
    if ch == ",":
        return bool(prev_c) and prev_c.isdigit() and bool(next_c) and next_c.isdigit()
    if ch == "!":
        return next_c == "="
    return False


def revert_unwanted_halfwidth_punct(
    base: str,
    cand: str,
    protected_spans: tuple[tuple[int, int], ...] | list[tuple[int, int]] = (),
) -> str:
    """In `punct_mode=space`, strip newly introduced halfwidth `,.;:!` in CJK prose
    while keeping legitimate protected/technical tokens (e.g. `CLAUDE.md`, `3.14`, `http://`)."""
    if not cand or cand == base:
        return cand
    sm = difflib.SequenceMatcher(None, base, cand, autojunk=False)
    out_chars: list[str] = []
    changed = False
    for tag, _i1, _i2, j1, j2 in sm.get_opcodes():
        if tag == "equal":
            out_chars.append(cand[j1:j2])
            continue
        if tag == "delete":
            continue
        for j in range(j1, j2):
            ch = cand[j]
            if (
                ch in ",.;:!"
                and not (protected_spans and _overlaps(j, j + 1, protected_spans))
                and not _is_embedded_tech_punct(cand, j)
            ):
                changed = True
                if out_chars and not out_chars[-1].endswith(" "):
                    out_chars.append(" ")
            else:
                out_chars.append(ch)
    if not changed:
        return cand
    res = re.sub(r" {2,}", " ", "".join(out_chars)).strip()
    return res or base


def count_cjk_diff(src: str, dst: str) -> int:
    """Count total CJK characters modified across replace, delete, and insert opcodes."""
    sm = difflib.SequenceMatcher(None, src, dst, autojunk=False)
    total = 0
    for tag, i1, i2, j1, j2 in sm.get_opcodes():
        if tag == "equal":
            continue
        s_cjk = sum(1 for c in src[i1:i2] if is_cjk(c))
        d_cjk = sum(1 for c in dst[j1:j2] if is_cjk(c))
        if tag == "replace":
            total += max(s_cjk, d_cjk)
        elif tag == "delete":
            total += s_cjk
        elif tag == "insert":
            total += d_cjk
    return total


def _clean_cjk_char_span(src_s: str, dst_s: str, target_set: set[str], allow_near_single: bool = False) -> str:
    if dst_s in target_set:
        return dst_s
    # Validate equal-length CJK diff spans atomically so a half-matched hallucination
    # (e.g. 流逝 -> 留血) rolls back completely instead of producing 留逝.
    allow_near = allow_near_single or len(src_s) >= 2
    for a, b in zip(src_s, dst_s):
        if a == b:
            continue
        if (a in _NEGATION_CHARS) != (b in _NEGATION_CHARS):
            return src_s
        if not is_char_homophone(a, b, allow_near=allow_near):
            return src_s
    return dst_s


def filter_rewrite(
    src: str,
    candidate: str,
    allow_ascii_swap: bool = False,
    personal_targets: tuple[str, ...] | list[str] = (),
    protected_spans: tuple[tuple[int, int], ...] | list[tuple[int, int]] = (),
    max_cjk_changed: int | None = None,
    reject_multiline: bool = True,
) -> str:
    """Validate an LLM rewrite span-by-span and roll back unsafe/non-homophone edits."""
    if not src or not candidate:
        return src
    dst = _strip_wrapper(candidate, reject_multiline=reject_multiline)
    if not dst or dst == src:
        return src
    if any(c in "\r\n" for c in dst):
        return src

    # Reject obvious model meta-replies / refusals not present in source.
    for marker in _META_REFUSAL:
        if marker in dst and marker not in src:
            return src

    # Reject dramatic length divergence (answers like "是的，可以。", "没有。", or dropped clauses).
    src_lex = sum(1 for c in src if c not in _PUNCT_OR_SPACE)
    dst_lex = sum(1 for c in dst if c not in _PUNCT_OR_SPACE)
    if src_lex == 0:
        return src
    if dst_lex < max(1, int(src_lex * 0.65)):
        return src
    if dst_lex > src_lex + max(4, int(src_lex * 0.35)):
        return src

    target_set = {t.strip() for t in personal_targets if t and t.strip()}
    sm = difflib.SequenceMatcher(None, src, dst, autojunk=False)
    merged: list[str] = []
    cjk_changed = 0
    cjk_total = sum(1 for c in src if is_cjk(c))

    for tag, i1, i2, j1, j2 in sm.get_opcodes():
        s_seg = src[i1:i2]
        d_seg = dst[j1:j2]
        if tag == "equal":
            merged.append(s_seg)
            continue
        if protected_spans and _overlaps(i1, i2 if i2 > i1 else i1 + 1, protected_spans):
            merged.append(s_seg)
            continue
        if (s_seg or d_seg) and _is_punct_or_space_only(s_seg) and _is_punct_or_space_only(d_seg):
            q_same = _question_marks(s_seg) == _question_marks(d_seg)
            splits_ascii = (
                (tag == "insert" and 0 < i1 < len(src)
                 and src[i1 - 1] in _ASCII_WORD_CHARS and src[i1] in _ASCII_WORD_CHARS)
                or (tag in ("replace", "delete") and 0 < i1 and i2 < len(src)
                    and src[i1 - 1] in _ASCII_WORD_CHARS and src[i2] in _ASCII_WORD_CHARS
                    and all(c in _ASCII_WORD_CHARS for c in s_seg))
            )
            if q_same and not splits_ascii:
                merged.append(d_seg)
            else:
                merged.append(s_seg)
            continue
        if tag == "replace" and _all_cjk(s_seg) and _all_cjk(d_seg):
            if len(s_seg) == len(d_seg):
                kept = _clean_cjk_char_span(s_seg, d_seg, target_set, allow_near_single=allow_ascii_swap)
                cjk_changed += sum(1 for a, b in zip(s_seg, kept) if a != b)
                merged.append(kept)
                continue
            if d_seg in target_set and abs(len(s_seg) - len(d_seg)) <= 2:
                cjk_changed += max(len(s_seg), len(d_seg))
                merged.append(d_seg)
                continue
            merged.append(s_seg)
            continue
        if (
            allow_ascii_swap
            and tag == "replace"
            and _all_cjk(s_seg)
            and _ASCII_TOKEN_RE.match(d_seg.strip())
            and 2 <= len(s_seg) <= 8
        ):
            merged.append(d_seg)
            cjk_changed += len(s_seg)
            continue
        if tag == "delete" and len(s_seg) == 1 and s_seg in _FILLERS and s_seg not in _NEGATION_CHARS:
            cjk_changed += 1 if is_cjk(s_seg) else 0
            merged.append("")
            continue
        if tag == "delete" and s_seg and len(s_seg) <= 2 and not any(c in _NEGATION_CHARS for c in s_seg):
            if (i1 > 0 and src[i1 - len(s_seg):i1] == s_seg) or src[i2:i2 + len(s_seg)] == s_seg:
                cjk_changed += sum(1 for c in s_seg if is_cjk(c))
                merged.append("")
                continue
        if tag == "insert" and len(d_seg) == 1 and d_seg in "的地得在再" and d_seg not in _NEGATION_CHARS:
            cjk_changed += 1 if is_cjk(d_seg) else 0
            merged.append(d_seg)
            continue
        # Everything else is rolled back to the original ASR text.
        merged.append(s_seg)

    out = "".join(merged)
    if any(c in "\r\n" for c in out):
        return src
    if _question_marks(src) != _question_marks(out):
        return src
    if _numbers_and_symbols(src) != _numbers_and_symbols(out):
        return src
    if max_cjk_changed is not None and cjk_changed > max_cjk_changed:
        return src
    if cjk_total >= 4 and cjk_changed > max(3, int(cjk_total * 0.45)):
        return src
    return out

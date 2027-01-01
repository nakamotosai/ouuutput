# -*- coding: utf-8 -*-
"""Persistent, zero-noise auto-learning dictionary for ouuutput.

Learns recurring 2+ char homophone / phonetic corrections from two safe sources:
  1. Verified semantic rewriter fixes (`source="cloud"` or `"local"`)
  2. Post-delivery manual edits in native Win32 Edit/RichEdit controls (`source="user_edit"`)

Stored strictly separately from user-authored `personal-words.txt` in
`auto-learned.json` (manual entries and `!protected` phrases always win).
"""
from __future__ import annotations

import difflib
import json
import os
import re
import threading
import time

import pinyin_fuzzy

FILE_NAME = "auto-learned.json"
MAX_ENTRIES = 200
_ASCII_TOKEN_RE = re.compile(r"^[A-Za-z][A-Za-z0-9._+-]{1,23}$")
_PUNCT_RE = re.compile(r"[，。？！、；：,.?!;:'\"“”‘’（）()【】\[\] \t\r\n—…·]")
_GRAMMAR_CHARS = frozenset("在再的地得他她它那哪做作")
# Common 2-char function words that must never become blind global replacements.
_STOP_SOURCES = frozenset((
    "我们", "你们", "他们", "她们", "它们", "这个", "那个", "这些", "那些",
    "什么", "怎么", "为什么", "可以", "应该", "觉得", "没有", "不是", "就是",
    "但是", "因为", "所以", "如果", "虽然", "然后", "或者", "还是", "已经",
    "现在", "今天", "明天", "昨天", "一下", "一点", "一样", "一直", "一起",
))


def _all_cjk(s: str) -> bool:
    return bool(s) and all(pinyin_fuzzy.is_cjk(c) for c in s)


def _expand_span(src: str, dst: str, i1: int, i2: int, j1: int, j2: int) -> tuple[str, str]:
    """Expand a 1-char edit inside CJK prose into its surrounding 2-4 char word context
    when safe (e.g. `本底` -> `本地`, `上品` -> `上屏`), while rejecting pure grammar
    swaps (`在`/`再`, `的`/`地`/`得`, `他`/`她`/`它`)."""
    s_seg = src[i1:i2]
    d_seg = dst[j1:j2]
    if len(s_seg) == 1 and len(d_seg) == 1 and _all_cjk(s_seg) and _all_cjk(d_seg):
        if s_seg in "在再的地得他她它那哪做作":
            return "", ""
        # Pull one neighboring CJK char on the left (preferred for Chinese 2-char words)
        # or right if left is a boundary, so we learn e.g. 上品->上屏 instead of 品->屏.
        l_ok = i1 > 0 and j1 > 0 and src[i1 - 1] == dst[j1 - 1] and pinyin_fuzzy.is_cjk(src[i1 - 1])
        r_ok = i2 < len(src) and j2 < len(dst) and src[i2] == dst[j2] and pinyin_fuzzy.is_cjk(src[i2])
        if l_ok and src[i1 - 1] not in "的了是在有和也就都很别这那他她它吗呢吧啊嗯哦呃":
            return src[i1 - 1:i2], dst[j1 - 1:j2]
        if r_ok and src[i2] not in "的了是在有和也就都很别这那他她它吗呢吧啊嗯哦呃":
            return src[i1:i2 + 1], dst[j1:j2 + 1]
        return "", ""
    return s_seg, d_seg


def extract_candidates(
    src: str,
    dst: str,
    source: str,
    protected_terms: tuple[str, ...] | list[str] = (),
) -> list[tuple[str, str]]:
    """Extract verified 2+ char homophone/phonetic correction pairs from (src, dst)."""
    if not src or not dst or src == dst:
        return []
    prot = [p.strip().casefold() for p in protected_terms if p and p.strip()]
    allow_ascii = source in ("cloud", "user_edit")
    sm = difflib.SequenceMatcher(None, src, dst, autojunk=False)
    pairs: list[tuple[str, str]] = []
    for tag, i1, i2, j1, j2 in sm.get_opcodes():
        if tag != "replace":
            continue
        s_seg, d_seg = _expand_span(src, dst, i1, i2, j1, j2)
        s_seg = s_seg.strip()
        d_seg = d_seg.strip()
        if not s_seg or not d_seg or s_seg == d_seg:
            continue
        if _PUNCT_RE.search(s_seg) or _PUNCT_RE.search(d_seg):
            continue
        if any(c.isdigit() for c in s_seg + d_seg):
            continue
        if not (2 <= len(s_seg) <= 10 and 2 <= len(d_seg) <= 24):
            continue
        if s_seg in _STOP_SOURCES:
            continue
        s_low = s_seg.casefold()
        d_low = d_seg.casefold()
        if any(p in s_low or p in d_low for p in prot):
            continue
        if _all_cjk(s_seg) and _all_cjk(d_seg):
            if len(s_seg) != len(d_seg):
                continue
            changed_pairs = [(a, b) for a, b in zip(s_seg, d_seg) if a != b]
            if not changed_pairs or all(a in _GRAMMAR_CHARS and b in _GRAMMAR_CHARS for a, b in changed_pairs):
                continue
            if any((a in pinyin_fuzzy._NEGATION_CHARS) != (b in pinyin_fuzzy._NEGATION_CHARS) for a, b in changed_pairs):
                continue
            allow_near = len(s_seg) >= 2
            if not all(pinyin_fuzzy.is_char_homophone(a, b, allow_near=allow_near) for a, b in zip(s_seg, d_seg)):
                continue
            pairs.append((s_seg, d_seg))
        elif allow_ascii and _all_cjk(s_seg) and _ASCII_TOKEN_RE.match(d_seg) and 2 <= len(s_seg) <= 8:
            pairs.append((s_seg, d_seg))
    return pairs


def _is_promoted(entry: dict) -> bool:
    cnt = int(entry.get("count") or 0)
    src_kind = str(entry.get("source") or "")
    s = str(entry.get("src") or "")
    d = str(entry.get("dst") or "")
    if entry.get("user_verified") or src_kind == "user_edit":
        return cnt >= 1
    if src_kind == "cloud_post":
        return cnt >= 2
    if src_kind == "cloud" and len(s) >= 4 and len(s) == len(d) and _all_cjk(s) and _all_cjk(d):
        return cnt >= 1
    return cnt >= 2


class AutoLearner:
    """Thread-safe persistent store of automatically learned homophone corrections."""

    def __init__(self, path: str, note_fn=None):
        self.path = path
        self._note = note_fn or (lambda _msg: None)
        self._lock = threading.Lock()
        self._entries: dict[str, dict] = {}
        self._mtime = -1.0
        self._version = 0
        self._load_locked()

    def _load_locked(self):
        if not self.path or not os.path.isfile(self.path):
            self._entries = {}
            self._mtime = -1.0
            return
        try:
            st = os.stat(self.path)
            if st.st_mtime == self._mtime:
                return
            if st.st_size > 262_144:
                return
            with open(self.path, encoding="utf-8") as f:
                data = json.load(f)
            entries = {}
            if isinstance(data, dict):
                raw_items = data.get("entries") or []
                if isinstance(raw_items, list):
                    for item in raw_items:
                        if not isinstance(item, dict):
                            continue
                        s = str(item.get("src") or "").strip()
                        d = str(item.get("dst") or "").strip()
                        if s and d and s != d:
                            entries[s] = {
                                "src": s,
                                "dst": d,
                                "count": max(1, int(item.get("count") or 1)),
                                "source": str(item.get("source") or "cloud"),
                                "user_verified": bool(item.get("user_verified")),
                                "last_seen": float(item.get("last_seen") or 0.0),
                            }
            self._entries = entries
            self._mtime = st.st_mtime
            self._version += 1
        except Exception:
            pass

    def _save_locked(self):
        if not self.path:
            return
        if len(self._entries) > MAX_ENTRIES:
            ranked = sorted(
                self._entries.values(),
                key=lambda e: (1 if _is_promoted(e) else 0, int(e.get("count") or 0), float(e.get("last_seen") or 0.0)),
                reverse=True,
            )[:MAX_ENTRIES]
            self._entries = {e["src"]: e for e in ranked}
        parent = os.path.dirname(os.path.abspath(self.path))
        os.makedirs(parent, exist_ok=True)
        tmp = self.path + ".tmp"
        payload = {
            "version": 1,
            "entries": sorted(
                self._entries.values(),
                key=lambda e: (1 if _is_promoted(e) else 0, int(e.get("count") or 0), float(e.get("last_seen") or 0.0)),
                reverse=True,
            ),
        }
        with open(tmp, "w", encoding="utf-8", newline="\n") as f:
            json.dump(payload, f, ensure_ascii=False, indent=2)
            f.write("\n")
        os.replace(tmp, self.path)
        try:
            self._mtime = os.stat(self.path).st_mtime
        except OSError:
            pass
        self._version += 1

    def learn_from_pair(
        self,
        src: str,
        dst: str,
        source: str = "cloud",
        protected_terms: tuple[str, ...] | list[str] = (),
        manual_sources: tuple[str, ...] | list[str] = (),
    ) -> list[tuple[str, str]]:
        candidates = extract_candidates(src, dst, source=source, protected_terms=protected_terms)
        if not candidates:
            return []
        manual_keys = {m.strip().casefold() for m in manual_sources if m and m.strip()}
        now = time.time()
        updated: list[tuple[str, str]] = []
        with self._lock:
            self._load_locked()
            dirty = False
            for s, d in candidates:
                if s.casefold() in manual_keys:
                    continue
                cur = self._entries.get(s)
                if cur is None:
                    self._entries[s] = {
                        "src": s,
                        "dst": d,
                        "count": 1,
                        "source": source,
                        "user_verified": source == "user_edit",
                        "last_seen": now,
                    }
                    dirty = True
                    updated.append((s, d))
                elif cur["dst"] == d:
                    cur["count"] = int(cur.get("count") or 0) + 1
                    cur["last_seen"] = now
                    if source == "user_edit":
                        cur["user_verified"] = True
                        cur["source"] = "user_edit"
                    dirty = True
                    updated.append((s, d))
                elif source == "user_edit" or not cur.get("user_verified"):
                    # Explicit user edit or new consensus overrides older unverified guess.
                    if source == "user_edit" or int(cur.get("count") or 0) <= 1:
                        cur["dst"] = d
                        cur["count"] = 1
                        cur["source"] = source
                        cur["user_verified"] = source == "user_edit"
                        cur["last_seen"] = now
                        dirty = True
                        updated.append((s, d))
            if dirty:
                try:
                    self._save_locked()
                except Exception as exc:
                    self._note(f"[auto-learn] 保存失败: {exc}")
        return updated

    def active_rules(self) -> tuple[list[tuple[str, str]], list[str]]:
        """Return promoted (replacements, target_terms) for Layer 1 & ASR hints."""
        with self._lock:
            self._load_locked()
            repls: list[tuple[str, str]] = []
            targets: list[str] = []
            seen_t: set[str] = set()
            for e in self._entries.values():
                if not _is_promoted(e):
                    continue
                s = e["src"]
                d = e["dst"]
                repls.append((s, d))
                if d not in seen_t:
                    seen_t.add(d)
                    targets.append(d)
            return repls, targets

    def merge_into_preferences(self, prefs: tuple[list[str], list[tuple[str, str]], list[str], list[str]]):
        """Merge promoted auto-learned entries underneath explicit personal-words.txt."""
        hints, repls, protected, targets = prefs
        auto_repls, auto_targets = self.active_rules()
        if not auto_repls and not auto_targets:
            return prefs
        manual_src = {s.casefold() for s, _ in repls}
        prot_set = {p.casefold() for p in protected}
        merged_repls = list(repls)
        for s, d in auto_repls:
            sl = s.casefold()
            if sl in manual_src or sl in prot_set or d.casefold() in prot_set:
                continue
            merged_repls.append((s, d))
            manual_src.add(sl)
        merged_targets = list(targets)
        seen_t = set(merged_targets)
        merged_hints = list(hints)
        seen_h = set(merged_hints)
        for d in auto_targets:
            if d.casefold() in prot_set:
                continue
            if d not in seen_t:
                merged_targets.append(d)
                seen_t.add(d)
            if d not in seen_h:
                merged_hints.append(d)
                seen_h.add(d)
        return (merged_hints, merged_repls, protected, merged_targets)

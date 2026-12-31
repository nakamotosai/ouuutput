# -*- coding: utf-8 -*-
"""Asynchronous clause-level semantic rewriter for streaming voice dictation.

Supports three hot-switchable modes:
  - off:   no LLM rewrite (Layer 1 pinyin hotword correction still runs in <1ms)
  - local: offline CPU llama-server hosting chinese-text-correction-1.5b.Q4_K_M.gguf
  - cloud: OpenAI-compatible (/v1/chat/completions) or Anthropic (/v1/messages) API

Design invariants:
  - Never blocks audio capture or live partial rendering.
  - Only rewrites completed clauses (punctuation-delimited), paused tails (>=0.35s),
    or final text on finish() within a hard timeout.
  - Every LLM output passes pinyin_fuzzy.filter_rewrite() so hallucinations, refusals,
    word deletions, and numeric/symbol corruptions are rolled back before display.
  - Never emits protocol error JSON (failures degrade cleanly to unrewritten text).
"""
from __future__ import annotations

import collections
import http.client
import json
import os
import queue
import re
import shlex
import socket
import ssl
import subprocess
import sys
import threading
import time
import urllib.parse

import pinyin_fuzzy

NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
BELOW_NORMAL = 0x0000_4000
_CLAUSE_SPLIT_RE = re.compile(r"([^，。？！；：,?!;]+[，。？！；：,?!;]+)")
_CJK_OR_ALNUM_RE = re.compile(r"[\u4e00-\u9fffA-Za-z0-9]")

DEFAULT_LOCAL_MODEL_REL = os.path.join("models", "rewrite", "chinese-text-correction-1.5b.Q4_K_M.gguf")
DEFAULT_LOCAL_SERVER_CANDIDATES = (
    os.path.join("tools", "llama-server.exe"),
    r"F:\Tools\llama-embed\bin\llama-server.exe",
)

CLOUD_SYSTEM_PROMPT = (
    "你是中文/中英混说语音输入法的实时同音纠错器。输入是离线 ASR 对口述内容的识别草稿，可能存在词级同音或近音误识。\n"
    "规则：\n"
    "1. 只修复明显不合语境的同音/近音错别字、明显「在/再、的/地/得」错误，以及音译英文专名；\n"
    "2. 保留原句语序、口语风格、数字、符号和中英术语，绝不删减实词、绝不回答问题、绝不扩写或解释；\n"
    "3. 如果没有明显错误，原样输出原文；只输出修正后的文本本身。"
)


def split_clauses(text: str) -> tuple[list[str], str]:
    """Split text into punctuation-terminated clauses plus the active trailing fragment."""
    if not text:
        return [], ""
    parts: list[str] = []
    pos = 0
    for m in _CLAUSE_SPLIT_RE.finditer(text):
        parts.append(m.group(1))
        pos = m.end()
    return parts, text[pos:]


def _lex_len(s: str) -> int:
    return len(_CJK_OR_ALNUM_RE.findall(s))


def _pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _default_root() -> str:
    return os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def find_local_paths(model_path: str = "", server_path: str = "") -> tuple[str, str]:
    root = _default_root()
    mdl = model_path.strip() if model_path else ""
    if not mdl:
        cand = os.path.join(root, DEFAULT_LOCAL_MODEL_REL)
        if os.path.isfile(cand):
            mdl = cand
    srv = server_path.strip() if server_path else ""
    if not srv:
        for rel in DEFAULT_LOCAL_SERVER_CANDIDATES:
            cand = rel if os.path.isabs(rel) else os.path.join(root, rel)
            if os.path.isfile(cand):
                srv = cand
                break
    return mdl, srv


class _KeepAliveClient:
    """Thread-owned persistent HTTP/HTTPS client with one transparent reconnect retry."""

    def __init__(self, url: str, timeout: float):
        self.url = url
        self.parsed = urllib.parse.urlparse(url)
        self.timeout = timeout
        self.conn: http.client.HTTPConnection | None = None
        self.path = self.parsed.path or "/"
        if self.parsed.query:
            self.path += "?" + self.parsed.query

    def close(self):
        if self.conn is not None:
            try:
                self.conn.close()
            except Exception:
                pass
            self.conn = None

    def _ensure_conn(self, timeout: float):
        if self.conn is not None:
            self.conn.timeout = timeout
            if self.conn.sock is not None:
                try:
                    self.conn.sock.settimeout(timeout)
                except Exception:
                    pass
            return self.conn
        host = self.parsed.hostname or "127.0.0.1"
        if self.parsed.scheme == "https":
            port = self.parsed.port or 443
            ctx = ssl.create_default_context()
            self.conn = http.client.HTTPSConnection(host, port, timeout=timeout, context=ctx)
        else:
            port = self.parsed.port or 80
            self.conn = http.client.HTTPConnection(host, port, timeout=timeout)
        return self.conn

    def post_json(self, payload: dict, headers: dict, timeout: float | None = None) -> dict:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        req_headers = {"Content-Type": "application/json", "Connection": "keep-alive"}
        req_headers.update(headers)
        t = self.timeout if timeout is None else timeout
        last_err: Exception | None = None
        for attempt in range(2):
            try:
                conn = self._ensure_conn(t)
                conn.request("POST", self.path, body=body, headers=req_headers)
                resp = conn.getresponse()
                raw = resp.read()
                if resp.status >= 400:
                    raise RuntimeError(f"HTTP {resp.status}: {raw[:200].decode('utf-8', 'replace')}")
                return json.loads(raw.decode("utf-8"))
            except Exception as exc:
                last_err = exc
                self.close()
                if attempt == 0 and isinstance(exc, (http.client.HTTPException, OSError)):
                    continue
                raise
        raise last_err or RuntimeError("request failed")


class SemanticRewriter:
    """Streaming clause-level rewriter with hot-switchable off/local/cloud backends."""

    def __init__(
        self,
        mode: str = "off",
        local_model: str = "",
        local_server: str = "",
        local_threads: int = 4,
        cloud_url: str = "",
        cloud_model: str = "",
        cloud_key_env: str = "OUUUTPUT_REWRITE_API_KEY",
        cloud_key_cmd: str = "",
        cloud_api_key: str = "",
        note_fn=None,
        on_update=None,
        on_learned=None,
    ):
        self._note = note_fn or (lambda msg: print(msg, file=sys.stderr, flush=True))
        self._on_update = on_update
        self._on_learned = on_learned
        self._lock = threading.Lock()
        self._done_cv = threading.Condition(self._lock)

        self._local_model = local_model
        self._local_server = local_server
        self._local_threads = max(2, min(8, int(local_threads or 4)))
        self._cloud_url = cloud_url.strip()
        self._cloud_model = cloud_model.strip()
        self._cloud_key_env = (cloud_key_env or "OUUUTPUT_REWRITE_API_KEY").strip()
        self._cloud_key_cmd = cloud_key_cmd.strip()
        self._cloud_api_key_cfg = cloud_api_key.strip()
        self._cloud_key_cached = ""
        self._cloud_key_fetched_at = 0.0

        self._mode = self._norm_mode(mode)
        self._turn_id = 0
        self._finished = False
        self._personal_targets: tuple[str, ...] = ()
        self._targets_sig = ""
        self._protected_terms: tuple[str, ...] = ()
        self._recent_context: collections.deque[str] = collections.deque(maxlen=3)
        self._cache: collections.OrderedDict[tuple[str, str, str], str] = collections.OrderedDict()
        self._inflight: set[tuple[str, str, str]] = set()
        self._latest_raw = ""
        self._last_clause_submit_text = ""
        self._last_pause_submit_at = 0.0
        self._backoff_until = 0.0
        self._last_warn_sig = ""
        self._last_warn_at = 0.0

        self._proc: subprocess.Popen | None = None
        self._local_port = 0
        self._local_client: _KeepAliveClient | None = None
        self._cloud_client: _KeepAliveClient | None = None
        self._local_boot_lock = threading.Lock()
        self._stopping = False

        self._jobs: queue.Queue = queue.Queue()
        self._worker = threading.Thread(target=self._run_worker, name="ouuutput-rewriter", daemon=True)
        self._worker.start()

        if self._mode == "local":
            self._schedule_warmup()

    @staticmethod
    def _norm_mode(mode: str) -> str:
        m = (mode or "off").strip().lower()
        return m if m in ("off", "local", "cloud") else "off"

    def _warn(self, sig: str, msg: str):
        now = time.monotonic()
        if sig == self._last_warn_sig and now - self._last_warn_at < 30.0:
            return
        self._last_warn_sig = sig
        self._last_warn_at = now
        try:
            self._note(msg)
        except Exception:
            pass

    @property
    def mode(self) -> str:
        with self._lock:
            return self._mode

    def set_mode(self, mode: str) -> str:
        new_mode = self._norm_mode(mode)
        with self._lock:
            prev = self._mode
            self._mode = new_mode
            self._backoff_until = 0.0
            self._inflight.clear()
            self._done_cv.notify_all()
        if new_mode == "local" and prev != "local":
            self._schedule_warmup()
        elif new_mode != "local" and prev == "local":
            # Release local llama-server memory/CPU asynchronously so tray switch feels instant.
            threading.Thread(target=self._stop_local_server, daemon=True).start()
        return new_mode

    def configure_cloud(self, url: str = "", model: str = "", key_env: str = "", key_cmd: str = "", api_key: str = ""):
        with self._lock:
            if url:
                if url.strip() != self._cloud_url:
                    if self._cloud_client:
                        self._cloud_client.close()
                        self._cloud_client = None
                self._cloud_url = url.strip()
            if model:
                self._cloud_model = model.strip()
            if key_env:
                self._cloud_key_env = key_env.strip()
            if key_cmd:
                self._cloud_key_cmd = key_cmd.strip()
                self._cloud_key_cached = ""
            if api_key:
                self._cloud_api_key_cfg = api_key.strip()
            self._backoff_until = 0.0

    def record_context(self, text: str):
        t = (text or "").strip()
        if t and len(t) >= 2:
            with self._lock:
                self._recent_context.append(t[-120:])

    def _context_text_locked(self) -> str:
        joined = " ".join(self._recent_context).strip()
        return joined[-180:] if len(joined) > 180 else joined

    def reset_turn(self, personal_targets: tuple[str, ...] = (), protected_terms: tuple[str, ...] = ()) -> int:
        sig = "|".join(personal_targets[:40])
        with self._lock:
            self._turn_id += 1
            self._finished = False
            self._personal_targets = tuple(personal_targets)
            self._protected_terms = tuple(protected_terms)
            self._targets_sig = sig
            self._latest_raw = ""
            self._last_clause_submit_text = ""
            self._last_pause_submit_at = 0.0
            self._done_cv.notify_all()
            return self._turn_id

    def _schedule_warmup(self):
        self._jobs.put(("warmup", None))

    def _cache_key(self, mode: str, text: str, sig: str) -> tuple[str, str, str]:
        return (mode, sig, text)

    def _put_cache(self, key: tuple[str, str, str], value: str):
        self._cache[key] = value
        self._cache.move_to_end(key)
        while len(self._cache) > 256:
            self._cache.popitem(last=False)

    def _protected_spans(self, text: str, protected_terms: tuple[str, ...]) -> list[tuple[int, int]]:
        if not protected_terms or not text:
            return []
        spans: list[tuple[int, int]] = []
        low = text.casefold()
        for term in protected_terms:
            t = term.strip()
            if not t:
                continue
            tl = t.casefold()
            start = 0
            while True:
                idx = low.find(tl, start)
                if idx < 0:
                    break
                spans.append((idx, idx + len(t)))
                start = idx + len(t)
        return spans

    def apply_cached(self, text: str) -> str:
        """Assemble text using any already-completed clause rewrites without blocking."""
        if not text:
            return text
        with self._lock:
            mode = self._mode
            if mode == "off":
                return text
            sig = self._targets_sig
            self._latest_raw = text
            clauses, tail = split_clauses(text)
            out_parts = []
            for cl in clauses:
                val = self._cache.get(self._cache_key(mode, cl, sig))
                out_parts.append(val if val is not None else cl)
            if tail:
                tval = self._cache.get(self._cache_key(mode, tail, sig))
                out_parts.append(tval if tval is not None else tail)
            return "".join(out_parts)

    def observe(self, text: str, idle_sec: float = 0.0):
        """Submit completed clauses immediately and paused active tails (>=0.35s) asynchronously."""
        if not text:
            return
        now = time.monotonic()
        with self._lock:
            mode = self._mode
            if mode == "off" or self._finished or now < self._backoff_until:
                return
            turn_id = self._turn_id
            sig = self._targets_sig
            targets = self._personal_targets
            protected = self._protected_terms
            self._latest_raw = text
            clauses, tail = split_clauses(text)

            for cl in clauses:
                if _lex_len(cl) < 2:
                    continue
                k = self._cache_key(mode, cl, sig)
                if k not in self._cache and k not in self._inflight:
                    self._inflight.add(k)
                    self._jobs.put(("rewrite", (turn_id, mode, cl, sig, targets, protected, False)))

            # Live pause polish: if the user pauses mid-utterance for >=350ms,
            # rewrite the active tail in the background before they release the key.
            if (
                tail
                and idle_sec >= 0.35
                and _lex_len(tail) >= 4
                and (tail != self._last_clause_submit_text or now - self._last_pause_submit_at >= 1.5)
            ):
                k = self._cache_key(mode, tail, sig)
                if k not in self._cache and k not in self._inflight:
                    self._inflight.add(k)
                    self._last_clause_submit_text = tail
                    self._last_pause_submit_at = now
                    self._jobs.put(("rewrite", (turn_id, mode, tail, sig, targets, protected, False)))

    def finish_rewrite(self, text: str, timeout_ms: int | None = None) -> tuple[str, float, bool]:
        """Never stall key release for a brand-new LLM call.

        - Applies all already-cached clauses immediately (0ms).
        - If a clause rewrite is already in-flight from mid-utterance, waits up to
          a short grace window (default: 180ms local / 300ms cloud).
        - Uncached trailing clauses are dispatched asynchronously in `learn_only` mode
          so future utterances benefit via auto-learned.json without slowing delivery.
        """
        if not text:
            return text, 0.0, False
        t0 = time.perf_counter()
        with self._lock:
            mode = self._mode
            if mode == "off" or time.monotonic() < self._backoff_until:
                self._finished = True
                return text, 0.0, False
            turn_id = self._turn_id
            sig = self._targets_sig
            targets = self._personal_targets
            protected = self._protected_terms
            self._latest_raw = text
            self._finished = True

            clauses, tail = split_clauses(text)
            segments = list(clauses)
            if tail:
                segments.append(tail)
            inflight_keys: list[tuple[str, str, str]] = []
            for seg in segments:
                if _lex_len(seg) < (2 if len(segments) > 1 else 4):
                    continue
                k = self._cache_key(mode, seg, sig)
                if k in self._cache:
                    continue
                if k in self._inflight:
                    inflight_keys.append(k)
                elif self._on_learned is not None:
                    self._inflight.add(k)
                    self._jobs.put(("rewrite", (turn_id, mode, seg, sig, targets, protected, True)))

            if inflight_keys:
                if timeout_ms is None:
                    timeout_ms = 300 if mode == "cloud" else 180
                if timeout_ms > 0:
                    deadline = time.monotonic() + (timeout_ms / 1000.0)
                    while True:
                        if all(k in self._cache or k not in self._inflight for k in inflight_keys):
                            break
                        rem = deadline - time.monotonic()
                        if rem <= 0:
                            break
                        self._done_cv.wait(timeout=rem)

            out_parts = []
            changed = False
            for seg in segments:
                val = self._cache.get(self._cache_key(mode, seg, sig))
                if val is not None:
                    out_parts.append(val)
                    if val != seg:
                        changed = True
                else:
                    out_parts.append(seg)
            return "".join(out_parts), (time.perf_counter() - t0) * 1000.0, changed

    def _run_worker(self):
        while not self._stopping:
            try:
                kind, payload = self._jobs.get(timeout=0.5)
            except queue.Empty:
                continue
            if kind == "stop":
                break
            if kind == "warmup":
                with self._lock:
                    want_local = self._mode == "local"
                if want_local:
                    self._ensure_local_server()
                continue
            if kind != "rewrite":
                continue

            turn_id, mode, seg, sig, targets, protected, learn_only = payload
            k = self._cache_key(mode, seg, sig)

            with self._lock:
                cur_mode = self._mode
                cur_turn = self._turn_id
                ctx_text = self._context_text_locked()
                is_stale = (mode != cur_mode) or (not learn_only and turn_id != cur_turn)
                if is_stale:
                    self._inflight.discard(k)
                    self._done_cv.notify_all()
                    continue

            rewritten = seg
            ok = False
            try:
                if mode == "local":
                    raw_out = self._call_local(seg)
                    if raw_out is not None:
                        spans = self._protected_spans(seg, protected)
                        rewritten = pinyin_fuzzy.filter_rewrite(
                            seg, raw_out,
                            allow_ascii_swap=False,
                            personal_targets=targets,
                            protected_spans=spans,
                        )
                        ok = True
                elif mode == "cloud":
                    raw_out = self._call_cloud(seg, targets, ctx_text)
                    if raw_out is not None:
                        spans = self._protected_spans(seg, protected)
                        rewritten = pinyin_fuzzy.filter_rewrite(
                            seg, raw_out,
                            allow_ascii_swap=True,
                            personal_targets=targets,
                            protected_spans=spans,
                        )
                        ok = True
            except Exception as exc:
                self._warn(f"rewrite:{mode}:{type(exc).__name__}", f"[rewrite] {mode} 暂不可用，本句自动回退原稿: {exc}")
                with self._lock:
                    self._backoff_until = time.monotonic() + 5.0

            notify_text = None
            notify_raw = ""
            with self._lock:
                if ok:
                    self._put_cache(k, rewritten)
                self._inflight.discard(k)
                self._done_cv.notify_all()
                if (
                    ok
                    and not learn_only
                    and rewritten != seg
                    and mode == self._mode
                    and turn_id == self._turn_id
                    and not self._finished
                    and self._latest_raw
                ):
                    notify_raw = self._latest_raw
                    clauses, tail = split_clauses(notify_raw)
                    parts = []
                    for cl in clauses:
                        v = self._cache.get(self._cache_key(mode, cl, self._targets_sig))
                        parts.append(v if v is not None else cl)
                    if tail:
                        tv = self._cache.get(self._cache_key(mode, tail, self._targets_sig))
                        parts.append(tv if tv is not None else tail)
                    notify_text = "".join(parts)

            if ok and rewritten != seg and self._on_learned is not None:
                try:
                    self._on_learned(seg, rewritten, mode, protected)
                except Exception:
                    pass

            if notify_text and self._on_update is not None:
                try:
                    self._on_update(turn_id, notify_raw, notify_text)
                except Exception:
                    pass

    # ------------------------------------------------------------------ local CPU GGUF
    def _ensure_local_server(self) -> bool:
        with self._local_boot_lock:
            if self._proc is not None and self._proc.poll() is None:
                return True
            mdl, srv = find_local_paths(self._local_model, self._local_server)
            if not mdl or not os.path.isfile(mdl):
                self._warn("local:nomodel", f"[rewrite] 未找到本地纠错模型，请放到 {DEFAULT_LOCAL_MODEL_REL}")
                return False
            if not srv or not os.path.isfile(srv):
                self._warn("local:nosrv", "[rewrite] 未找到 llama-server.exe，本地语义纠错暂未启动")
                return False
            port = _pick_free_port()
            cmd = [
                srv, "-m", mdl,
                "--host", "127.0.0.1", "--port", str(port),
                "-ngl", "0", "-t", str(self._local_threads), "-c", "512",
                "--no-webui", "--log-disable", "--parallel", "1",
            ]
            try:
                proc = subprocess.Popen(
                    cmd,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    stdin=subprocess.DEVNULL,
                    creationflags=NO_WINDOW | BELOW_NORMAL,
                )
            except Exception as exc:
                self._warn("local:spawn", f"[rewrite] 启动本地纠错服务失败: {exc}")
                return False
            deadline = time.monotonic() + 25.0
            healthy = False
            aborted = False
            while time.monotonic() < deadline and not self._stopping:
                with self._lock:
                    if self._mode != "local":
                        aborted = True
                        break
                if proc.poll() is not None:
                    break
                try:
                    hc = http.client.HTTPConnection("127.0.0.1", port, timeout=0.4)
                    hc.request("GET", "/health")
                    r = hc.getresponse()
                    r.read()
                    hc.close()
                    if r.status == 200:
                        healthy = True
                        break
                except Exception:
                    time.sleep(0.1)
            if not healthy:
                try:
                    proc.terminate()
                    proc.wait(timeout=2)
                except Exception:
                    try:
                        proc.kill()
                    except Exception:
                        pass
                if not aborted and not self._stopping:
                    self._warn("local:health", "[rewrite] 本地纠错服务未在 25 秒内就绪")
                return False
            with self._lock:
                still_local = (self._mode == "local") and not self._stopping
            if not still_local:
                try:
                    proc.terminate()
                    proc.wait(timeout=2)
                except Exception:
                    try:
                        proc.kill()
                    except Exception:
                        pass
                return False
            self._proc = proc
            self._local_port = port
            self._local_client = _KeepAliveClient(f"http://127.0.0.1:{port}/v1/chat/completions", timeout=3.0)
            self._note(f"[rewrite] 本地纠错服务已就绪 ({os.path.basename(mdl)}, CPU {self._local_threads}T, :{port})")
            return True

    def _stop_local_server(self):
        with self._local_boot_lock:
            if self._local_client is not None:
                self._local_client.close()
                self._local_client = None
            if self._proc is not None:
                try:
                    if self._proc.poll() is None:
                        self._proc.terminate()
                        self._proc.wait(timeout=2.5)
                except Exception:
                    try:
                        self._proc.kill()
                    except Exception:
                        pass
                self._proc = None
                self._local_port = 0

    def _call_local(self, clause: str) -> str | None:
        if not self._ensure_local_server() or self._local_client is None:
            return None
        payload = {
            "messages": [{"role": "user", "content": f"文本纠错：\n{clause}"}],
            "temperature": 0.0,
            "max_tokens": min(96, max(24, len(clause) * 2 + 12)),
            "cache_prompt": True,
        }
        data = self._local_client.post_json(payload, {}, timeout=2.5)
        choices = data.get("choices") or []
        if not choices:
            return None
        return ((choices[0].get("message") or {}).get("content") or "").strip()

    # ------------------------------------------------------------------ cloud fast API
    def _resolve_cloud_key(self) -> str:
        if self._cloud_api_key_cfg:
            return self._cloud_api_key_cfg
        env_v = os.environ.get(self._cloud_key_env, "").strip()
        if env_v:
            return env_v
        if self._cloud_key_cached and time.monotonic() - self._cloud_key_fetched_at < 300.0:
            return self._cloud_key_cached
        if self._cloud_key_cmd:
            try:
                args = shlex.split(self._cloud_key_cmd, posix=False)
                out = subprocess.check_output(
                    args,
                    text=True,
                    stderr=subprocess.DEVNULL,
                    timeout=3.0,
                    creationflags=NO_WINDOW,
                ).strip()
                if out:
                    self._cloud_key_cached = out
                    self._cloud_key_fetched_at = time.monotonic()
                    return out
            except Exception as exc:
                self._warn("cloud:keycmd", f"[rewrite] 读取云端密钥命令失败: {exc}")
        return ""

    def _call_cloud(self, clause: str, targets: tuple[str, ...], ctx_text: str = "") -> str | None:
        if not self._cloud_url or not self._cloud_model:
            self._warn("cloud:nocfg", "[rewrite] 未配置 rewrite_cloud_url / rewrite_cloud_model，云端纠错暂未启用")
            return None
        key = self._resolve_cloud_key()
        if not key:
            self._warn("cloud:nokey", f"[rewrite] 未找到云端 API 密钥（环境变量 {self._cloud_key_env} 或配置项）")
            return None
        if self._cloud_client is None:
            self._cloud_client = _KeepAliveClient(self._cloud_url, timeout=2.5)

        sys_prompt = CLOUD_SYSTEM_PROMPT
        if ctx_text:
            sys_prompt += "\n前文语境（仅用于推断同音词，不要输出前文）：" + ctx_text
        hint_terms = [t.strip() for t in targets[:30] if t and t.strip()]
        if hint_terms:
            sys_prompt += "\n用户常用词表（命中同音时优先采用）：" + "、".join(hint_terms)

        is_anthropic = self._cloud_url.rstrip("/").endswith("/messages")
        if is_anthropic:
            payload = {
                "model": self._cloud_model,
                "max_tokens": min(140, max(48, len(clause) * 3 + 20)),
                "temperature": 0.0,
                "system": sys_prompt,
                "messages": [{"role": "user", "content": clause}],
            }
            headers = {"x-api-key": key, "anthropic-version": "2023-06-01"}
        else:
            payload = {
                "model": self._cloud_model,
                "max_tokens": min(140, max(48, len(clause) * 3 + 20)),
                "temperature": 0.0,
                "messages": [
                    {"role": "system", "content": sys_prompt},
                    {"role": "user", "content": clause},
                ],
            }
            if "qwen" in self._cloud_model.lower():
                payload["reasoning_effort"] = "none"
            headers = {"Authorization": f"Bearer {key}", "User-Agent": "ouuutput/1.0"}

        data = self._cloud_client.post_json(payload, headers, timeout=2.5)
        if is_anthropic:
            blocks = data.get("content") or []
            return "".join(b.get("text", "") for b in blocks if b.get("type") == "text").strip()
        choices = data.get("choices") or []
        if not choices:
            return None
        return ((choices[0].get("message") or {}).get("content") or "").strip()

    def close(self):
        self._stopping = True
        with self._lock:
            self._finished = True
            self._done_cv.notify_all()
        self._jobs.put(("stop", None))
        try:
            self._worker.join(timeout=1.5)
        except Exception:
            pass
        if self._cloud_client is not None:
            self._cloud_client.close()
            self._cloud_client = None
        self._stop_local_server()

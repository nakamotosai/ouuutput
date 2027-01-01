"""Chromium (`Chrome_WidgetWin_1`) real E2E regression for Tier 2 post-rewrite.

Launches an isolated Edge/Chrome window inside a private Win32 desktop (`hdesk`)
with a clean temporary `--user-data-dir` bound to a Win32 Job Object, runs the real
`ouuutput.exe` binary against both a ProseMirror-style `contenteditable`
(`MutationObserver` + `input` order log) and a `<textarea>`, and verifies:
  1. Long mid-sentence replacement (`bs=20, ins=20`) without WM_CHAR/VK_BACK
     queue reordering, duplicated wrong+right text, or trailing character loss.
  2. Mixed ASCII + CJK length-changing rewrite and one-click revert.
  3. Periodic JS main-thread contention during rewrite.
  4. Sentence-initial replacement (`bs=16, ins=17`) in `<textarea>`.
"""

import base64
import ctypes
import ctypes.wintypes as wt
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.request
import wave
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "tools"))
import hdesk  # noqa: E402

DESKTOP = "SAI-ChromiumPostRewrite"
NS = f"ouuutput-chromium-post-rewrite-{os.getpid()}"

u32 = ctypes.WinDLL("user32", use_last_error=True)
k32 = ctypes.WinDLL("kernel32", use_last_error=True)

u32.GetClassNameW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
u32.EnumDesktopWindows.argtypes = [
    wt.HANDLE,
    ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM),
    wt.LPARAM,
]
u32.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
u32.GetWindowThreadProcessId.restype = wt.DWORD
u32.IsWindowVisible.argtypes = [wt.HWND]
u32.IsWindowVisible.restype = wt.BOOL

JobObjectBasicProcessIdList = 3
JobObjectExtendedLimitInformation = 9
JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x00002000


class IO_COUNTERS(ctypes.Structure):
    _fields_ = [
        ("ReadOperationCount", ctypes.c_uint64),
        ("WriteOperationCount", ctypes.c_uint64),
        ("OtherOperationCount", ctypes.c_uint64),
        ("ReadTransferCount", ctypes.c_uint64),
        ("WriteTransferCount", ctypes.c_uint64),
        ("OtherTransferCount", ctypes.c_uint64),
    ]


class JOBOBJECT_BASIC_LIMIT_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("PerProcessUserTimeLimit", ctypes.c_int64),
        ("PerJobUserTimeLimit", ctypes.c_int64),
        ("LimitFlags", wt.DWORD),
        ("MinimumWorkingSetSize", ctypes.c_size_t),
        ("MaximumWorkingSetSize", ctypes.c_size_t),
        ("ActiveProcessLimit", wt.DWORD),
        ("Affinity", ctypes.c_size_t),
        ("PriorityClass", wt.DWORD),
        ("SchedulingClass", wt.DWORD),
    ]


class JOBOBJECT_EXTENDED_LIMIT_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("BasicLimitInformation", JOBOBJECT_BASIC_LIMIT_INFORMATION),
        ("IoInfo", IO_COUNTERS),
        ("ProcessMemoryLimit", ctypes.c_size_t),
        ("JobMemoryLimit", ctypes.c_size_t),
        ("PeakProcessMemoryUsed", ctypes.c_size_t),
        ("PeakJobMemoryUsed", ctypes.c_size_t),
    ]


k32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wt.LPCWSTR]
k32.CreateJobObjectW.restype = wt.HANDLE
k32.SetInformationJobObject.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD]
k32.SetInformationJobObject.restype = wt.BOOL
k32.QueryInformationJobObject.argtypes = [
    wt.HANDLE,
    ctypes.c_int,
    ctypes.c_void_p,
    wt.DWORD,
    ctypes.POINTER(wt.DWORD),
]
k32.QueryInformationJobObject.restype = wt.BOOL
k32.AssignProcessToJobObject.argtypes = [wt.HANDLE, wt.HANDLE]
k32.AssignProcessToJobObject.restype = wt.BOOL
k32.TerminateJobObject.argtypes = [wt.HANDLE, wt.UINT]
k32.TerminateJobObject.restype = wt.BOOL

BROWSER_CANDIDATES = [
    Path(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
    Path(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
    Path(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
    Path(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"),
]


def find_browser() -> Path | None:
    for p in BROWSER_CANDIDATES:
        if p.exists():
            return p
    return None


def find_ouuutput() -> Path:
    for p in [
        REPO / "target" / "release" / "ouuutput.exe",
        REPO / "target" / "x86_64-pc-windows-gnu" / "release" / "ouuutput.exe",
        REPO / "target" / "debug" / "ouuutput.exe",
        REPO / "target" / "x86_64-pc-windows-gnu" / "debug" / "ouuutput.exe",
    ]:
        if p.exists():
            return p
    raise FileNotFoundError("ouuutput.exe not built")


def make_wav(path: Path, seconds: float = 0.8) -> Path:
    n = int(16000 * seconds)
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(16000)
        w.writeframes(b"\x00\x00" * n)
    return path


def find_free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def create_kill_on_close_job() -> int:
    hjob = k32.CreateJobObjectW(None, None)
    if not hjob:
        raise OSError(f"CreateJobObjectW failed: err={ctypes.get_last_error()}")
    info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    ok = k32.SetInformationJobObject(
        hjob,
        JobObjectExtendedLimitInformation,
        ctypes.byref(info),
        ctypes.sizeof(info),
    )
    if not ok:
        err = ctypes.get_last_error()
        hdesk.close(hjob)
        raise OSError(f"SetInformationJobObject failed: err={err}")
    return hjob


def job_pids(hjob: int) -> set[int]:
    cap = 128
    buf = (ctypes.c_uint8 * (16 + cap * ctypes.sizeof(ctypes.c_size_t)))()
    ret = wt.DWORD(0)
    if not k32.QueryInformationJobObject(
        hjob, JobObjectBasicProcessIdList, buf, ctypes.sizeof(buf), ctypes.byref(ret)
    ):
        return set()
    assigned, count = struct.unpack_from("<II", bytes(buf[:8]))
    _ = assigned
    pids: set[int] = set()
    ptr_size = ctypes.sizeof(ctypes.c_size_t)
    fmt = "<Q" if ptr_size == 8 else "<I"
    for idx in range(count):
        off = 8 + idx * ptr_size
        if off + ptr_size <= len(buf):
            pids.add(struct.unpack_from(fmt, bytes(buf[off : off + ptr_size]))[0])
    return pids


def kill_by_udd_marker(exe_name: str, udd_name: str):
    # Fallback only for processes whose CommandLine literally references our unique temp UDD.
    ps = (
        f"Get-CimInstance Win32_Process -Filter \"Name = '{exe_name}'\" | "
        f"Where-Object {{ $_.CommandLine -and $_.CommandLine.Contains('{udd_name}') }} | "
        "ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }"
    )
    subprocess.run(
        ["powershell", "-NoProfile", "-Command", ps],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def cls_of(hwnd: int) -> str:
    b = ctypes.create_unicode_buffer(128)
    u32.GetClassNameW(hwnd, b, 128)
    return b.value


def find_chromium_top(desk_h: int, pids: set[int]) -> list[int]:
    tops: list[int] = []

    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def cb(h, lp):
        _ = lp
        pid = wt.DWORD(0)
        u32.GetWindowThreadProcessId(h, ctypes.byref(pid))
        if pid.value in pids and cls_of(h) == "Chrome_WidgetWin_1" and u32.IsWindowVisible(h):
            tops.append(int(h))
        return True

    u32.EnumDesktopWindows(desk_h, cb, 0)
    return tops


def ws_send_frame(s: socket.socket, opcode: int, payload: bytes):
    mask = os.urandom(4)
    hdr = bytearray([0x80 | (opcode & 0x0F)])
    if len(payload) < 126:
        hdr.append(0x80 | len(payload))
    elif len(payload) < 65536:
        hdr.append(0x80 | 126)
        hdr.extend(struct.pack("!H", len(payload)))
    else:
        hdr.append(0x80 | 127)
        hdr.extend(struct.pack("!Q", len(payload)))
    hdr.extend(mask)
    s.sendall(bytes(hdr) + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))


def recv_until(s: socket.socket, marker: bytes) -> tuple[bytes, bytes]:
    buf = bytearray()
    while True:
        idx = buf.find(marker)
        if idx != -1:
            end = idx + len(marker)
            return bytes(buf[:end]), bytes(buf[end:])
        chunk = s.recv(4096)
        if not chunk:
            raise ConnectionError("CDP HTTP handshake closed before header completion")
        buf.extend(chunk)


def recv_exact(s: socket.socket, buf: bytearray, n: int) -> bytes:
    while len(buf) < n:
        chunk = s.recv(4096)
        if not chunk:
            raise ConnectionError(f"CDP WebSocket closed prematurely (wanted {n}, had {len(buf)})")
        buf.extend(chunk)
    out = bytes(buf[:n])
    del buf[:n]
    return out


def cdp_eval(ws_url: str, expr: str):
    hostport, path = ws_url[5:].split("/", 1)
    host, port = hostport.split(":")
    with socket.create_connection((host, int(port)), timeout=5) as s:
        key = base64.b64encode(os.urandom(16)).decode()
        s.sendall(
            (
                f"GET /{path} HTTP/1.1\r\nHost: {hostport}\r\nUpgrade: websocket\r\n"
                f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ).encode()
        )
        _, rem = recv_until(s, b"\r\n\r\n")
        buf = bytearray(rem)
        msg = json.dumps(
            {
                "id": 1,
                "method": "Runtime.evaluate",
                "params": {"expression": expr, "returnByValue": True},
            }
        ).encode()
        ws_send_frame(s, 0x1, msg)
        frag = bytearray()
        while True:
            b0, b1 = recv_exact(s, buf, 2)
            fin = bool(b0 & 0x80)
            opcode = b0 & 0x0F
            plen = b1 & 0x7F
            if plen == 126:
                plen = struct.unpack("!H", recv_exact(s, buf, 2))[0]
            elif plen == 127:
                plen = struct.unpack("!Q", recv_exact(s, buf, 8))[0]
            if b1 & 0x80:
                mask = recv_exact(s, buf, 4)
                raw = bytearray(recv_exact(s, buf, plen))
                payload = bytes(b ^ mask[i % 4] for i, b in enumerate(raw))
            else:
                payload = recv_exact(s, buf, plen)
            if opcode == 0x8:
                raise ConnectionError("CDP WebSocket closed by browser")
            if opcode == 0x9:
                ws_send_frame(s, 0xA, payload)
                continue
            if opcode == 0xA:
                continue
            frag.extend(payload)
            if not fin:
                continue
            obj = json.loads(bytes(frag).decode("utf-8"))
            frag.clear()
            if obj.get("id") == 1:
                return obj.get("result", {}).get("result", {}).get("value")


HTML_HARNESS = """<!doctype html><html><body>
<div id="wrap"></div>
<script>
window.evlog = [];
window._jank = null;
window.setJank = (on) => {
  if (window._jank) { clearInterval(window._jank); window._jank = null; }
  if (on) {
    window._jank = setInterval(() => {
      const t0 = performance.now();
      while (performance.now() - t0 < 25) {}
    }, 35);
  }
};
window.setupPm = () => {
  window.evlog = [];
  window._mode = 'pm';
  const w = document.getElementById('wrap');
  w.innerHTML = '<div id="el" contenteditable="true" class="ProseMirror" style="width:680px;height:180px;border:1px solid #000"><p><br></p></div>';
  const el = document.getElementById('el');
  const obs = new MutationObserver(() => {
    const sel = window.getSelection();
    if (sel.rangeCount > 0) {
      window._lastOffset = sel.getRangeAt(0).endOffset;
    }
    const t0 = performance.now();
    while (performance.now() - t0 < 1.2) {}
  });
  obs.observe(el, { childList: true, subtree: true, characterData: true });
  el.addEventListener('input', e => {
    window.evlog.push(e.inputType && e.inputType.startsWith('delete') ? 'B' : 'C');
  });
  el.focus();
  const p = el.querySelector('p');
  const r = document.createRange();
  r.setStart(p, 0);
  r.collapse(true);
  const s = window.getSelection();
  s.removeAllRanges();
  s.addRange(r);
};
window.setupTextarea = () => {
  window.evlog = [];
  window._mode = 'ta';
  const w = document.getElementById('wrap');
  w.innerHTML = '<textarea id="ta" style="width:680px;height:180px"></textarea>';
  const ta = document.getElementById('ta');
  ta.addEventListener('input', e => {
    window.evlog.push(e.inputType && e.inputType.startsWith('delete') ? 'B' : 'C');
  });
  ta.focus();
};
window.getVal = () => {
  if (window._mode === 'ta') return document.getElementById('ta').value;
  return document.getElementById('el').innerText.replace(/\\n+$/g, '');
};
window.setupPm();
</script>
</body></html>"""


def run_ouuutput_case(
    ouuutput: Path,
    wav: Path,
    hwnd: int,
    ws_url: str,
    setup_js: str,
    tag: str,
    script: str,
    post_map: dict,
    *,
    post_delay_ms: int = 120,
    revert_after_ms: int = 0,
    settle_s: float = 4.5,
) -> dict:
    cdp_eval(ws_url, setup_js)
    time.sleep(0.08)

    tmp = Path(tempfile.mkdtemp(prefix=f"ouuutput-cr-{tag}-"))
    logdir = tmp / "logs"
    logdir.mkdir(exist_ok=True)
    event_log = tmp / "events.jsonl"
    saved_keys = [
        "OUUUTPUT_SINGLE_NS",
        "OUUUTPUT_DIAG_AUTOSTART",
        "OUUUTPUT_DIAG_TARGET_HWND",
        "OUUUTPUT_DIAG_REVERT_AFTER_MS",
        "FAKE_ASR_SCRIPT",
        "FAKE_ASR_SEQUENCED",
        "FAKE_ASR_POST_MAP",
        "FAKE_ASR_POST_DELAY_MS",
        "FAKE_ASR_IGNORE_CANCEL",
        "FAKE_ASR_EVENT_LOG",
    ]
    saved = {k: os.environ.get(k) for k in saved_keys}
    hp = hpt = epid = None
    try:
        os.environ["OUUUTPUT_SINGLE_NS"] = f"{NS}-{tag}"
        os.environ["OUUUTPUT_DIAG_AUTOSTART"] = "500"
        os.environ["OUUUTPUT_DIAG_TARGET_HWND"] = hex(hwnd)
        if revert_after_ms:
            os.environ["OUUUTPUT_DIAG_REVERT_AFTER_MS"] = str(revert_after_ms)
        else:
            os.environ.pop("OUUUTPUT_DIAG_REVERT_AFTER_MS", None)
        os.environ["FAKE_ASR_SCRIPT"] = script
        os.environ["FAKE_ASR_SEQUENCED"] = "1"
        os.environ["FAKE_ASR_POST_MAP"] = json.dumps(post_map, ensure_ascii=False)
        os.environ["FAKE_ASR_POST_DELAY_MS"] = str(post_delay_ms)
        os.environ["FAKE_ASR_IGNORE_CANCEL"] = "0"
        os.environ["FAKE_ASR_EVENT_LOG"] = str(event_log)

        cli = (
            f'run --script "{REPO / "tools" / "fake_asr_sidecar.py"}"'
            f' --python "{sys.executable}"'
            f' --feed "{wav}" --feed-restart'
            " --ime-wmchar on --no-leading-space --no-trailing-space --overlay-mode off --no-tray"
            " --tail-ms 60 --tail-quiet-ms 60 --tail-pad-ms 50"
            " --rewrite-mode cloud"
            " --rewrite-cloud-url https://127.0.0.1:1/v1/chat/completions"
            " --rewrite-cloud-model fake-model"
            " --post-rewrite auto"
            f' --log-dir "{logdir}"'
        )
        hp, hpt, epid = hdesk.launch(str(ouuutput), cli, DESKTOP)
        time.sleep(settle_s)
        val = cdp_eval(ws_url, "window.getVal()")
        ord_s = cdp_eval(ws_url, "window.evlog.join('')")
        logs = sorted(logdir.glob("ouuutput-*.log"))
        log_txt = logs[-1].read_text(encoding="utf-8", errors="replace") if logs else ""
        return {"text": val, "ord": ord_s, "log": log_txt}
    finally:
        if hp:
            hdesk.terminate(epid)
            hdesk.close(hpt)
            hdesk.close(hp)
        shutil.rmtree(tmp, ignore_errors=True)
        for k, v in saved.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v


def main() -> int:
    browser = find_browser()
    if not browser:
        msg = "No Edge/Chrome binary found"
        if "--require-browser" in sys.argv:
            print(f"[FAIL] {msg}")
            return 1
        print(f"[SKIP] {msg}")
        return 0

    ouuutput = find_ouuutput()
    print(f"Using binary: {ouuutput}")
    print(f"Using browser: {browser}")

    tmp_root = Path(tempfile.mkdtemp(prefix="ouuutput-chromium-suite-"))
    udd = tmp_root / "udd"
    udd.mkdir()
    html = tmp_root / "harness.html"
    html.write_text(HTML_HARNESS, encoding="utf-8")
    wav = make_wav(tmp_root / "silence.wav")

    port = find_free_port()
    exe_name = browser.name
    desk_h = hdesk.open_desktop(DESKTOP)
    hjob = create_kill_on_close_job()
    hp = ht = root_pid = None
    fails: list[str] = []

    def check(name: str, cond: bool, detail: str):
        print(f"[{'PASS' if cond else 'FAIL'}] {name}: {detail}")
        if not cond:
            fails.append(name)

    try:
        file_url = html.resolve().as_uri()
        args = (
            f'--user-data-dir="{udd}" --remote-debugging-port={port} '
            f'--no-first-run --no-default-browser-check --disable-gpu --disable-extensions '
            f'--app="{file_url}"'
        )
        hp, ht, root_pid = hdesk.launch(str(browser), args, DESKTOP)
        k32.AssignProcessToJobObject(hjob, hp)

        ws_url = None
        for _ in range(80):
            try:
                pages = json.loads(
                    urllib.request.urlopen(f"http://127.0.0.1:{port}/json", timeout=2).read().decode()
                )
                for p in pages:
                    if p.get("type") == "page" and "webSocketDebuggerUrl" in p:
                        ws_url = p["webSocketDebuggerUrl"]
                        break
                if ws_url:
                    break
            except Exception:
                pass
            time.sleep(0.2)
        if not ws_url:
            print("[FAIL] CDP WebSocket did not open")
            return 1

        hwnd = 0
        for _ in range(40):
            pids = job_pids(hjob) | ({root_pid} if root_pid else set())
            tops = find_chromium_top(desk_h, pids)
            if tops:
                hwnd = tops[0]
                break
            time.sleep(0.15)
        if not hwnd:
            print("[FAIL] Could not find Chrome_WidgetWin_1 HWND")
            return 1
        print(f"Target Chrome_WidgetWin_1 hwnd={hex(hwnd)}")

        # 1) ProseMirror synthetic mid-sentence replace (bs=20, ins=20), 3 consecutive passes
        repro_script = "w:250;p:请验证这段草稿的;w:150;f:请验证这段草稿的示例结果能否正确覆盖掉原先的末尾。:finish;w:400"
        post_repro = {
            "请验证这段草稿的示例结果能否正确覆盖掉原先的末尾。": {
                "text": "请验证这段文稿的示例结果能否正确覆盖掉原先的末尾。",
                "cloud_spans": [[5, 6]],
                "status": "ok",
            }
        }
        want_repro = "请验证这段文稿的示例结果能否正确覆盖掉原先的末尾。"
        want_ord = "B" * 20 + "C" * 20
        for idx in range(3):
            r = run_ouuutput_case(
                ouuutput, wav, hwnd, ws_url, "window.setJank(false);window.setupPm();",
                f"pm-repro-{idx}", repro_script, post_repro, settle_s=4.5,
            )
            check(
                f"ProseMirror synthetic replace #{idx+1} (bs=20,ins=20)",
                r["text"] == want_repro
                and r["ord"].endswith(want_ord)
                and "tier=tier2 status=patched bs=20 ins=20" in r["log"],
                f"text={r['text']!r} ord_tail={r['ord'][-45:]!r}",
            )

        # 2) ProseMirror with periodic JS main-thread jank
        r_jank = run_ouuutput_case(
            ouuutput, wav, hwnd, ws_url, "window.setupPm();window.setJank(true);",
            "pm-jank", repro_script, post_repro, settle_s=4.5,
        )
        check(
            "ProseMirror synthetic replace under JS main-thread contention",
            r_jank["text"] == want_repro
            and r_jank["ord"].endswith(want_ord)
            and "tier=tier2 status=patched bs=20 ins=20" in r_jank["log"],
            f"text={r_jank['text']!r} ord_tail={r_jank['ord'][-45:]!r}",
        )

        # 3) Mixed ASCII+CJK length-changing patch + one-click revert on ProseMirror
        mix_script = "w:250;p:这个API接口;w:150;f:这个API接口调用失败，你Claude看看。:finish;w:400"
        post_mix = {
            "这个API接口调用失败，你Claude看看。": {
                "text": "这个 API 接口调用成功，你Claude看看。",
                "cloud_spans": [[2, 13]],
                "status": "ok",
            }
        }
        r_rev = run_ouuutput_case(
            ouuutput, wav, hwnd, ws_url, "window.setJank(false);window.setupPm();",
            "pm-mix-revert", mix_script, post_mix, revert_after_ms=300, settle_s=5.0,
        )
        check(
            "ProseMirror mixed ASCII+CJK patch + revert",
            r_rev["text"] == "这个API接口调用失败，你Claude看看。"
            and "tier=tier2 status=patched" in r_rev["log"]
            and "tier=tier2 status=reverted" in r_rev["log"],
            f"text={r_rev['text']!r} patched={'tier=tier2 status=patched' in r_rev['log']} reverted={'tier=tier2 status=reverted' in r_rev['log']}",
        )

        # 4) <textarea> sentence-initial replace (bs=16, ins=17)
        head_script = "w:250;p:旧版插件，你Editor;w:150;f:旧版插件，你Editor得看看。:finish;w:400"
        post_head = {
            "旧版插件，你Editor得看看。": {
                "text": "新版插件，你Editor 得看看。",
                "cloud_spans": [[0, 1], [12, 13]],
                "status": "ok",
            }
        }
        r_ta = run_ouuutput_case(
            ouuutput, wav, hwnd, ws_url, "window.setJank(false);window.setupTextarea();",
            "ta-head", head_script, post_head, settle_s=4.5,
        )
        check(
            "Chromium <textarea> sentence-initial replace (bs=16,ins=17)",
            r_ta["text"] == "新版插件，你Editor 得看看。"
            and r_ta["ord"].endswith("B" * 16 + "C" * 17)
            and "tier=tier2 status=patched bs=16 ins=17" in r_ta["log"],
            f"text={r_ta['text']!r}",
        )

        print("\n" + ("ALL PASS" if not fails else f"FAILED: {', '.join(fails)}"))
        return 1 if fails else 0
    finally:
        if hjob:
            k32.TerminateJobObject(hjob, 1)
            hdesk.close(hjob)
        if hp:
            hdesk.terminate(root_pid)
            hdesk.close(hp)
        if ht:
            hdesk.close(ht)
        time.sleep(0.25)
        kill_by_udd_marker(exe_name, tmp_root.name)
        hdesk.close(desk_h)
        shutil.rmtree(tmp_root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())

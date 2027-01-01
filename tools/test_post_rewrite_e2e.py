# -*- coding: utf-8 -*-
"""Post-rewrite v3.2 end-to-end tests on a private Win32 desktop (invisible to user).

Covers real worker + real Win32 controls without synthesizing hotkeys:
  1. Tier 1 Unicode Edit: EM_SETSEL + EM_REPLACESEL + readback verify.
  2. Tier 1 RichEdit (RICHEDIT50W) with existing CRLF multi-line prefix.
  3. Tier 1 UNDO_REQUEST race: cancel_post_rewrite + ignore late post_rewrite + zero learn.
  4. Password box (ES_PASSWORD): zero rewrite_after_commit sent, zero trace.
  5. Tier 2 non-Edit custom Win32 window (WmChar): common-prefix backspace rewrite.
  6. Tier 2 budget exceeded (--post-rewrite-max-bs 2): 0 backspaces, HUD-only fallback.
  7. Tier 3 excluded process (--post-rewrite-exclude python.exe): HUD-only fallback.

Run:
    python tools/test_post_rewrite_e2e.py
"""
import ctypes
import ctypes.wintypes as wt
import json
import os
import pathlib
import shutil
import sys
import time
import wave

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import hdesk  # noqa: E402

REPO = pathlib.Path(__file__).resolve().parent.parent
DIRS = [
    "target-test/x86_64-pc-windows-gnu/release",
    "target-test/x86_64-pc-windows-gnu/debug",
    "target/x86_64-pc-windows-gnu/release",
    "target/release",
]
DESKTOP = "SAI-PostRewriteE2E"
NS = "ouuutput-postrewritetest"
ENV_KEYS = (
    "OUUUTPUT_SINGLE_NS",
    "OUUUTPUT_DIAG_AUTOSTART",
    "OUUUTPUT_DIAG_TARGET_HWND",
    "OUUUTPUT_DIAG_UNDO_AFTER_MS",
    "OUUUTPUT_DIAG_REVERT_AFTER_MS",
    "FAKE_ASR_SCRIPT",
    "FAKE_ASR_SEQUENCED",
    "FAKE_ASR_POST_MAP",
    "FAKE_ASR_POST_DELAY_MS",
    "FAKE_ASR_IGNORE_CANCEL",
    "FAKE_ASR_EVENT_LOG",
)


# ---------------- Host child process mode (runs on private desktop) ----------------
def run_host(kind: str, init_text: str, ready_file: str, out_file: str, life_ms: int):
    u32 = ctypes.WinDLL("user32", use_last_error=True)
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)

    WS_OVERLAPPEDWINDOW = 0x00CF0000
    WS_VISIBLE = 0x10000000
    WS_CHILD = 0x40000000
    ES_MULTILINE = 0x0004
    ES_PASSWORD = 0x0020
    WM_DESTROY = 0x0002
    WM_CHAR = 0x0102
    WM_KEYDOWN = 0x0100
    WM_GETTEXT = 0x000D
    WM_GETTEXTLENGTH = 0x000E
    WM_SETTEXT = 0x000C
    EM_SETSEL = 0x00B1
    VK_BACK = 0x08

    WNDPROC = ctypes.WINFUNCTYPE(ctypes.c_ssize_t, wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM)

    class WNDCLASSW(ctypes.Structure):
        _fields_ = [
            ("style", wt.UINT),
            ("lpfnWndProc", WNDPROC),
            ("cbClsExtra", ctypes.c_int),
            ("cbWndExtra", ctypes.c_int),
            ("hInstance", wt.HINSTANCE),
            ("hIcon", wt.HICON),
            ("hCursor", wt.HANDLE),
            ("hbrBackground", wt.HBRUSH),
            ("lpszMenuName", wt.LPCWSTR),
            ("lpszClassName", wt.LPCWSTR),
        ]

    class MSG(ctypes.Structure):
        _fields_ = [
            ("hwnd", wt.HWND),
            ("message", wt.UINT),
            ("wParam", wt.WPARAM),
            ("lParam", wt.LPARAM),
            ("time", wt.DWORD),
            ("pt", wt.POINT),
        ]

    u32.DefWindowProcW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
    u32.DefWindowProcW.restype = ctypes.c_ssize_t
    u32.CreateWindowExW.argtypes = [
        wt.DWORD, wt.LPCWSTR, wt.LPCWSTR, wt.DWORD,
        ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
        wt.HWND, wt.HMENU, wt.HINSTANCE, wt.LPVOID,
    ]
    u32.CreateWindowExW.restype = wt.HWND
    u32.SendMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
    u32.SendMessageW.restype = ctypes.c_ssize_t
    u32.RegisterClassW.argtypes = [ctypes.POINTER(WNDCLASSW)]
    u32.RegisterClassW.restype = wt.ATOM
    u32.PeekMessageW.argtypes = [ctypes.POINTER(MSG), wt.HWND, wt.UINT, wt.UINT, wt.UINT]
    u32.PeekMessageW.restype = wt.BOOL
    u32.TranslateMessage.argtypes = [ctypes.POINTER(MSG)]
    u32.DispatchMessageW.argtypes = [ctypes.POINTER(MSG)]
    k32.GetModuleHandleW.argtypes = [wt.LPCWSTR]
    k32.GetModuleHandleW.restype = wt.HMODULE

    hinst = k32.GetModuleHandleW(None)
    custom_buf = list(init_text)
    custom_bs_count = [0]

    def host_wndproc(hwnd, msg, wp, lp):
        if msg == WM_DESTROY:
            u32.PostQuitMessage(0)
            return 0
        return u32.DefWindowProcW(hwnd, msg, wp, lp)

    def custom_wndproc(hwnd, msg, wp, lp):
        if msg == WM_CHAR:
            ch = wp & 0xFFFF
            if ch >= 32:
                custom_buf.append(chr(ch))
            return 0
        if msg == WM_KEYDOWN:
            if (wp & 0xFFFF) == VK_BACK:
                custom_bs_count[0] += 1
                if custom_buf:
                    custom_buf.pop()
                return 0
        return u32.DefWindowProcW(hwnd, msg, wp, lp)

    host_cb = WNDPROC(host_wndproc)
    wc_host = WNDCLASSW()
    wc_host.lpfnWndProc = host_cb
    wc_host.hInstance = hinst
    wc_host.lpszClassName = "OuuutputPostHost"
    u32.RegisterClassW(ctypes.byref(wc_host))

    custom_cb = WNDPROC(custom_wndproc)
    wc_cust = WNDCLASSW()
    wc_cust.lpfnWndProc = custom_cb
    wc_cust.hInstance = hinst
    wc_cust.lpszClassName = "OuuutputCustomTier2"
    u32.RegisterClassW(ctypes.byref(wc_cust))

    parent = u32.CreateWindowExW(
        0, "OuuutputPostHost", "PostRewriteHost",
        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        40, 40, 500, 300, 0, 0, hinst, None,
    )
    if not parent:
        raise RuntimeError(f"CreateWindowEx parent failed: {ctypes.get_last_error()}")

    if kind == "edit":
        target = u32.CreateWindowExW(
            0, "Edit", "",
            WS_CHILD | WS_VISIBLE | ES_MULTILINE,
            10, 10, 460, 220, parent, 0, hinst, None,
        )
    elif kind == "password":
        target = u32.CreateWindowExW(
            0, "Edit", "",
            WS_CHILD | WS_VISIBLE | ES_PASSWORD,
            10, 10, 460, 40, parent, 0, hinst, None,
        )
    elif kind == "richedit":
        k32.LoadLibraryW.argtypes = [wt.LPCWSTR]
        k32.LoadLibraryW.restype = wt.HMODULE
        if not k32.LoadLibraryW("msftedit.dll"):
            raise RuntimeError("LoadLibraryW(msftedit.dll) failed")
        target = u32.CreateWindowExW(
            0, "RICHEDIT50W", "",
            WS_CHILD | WS_VISIBLE | ES_MULTILINE,
            10, 10, 460, 220, parent, 0, hinst, None,
        )
    elif kind == "custom":
        target = u32.CreateWindowExW(
            0, "OuuutputCustomTier2", "",
            WS_CHILD | WS_VISIBLE,
            10, 10, 460, 220, parent, 0, hinst, None,
        )
    else:
        raise ValueError(f"unknown kind: {kind}")

    if not target:
        raise RuntimeError(f"CreateWindowEx target({kind}) failed: {ctypes.get_last_error()}")

    if init_text and kind in ("edit", "richedit", "password"):
        buf = ctypes.create_unicode_buffer(init_text)
        u32.SendMessageW(target, WM_SETTEXT, 0, ctypes.addressof(buf))
        end_pos = len(init_text)
        u32.SendMessageW(target, EM_SETSEL, end_pos, end_pos)

    u32.SetForegroundWindow(parent)
    u32.SetFocus(target)

    pathlib.Path(ready_file).write_text(json.dumps({"hwnd": int(target), "kind": kind}), encoding="utf-8")

    def read_now():
        if kind == "custom":
            return {"text": "".join(custom_buf), "backspaces": custom_bs_count[0]}
        n = int(u32.SendMessageW(target, WM_GETTEXTLENGTH, 0, 0))
        b = ctypes.create_unicode_buffer(max(n + 8, 64))
        u32.SendMessageW(target, WM_GETTEXT, len(b), ctypes.addressof(b))
        return {"text": b.value, "backspaces": 0}

    msg = MSG()
    deadline = time.monotonic() + life_ms / 1000.0
    last_dump = 0.0
    while time.monotonic() < deadline:
        while u32.PeekMessageW(ctypes.byref(msg), 0, 0, 0, 1):
            u32.TranslateMessage(ctypes.byref(msg))
            u32.DispatchMessageW(ctypes.byref(msg))
        now = time.monotonic()
        if now - last_dump >= 0.05:
            last_dump = now
            try:
                tmp_out = out_file + ".tmp"
                pathlib.Path(tmp_out).write_text(json.dumps(read_now(), ensure_ascii=False), encoding="utf-8")
                os.replace(tmp_out, out_file)
            except Exception:
                pass
        time.sleep(0.01)
    pathlib.Path(out_file).write_text(json.dumps(read_now(), ensure_ascii=False), encoding="utf-8")


# ---------------- Driver ----------------
def find_ouuutput():
    for d in DIRS:
        p = REPO / d / "ouuutput.exe"
        if p.exists():
            return p
    print("FAIL: ouuutput.exe not built")
    sys.exit(2)


def make_wav(path: pathlib.Path):
    if path.exists():
        return path
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(16000)
        w.writeframes(b"\x00\x00" * 6400)
    return path


def run_case(
    ouuutput: pathlib.Path,
    wav: pathlib.Path,
    tag: str,
    kind: str,
    init_text: str,
    script: str,
    post_map: dict,
    post_delay_ms: int = 120,
    ignore_cancel: bool = False,
    undo_after_ms: int = 0,
    revert_after_ms: int = 0,
    extra_cli: str = "",
    settle_s: float = 5.5,
    host_life_ms: int = 18000,
):
    h = hdesk.open_desktop(DESKTOP)
    saved = {k: os.environ.get(k) for k in ENV_KEYS}
    hh = hp = hht = hpt = None
    hpid = epid = 0
    tmp = REPO / "tmp" / f"pr-e2e-{tag}-{os.getpid()}"
    tmp.mkdir(parents=True, exist_ok=True)
    ready_file = tmp / "host-ready.json"
    out_file = tmp / "host-out.json"
    event_log = tmp / "sidecar-events.jsonl"
    logdir = tmp / "logs"
    logdir.mkdir(exist_ok=True)

    try:
        init_hex = init_text.encode("utf-8").hex() if init_text else "-"
        host_args = (
            f'"{pathlib.Path(__file__).resolve()}" --host {kind}'
            f' --init-b64 {init_hex}'
            f' --ready "{ready_file}" --out "{out_file}" --life {host_life_ms}'
        )
        hh, hht, hpid = hdesk.launch(sys.executable, host_args, DESKTOP)

        t0 = time.monotonic()
        while time.monotonic() - t0 < 8.0 and not ready_file.exists():
            time.sleep(0.05)
        if not ready_file.exists():
            return {"ok": False, "err": "host did not signal ready"}
        hwnd = int(json.loads(ready_file.read_text(encoding="utf-8"))["hwnd"])

        os.environ["OUUUTPUT_SINGLE_NS"] = f"{NS}-{tag}"
        os.environ["OUUUTPUT_DIAG_AUTOSTART"] = "600"
        os.environ["OUUUTPUT_DIAG_TARGET_HWND"] = hex(hwnd)
        os.environ["FAKE_ASR_SCRIPT"] = script
        os.environ["FAKE_ASR_SEQUENCED"] = "1"
        os.environ["FAKE_ASR_POST_MAP"] = json.dumps(post_map, ensure_ascii=False)
        os.environ["FAKE_ASR_POST_DELAY_MS"] = str(post_delay_ms)
        os.environ["FAKE_ASR_IGNORE_CANCEL"] = "1" if ignore_cancel else "0"
        os.environ["FAKE_ASR_EVENT_LOG"] = str(event_log)
        if undo_after_ms:
            os.environ["OUUUTPUT_DIAG_UNDO_AFTER_MS"] = str(undo_after_ms)
        else:
            os.environ.pop("OUUUTPUT_DIAG_UNDO_AFTER_MS", None)
        if revert_after_ms:
            os.environ["OUUUTPUT_DIAG_REVERT_AFTER_MS"] = str(revert_after_ms)
        else:
            os.environ.pop("OUUUTPUT_DIAG_REVERT_AFTER_MS", None)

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
            + (f" {extra_cli}" if extra_cli else "")
        )
        hp, hpt, epid = hdesk.launch(str(ouuutput), cli, DESKTOP)
        time.sleep(settle_s)

        out = json.loads(out_file.read_text(encoding="utf-8")) if out_file.exists() else {"text": "", "backspaces": 0}
        events = []
        if event_log.exists():
            for line in event_log.read_text(encoding="utf-8").splitlines():
                if line.strip():
                    events.append(json.loads(line))
        logs = sorted(logdir.glob("ouuutput-*.log"))
        log_txt = logs[-1].read_text(encoding="utf-8", errors="replace") if logs else ""
        return {"ok": True, "text": out["text"], "backspaces": out.get("backspaces", 0), "events": events, "log": log_txt}
    finally:
        if hp:
            hdesk.terminate(epid)
            hdesk.close(hpt)
            hdesk.close(hp)
        if hh:
            hdesk.terminate(hpid)
            hdesk.close(hht)
            hdesk.close(hh)
        hdesk.close(h)
        if "--keep-tmp" not in sys.argv:
            shutil.rmtree(tmp, ignore_errors=True)
        for k, v in saved.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v


def main():
    if "--host" in sys.argv:
        i = sys.argv.index("--host")
        kind = sys.argv[i + 1]
        init_hex = sys.argv[sys.argv.index("--init-b64") + 1]
        init_text = bytes.fromhex(init_hex).decode("utf-8") if (init_hex and init_hex != "-") else ""
        ready_file = sys.argv[sys.argv.index("--ready") + 1]
        out_file = sys.argv[sys.argv.index("--out") + 1]
        life_ms = int(sys.argv[sys.argv.index("--life") + 1])
        run_host(kind, init_text, ready_file, out_file, life_ms)
        return 0

    ouuutput = find_ouuutput()
    print(f"Using binary: {ouuutput}")
    tmp = REPO / "tmp"
    tmp.mkdir(exist_ok=True)
    wav = make_wav(tmp / "post-rewrite-silence.wav")

    base_script = "w:250;p:测试流逝;w:150;f:测试流逝输出:finish;w:400"
    post_ok = {"测试流逝输出": {"text": "测试流式输出", "cloud_spans": [[2, 6]], "status": "ok"}}
    post_big = {"测试流逝输出": {"text": "测试完全不同", "cloud_spans": [[2, 6]], "status": "ok"}}

    fails = []

    def check(name, cond, detail):
        print(f"[{'PASS' if cond else 'FAIL'}] {name}: {detail}")
        if not cond:
            fails.append(name)

    # 1) Tier 1 standard Unicode Edit
    r1 = run_case(ouuutput, wav, "t1-edit", "edit", "", base_script, post_ok, post_delay_ms=120, settle_s=5.0)
    r1_resets = [e for e in r1.get("events", []) if e.get("cmd") == "reset"]
    check(
        "Tier 1 Unicode Edit EM_REPLACESEL",
        r1["ok"]
        and r1["text"] == "测试流式输出"
        and "tier=tier1 status=patched" in r1["log"]
        and any(e.get("sensitive") is False for e in r1_resets),
        f"text={r1.get('text')!r} has_log={'tier=tier1 status=patched' in r1.get('log', '')} resets={r1_resets}",
    )

    # 2) Tier 1 RichEdit with multi-line CRLF existing text
    r2 = run_case(
        ouuutput, wav, "t1-rich", "richedit", "第一行\r\n第二行",
        base_script, post_ok, post_delay_ms=120, settle_s=5.0,
    )
    norm_r2 = r2.get("text", "").replace("\r\n", "\n").replace("\r", "\n")
    check(
        "Tier 1 RichEdit CRLF EM_REPLACESEL",
        r2["ok"] and norm_r2 == "第一行\n第二行测试流式输出" and "tier=tier1 status=patched" in r2["log"],
        f"text={r2.get('text')!r} has_log={'tier=tier1 status=patched' in r2.get('log', '')}",
    )

    # 3) UNDO_REQUEST race: undo arrives before delayed post_rewrite; late response ignored; zero learn
    r3 = run_case(
        ouuutput, wav, "undo-race", "edit", "",
        base_script, post_ok, post_delay_ms=700, ignore_cancel=True, undo_after_ms=200, settle_s=5.5,
    )
    ev3 = r3.get("events", [])
    has_cancel = any(e.get("cmd") == "cancel_post_rewrite" for e in ev3)
    has_learn = any(e.get("cmd") == "learn" for e in ev3)
    check(
        "UNDO_REQUEST cancels post_rewrite & rejects late reply",
        r3["ok"] and r3["text"] == "" and has_cancel and not has_learn and "status=cancelled_undo" in r3["log"],
        f"text={r3.get('text')!r} cancel={has_cancel} learn={has_learn}",
    )

    # 4) Password box zero-network & zero-trace (including log redaction & reset.sensitive=True)
    r4 = run_case(ouuutput, wav, "pwd", "password", "", base_script, post_ok, post_delay_ms=100, settle_s=4.5)
    ev4 = r4.get("events", [])
    req4 = [e for e in ev4 if e.get("cmd") == "rewrite_after_commit"]
    resets4 = [e for e in ev4 if e.get("cmd") == "reset"]
    log4 = r4.get("log", "")
    log4_clean = ("测试流逝输出" not in log4) and ("[sensitive redacted" in log4)
    check(
        "Password box zero rewrite_after_commit & redacted log & sensitive reset",
        r4["ok"]
        and r4["text"] == "测试流逝输出"
        and len(req4) == 0
        and log4_clean
        and any(e.get("sensitive") is True for e in resets4),
        f"text={r4.get('text')!r} cloud_reqs={len(req4)} log_redacted={log4_clean} resets={resets4}",
    )

    # 5) Tier 2 custom non-Edit window (WmChar) within budget -> patched via common-prefix backspaces
    r5 = run_case(ouuutput, wav, "t2-ok", "custom", "", base_script, post_ok, post_delay_ms=120, settle_s=5.0)
    check(
        "Tier 2 WmChar common-prefix backspace rewrite",
        r5["ok"] and r5["text"] == "测试流式输出" and r5["backspaces"] == 3 and "tier=tier2 status=patched" in r5["log"],
        f"text={r5.get('text')!r} bs={r5.get('backspaces')} has_log={'tier=tier2 status=patched' in r5.get('log', '')}",
    )

    # 6) Tier 2 budget exceeded -> 0 backspaces, HUD-only fallback
    r6 = run_case(
        ouuutput, wav, "t2-budget", "custom", "",
        base_script, post_big, post_delay_ms=120, extra_cli="--post-rewrite-max-bs 2", settle_s=5.0,
    )
    check(
        "Tier 2 budget guard blocks blind backspace",
        r6["ok"] and r6["text"] == "测试流逝输出" and r6["backspaces"] == 0 and "tier=tier2 status=cancelled_budget" in r6["log"],
        f"text={r6.get('text')!r} bs={r6.get('backspaces')} has_log={'tier=tier2 status=cancelled_budget' in r6.get('log', '')}",
    )

    # 7) Tier 3 excluded process -> HUD-only fallback
    r7 = run_case(
        ouuutput, wav, "t3-excl", "custom", "",
        base_script, post_ok, post_delay_ms=120, extra_cli="--post-rewrite-exclude python.exe", settle_s=5.0,
    )
    check(
        "Tier 3 exclude list forces HUD-only",
        r7["ok"] and r7["text"] == "测试流逝输出" and r7["backspaces"] == 0 and "tier=tier3 status=hud_only" in r7["log"],
        f"text={r7.get('text')!r} bs={r7.get('backspaces')} has_log={'tier=tier3 status=hud_only' in r7.get('log', '')}",
    )

    # 8) Streaming mode (--stream => effective post_rewrite=off) on password box STILL marks reset.sensitive=True
    r8 = run_case(
        ouuutput, wav, "pwd-stream", "password", "",
        base_script, post_ok, post_delay_ms=100, extra_cli="--stream", settle_s=4.5,
    )
    ev8 = r8.get("events", [])
    req8 = [e for e in ev8 if e.get("cmd") == "rewrite_after_commit"]
    resets8 = [e for e in ev8 if e.get("cmd") == "reset"]
    log8 = r8.get("log", "")
    log8_clean = ("测试流逝输出" not in log8) and ("[sensitive redacted" in log8)
    check(
        "Streaming password box marks reset.sensitive=True & zero trace",
        r8["ok"]
        and len(req8) == 0
        and log8_clean
        and any(e.get("sensitive") is True for e in resets8),
        f"text={r8.get('text')!r} cloud_reqs={len(req8)} log_redacted={log8_clean} resets={resets8}",
    )

    # 9) Streaming mode + post_rewrite_private python.exe marks reset.sensitive=True & redacts log
    r9 = run_case(
        ouuutput, wav, "priv-stream", "custom", "",
        base_script, post_ok, post_delay_ms=100, extra_cli="--stream --post-rewrite-private python.exe", settle_s=4.5,
    )
    ev9 = r9.get("events", [])
    req9 = [e for e in ev9 if e.get("cmd") == "rewrite_after_commit"]
    resets9 = [e for e in ev9 if e.get("cmd") == "reset"]
    log9 = r9.get("log", "")
    log9_clean = ("测试流逝输出" not in log9) and ("[sensitive redacted" in log9)
    check(
        "Streaming post_rewrite_private marks reset.sensitive=True & zero trace",
        r9["ok"]
        and len(req9) == 0
        and log9_clean
        and any(e.get("sensitive") is True for e in resets9),
        f"text={r9.get('text')!r} cloud_reqs={len(req9)} log_redacted={log9_clean} resets={resets9}",
    )

    # 10) Password box destroyed BEFORE Final arrives STILL keeps latched sensitive=True (0 clipboard/log leak)
    r10 = run_case(
        ouuutput, wav, "pwd-closed", "password", "",
        base_script, post_ok, post_delay_ms=100, settle_s=4.5, host_life_ms=1800,
    )
    ev10 = r10.get("events", [])
    req10 = [e for e in ev10 if e.get("cmd") == "rewrite_after_commit"]
    log10 = r10.get("log", "")
    log10_clean = (
        ("测试流逝输出" not in log10)
        and ("[sensitive redacted" in log10)
        and ("copied=false sensitive=true" in log10)
    )
    check(
        "Destroyed password box keeps latched turn_sensitive (no clipboard/log leak)",
        r10["ok"] and len(req10) == 0 and log10_clean,
        f"cloud_reqs={len(req10)} log_clean={log10_clean}",
    )

    # 11) Tier 1 Edit one-click revert restores pre-rewrite text & cancels pending_learn
    r11 = run_case(
        ouuutput, wav, "t1-revert", "edit", "",
        base_script, post_ok, post_delay_ms=120, revert_after_ms=250, settle_s=5.5,
    )
    ev11 = r11.get("events", [])
    learn11 = [e for e in ev11 if e.get("cmd") == "learn"]
    check(
        "Tier 1 Edit revert restores original text & cancels pending_learn",
        r11["ok"]
        and r11["text"] == "测试流逝输出"
        and "tier=tier1 status=patched" in r11["log"]
        and "tier=tier1 status=reverted" in r11["log"]
        and len(learn11) == 0,
        f"text={r11.get('text')!r} patched={'tier=tier1 status=patched' in r11.get('log', '')} reverted={'tier=tier1 status=reverted' in r11.get('log', '')} learns={len(learn11)}",
    )

    # 12) Tier 2 custom WmChar one-click revert restores pre-rewrite text & cancels pending_learn
    r12 = run_case(
        ouuutput, wav, "t2-revert", "custom", "",
        base_script, post_ok, post_delay_ms=120, revert_after_ms=250, settle_s=5.5,
    )
    ev12 = r12.get("events", [])
    learn12 = [e for e in ev12 if e.get("cmd") == "learn"]
    check(
        "Tier 2 WmChar revert restores original text & cancels pending_learn",
        r12["ok"]
        and r12["text"] == "测试流逝输出"
        and r12["backspaces"] == 6
        and "tier=tier2 status=patched" in r12["log"]
        and "tier=tier2 status=reverted" in r12["log"]
        and len(learn12) == 0,
        f"text={r12.get('text')!r} bs={r12.get('backspaces')} learns={len(learn12)}",
    )

    # 13) Tier 2 >8-char sentence with sentence-initial typo passes ratio check via edit distance
    head_script = "w:250;p:自觉跳动;w:150;f:自觉跳动，你Claude都黑呀。:finish;w:400"
    post_head = {
        "自觉跳动，你Claude都黑呀。": {
            "text": "字节跳动，你Claude 都黑呀。",
            "cloud_spans": [[0, 2], [12, 13]],
            "status": "ok",
        }
    }
    r13 = run_case(ouuutput, wav, "t2-head", "custom", "", head_script, post_head, post_delay_ms=120, settle_s=5.0)
    check(
        "Tier 2 long sentence with sentence-initial typo patches instead of ratio-blocking",
        r13["ok"]
        and r13["text"] == "字节跳动，你Claude 都黑呀。"
        and r13["backspaces"] == 16
        and "tier=tier2 status=patched" in r13["log"],
        f"text={r13.get('text')!r} bs={r13.get('backspaces')} has_log={'tier=tier2 status=patched' in r13.get('log', '')}",
    )

    # 14) Tier 2 synthetic long mid-sentence replace (bs=20, ins=20, zero scrambling or ending loss)
    repro_script = "w:250;p:请验证这段草稿的;w:150;f:请验证这段草稿的示例结果能否正确覆盖掉原先的末尾。:finish;w:400"
    post_repro = {
        "请验证这段草稿的示例结果能否正确覆盖掉原先的末尾。": {
            "text": "请验证这段文稿的示例结果能否正确覆盖掉原先的末尾。",
            "cloud_spans": [[5, 6]],
            "status": "ok",
        }
    }
    r14 = run_case(ouuutput, wav, "t2-repro20", "custom", "", repro_script, post_repro, post_delay_ms=120, settle_s=5.0)
    check(
        "Tier 2 long mid-sentence replace bs=20 ins=20 preserves full ending",
        r14["ok"]
        and r14["text"] == "请验证这段文稿的示例结果能否正确覆盖掉原先的末尾。"
        and r14["backspaces"] == 20
        and "tier=tier2 status=patched bs=20 ins=20" in r14["log"],
        f"text={r14.get('text')!r} bs={r14.get('backspaces')} has_log={'tier=tier2 status=patched bs=20 ins=20' in r14.get('log', '')}",
    )

    # 15) Tier 2 mixed ASCII+CJK length-changing patch + one-click revert
    mix_script = "w:250;p:这个API接口;w:150;f:这个API接口调用失败，你Claude看看。:finish;w:400"
    post_mix = {
        "这个API接口调用失败，你Claude看看。": {
            "text": "这个 API 接口调用成功，你Claude看看。",
            "cloud_spans": [[2, 13]],
            "status": "ok",
        }
    }
    r15 = run_case(
        ouuutput, wav, "t2-mix-revert", "custom", "",
        mix_script, post_mix, post_delay_ms=120, revert_after_ms=250, settle_s=5.5,
    )
    check(
        "Tier 2 mixed ASCII+CJK patch + revert restores original text",
        r15["ok"]
        and r15["text"] == "这个API接口调用失败，你Claude看看。"
        and "tier=tier2 status=patched" in r15["log"]
        and "tier=tier2 status=reverted" in r15["log"],
        f"text={r15.get('text')!r} bs={r15.get('backspaces')} reverted={'tier=tier2 status=reverted' in r15.get('log', '')}",
    )

    print("\n" + ("ALL PASS" if not fails else f"FAILED: {', '.join(fails)}"))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())

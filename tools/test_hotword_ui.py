"""Real tray/dialog check for the portable package, no microphone or user desktop.

Requires PyWin32 for the isolated Windows window station. Copies a built package to
an owned temporary directory; the real running input method is never contacted.
"""
import argparse
import ctypes as c
import ctypes.wintypes as w
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import sys
import time
import uuid

u = c.WinDLL("user32", use_last_error=True)


def api(name, result, *args):
    f = getattr(u, name)
    f.restype, f.argtypes = result, args
    return f


def check(value):
    if not value:
        raise c.WinError(c.get_last_error())
    return value


def station_name():
    h = check(api("GetProcessWindowStation", w.HANDLE)())
    b = c.create_unicode_buffer(256)
    check(api("GetUserObjectInformationW", w.BOOL, w.HANDLE, c.c_int,
              w.LPVOID, w.DWORD, c.POINTER(w.DWORD))(h, 2, b, c.sizeof(b), c.byref(w.DWORD())))
    return b.value


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--package", type=Path, required=True)
    opts = parser.parse_args()
    repo = Path(__file__).resolve().parent.parent
    package = opts.package.resolve()
    assert (package / "ouuutput.exe").is_file()
    assert (package / "runtime/python.exe").is_file()
    fixture = next((repo / "models").glob("*160ms*2026-06-05/test_wavs/2.wav")).resolve()
    # A private desktop alone still shares the real station's clipboard.
    # Set a new noninteractive station before importing any GUI helpers.
    station = check(api("CreateWindowStationW", w.HANDLE, w.LPCWSTR, w.DWORD,
                        w.DWORD, w.LPVOID)(None, 0, 0x10000000, None))
    check(api("SetProcessWindowStation", w.BOOL, w.HANDLE)(station))
    name = station_name()
    assert name.lower() != "winsta0"
    desk = check(api("CreateDesktopW", w.HANDLE, w.LPCWSTR, w.LPCWSTR,
                     w.LPVOID, w.DWORD, w.DWORD, w.LPVOID)
                 ("Ouuutput", None, None, 0, 0x10000000, None))
    check(api("SetThreadDesktop", w.BOOL, w.HANDLE)(desk))
    assert station_name() == name
    import win32gui as g
    import win32con as k
    import win32process as wp
    import win32event as we
    get_text = api("SendMessageW", c.c_ssize_t, w.HWND, w.UINT, w.WPARAM, c.c_void_p)

    def until(fn, seconds=4):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            g.PumpWaitingMessages()
            got = fn()
            if got:
                return got
            time.sleep(.025)
        raise AssertionError("timeout waiting for private app state")

    def get_window(pid, cls, visible=False):
        found = []
        def cb(h, _):
            if (wp.GetWindowThreadProcessId(h)[1] == pid
                    and g.GetClassName(h) == cls and (not visible or g.IsWindowVisible(h))):
                found.append(h)
            return True
        g.EnumWindows(cb, None)
        return found[0] if found else None

    with tempfile.TemporaryDirectory(prefix="ouuutput-hotword-ui-") as tmp:
        root = Path(tmp).resolve() / "package"
        (root / "tools").mkdir(parents=True)
        shutil.copy2(package / "ouuutput.exe", root / "ouuutput.exe")
        shutil.copy2(package / "tools/asr_sidecar.py", root / "tools/asr_sidecar.py")
        (root / "ouuutput.conf").write_text(
            "overlay_mode = off\nctx_bias = false\nhotkey = f9\nonboarded = true\n",
            encoding="utf-8")
        words = root / "personal-words.txt"
        assert not words.exists(), "test needs a clean unmodified release package"
        exe = root / "ouuutput.exe"
        env = {key: val for key, val in os.environ.items() if not key.startswith("OUUUTPUT_")}
        # The real compiled app uses a deterministic, silent test sidecar.
        # Native ASR scores are independently tested by test_xasr_hints.py.
        env.update(OUUUTPUT_SINGLE_NS="hotwordqa-" + uuid.uuid4().hex,
                   OUUUTPUT_CORPUS="off", OUUUTPUT_PYTHON=sys.executable,
                   PYTHONIOENCODING="utf-8")
        args = [exe, "run", "--feed", fixture, "--feed-restart", "--no-overlay",
                 "--no-onboard", "--hotkey", "f9", "--threads", "1", "--no-log",
                "--python", sys.executable, "--script", repo / "tools/fake_asr_sidecar.py",
                "--model-dir", next((package / "models").glob("*160ms*2026-06-05")),
                "--no-punct"]
        assert u.CountClipboardFormats() == 0

        def start():
            si = wp.STARTUPINFO()
            si.lpDesktop = name + "\\Ouuutput"
            si.dwFlags = k.STARTF_USESHOWWINDOW
            si.wShowWindow = k.SW_SHOWNORMAL
            hp, ht, pid, _ = wp.CreateProcess(str(exe), subprocess.list2cmdline(list(map(str, args))),
                                             None, None, False, wp.CREATE_NO_WINDOW, env, str(root), si)
            ht.Close()
            return hp, pid

        def stop(hp, pid):
            tray = get_window(pid, "OuuutputTrayWnd")
            if tray:
                g.PostMessage(tray, k.WM_COMMAND, 2, 0)
            if we.WaitForSingleObject(hp, 8000) != we.WAIT_OBJECT_0:
                # The handle is exclusively this test's process, never a user's PID.
                wp.TerminateProcess(hp, 1)
                we.WaitForSingleObject(hp, 3000)
            hp.Close()
            time.sleep(.5)

        def popup(pid, tray):
            # Click the first-level button while both drawers are closed.
            time.sleep(.25)
            g.PostMessage(tray, 0x0464, 0, 0x205)  # WM_TRAY / WM_RBUTTONUP
            menu = until(lambda: get_window(pid, "OuuutputTrayMenuWnd"))
            time.sleep(.15)
            l, _, r, _ = g.GetWindowRect(menu)
            scale = (r-l)/376.0 if r-l > 100 else max(1, u.GetDpiForWindow(menu)/96.0)
            assert .5 <= scale <= 5
            # No-overlay closed layout: card top 194dp, hotword button 239..271dp.
            lp = (int((255+16)*scale)<<16) | int((160+16)*scale)
            g.SendMessage(menu, k.WM_LBUTTONUP, 0, lp)
            def ready_dialog():
                d = get_window(pid, "#32770")
                if d:
                    try:
                        return d if g.GetDlgItem(d, 102) else None
                    except Exception:
                        pass  # DialogBox has not populated all child controls yet.
                return None
            d = until(ready_dialog)
            time.sleep(.08)
            assert g.GetWindowText(d) == "自定义热词 · ouuutput"
            return d

        def read(d, id):
            b = c.create_unicode_buffer(4096)
            get_text(g.GetDlgItem(d, id), k.WM_GETTEXT, 4096, c.addressof(b))
            return b.value

        def edit(d, text):
            g.SendMessage(g.GetDlgItem(d, 102), k.WM_SETTEXT, 0, text)

        def click(d, id, closes=True):
            g.SendMessage(g.GetDlgItem(d,id), k.BM_CLICK, 0, 0)
            if closes:
                until(lambda: not g.IsWindow(d))
            else:
                time.sleep(.15)
                assert g.IsWindow(d)

        hp, pid = start()
        try:
            tray = until(lambda: get_window(pid, "OuuutputTrayWnd"), 25)
            d = popup(pid, tray)
            assert read(d,102) == ""
            print("PASS first-level tray button opens editor without expanding any drawer", flush=True)
            edit(d,"bad/word")
            click(d,1,False)
            assert "每行" in read(d,103) and not words.exists()
            edit(d,"Claude\r\nCLAUDE\r\n语音输入\r\ncloud->Claude\r\n!cloud storage")
            click(d,1)
            assert words.read_text(encoding="utf-8") == "Claude\n语音输入\ncloud -> Claude\n!cloud storage"
            print("PASS input guard, English/Chinese save, duplicate case handling", flush=True)
            time.sleep(.3)
            d=popup(pid,tray)
            assert read(d,102) == "Claude\r\n语音输入\r\ncloud -> Claude\r\n!cloud storage"
            edit(d,"Other")
            click(d,2)
            assert words.read_text(encoding="utf-8") == "Claude\n语音输入\ncloud -> Claude\n!cloud storage"
            print("PASS reopen/cancel preserves user terms", flush=True)
        finally:
            stop(hp,pid)
        hp,pid=start()
        try:
            tray = until(lambda: get_window(pid, "OuuutputTrayWnd"), 25)
            d=popup(pid,tray)
            assert read(d,102)=="Claude\r\n语音输入\r\ncloud -> Claude\r\n!cloud storage"
            edit(d,"")
            click(d,1)
            assert words.read_text(encoding="utf-8")==""
            time.sleep(.3)
            d=popup(pid,tray)
            assert read(d,102)==""
            click(d,2)
            print("PASS real restart persistence and clear-to-disable", flush=True)
            assert u.CountClipboardFormats()==0
            print("PASS isolated clipboard untouched; no microphone", flush=True)
        finally:
            stop(hp,pid)


if __name__ == "__main__":
    main()
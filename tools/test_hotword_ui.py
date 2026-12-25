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
    import win32file as wf
    import win32security as ws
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
        # Deliberately preserve a complete legacy vocabulary containing both hints
        # and corrections. Opening the unified panel must not rewrite anything.
        legacy="Claude\ncloud -> Claude\nClaude\nskill\nscale -> skill\n!cloud storage\n"
        words.write_text(legacy,encoding="utf-8")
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
            si.wShowWindow = k.SW_HIDE  # real hidden-console startup
            sa=ws.SECURITY_ATTRIBUTES()
            sa.bInheritHandle=True
            log=wf.CreateFile(str(root/"qa-process.log"),k.GENERIC_WRITE,k.FILE_SHARE_READ|k.FILE_SHARE_WRITE,sa,k.CREATE_ALWAYS,k.FILE_ATTRIBUTE_NORMAL,None)
            nul=wf.CreateFile("NUL",k.GENERIC_READ,k.FILE_SHARE_READ|k.FILE_SHARE_WRITE,sa,k.OPEN_EXISTING,k.FILE_ATTRIBUTE_NORMAL,None)
            si.dwFlags |= k.STARTF_USESTDHANDLES
            si.hStdOutput=log;si.hStdError=log;si.hStdInput=nul
            hp, ht, pid, _ = wp.CreateProcess(str(exe), subprocess.list2cmdline(list(map(str, args))),
                                             None, None, True, wp.CREATE_NO_WINDOW, env, str(root), si)
            log.Close();nul.Close()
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
                d = get_window(pid, "OuuutputVocabularyWnd")
                if d:
                    try:
                        return d if g.GetDlgItem(d, 101) and g.GetDlgItem(d, 102) else None
                    except Exception:
                        pass
                return None
            try:
                d = until(ready_dialog)
            except AssertionError:
                rows=[]
                def dbg(h,_):
                    if wp.GetWindowThreadProcessId(h)[1]==pid:
                        rows.append((g.GetClassName(h),g.IsWindowVisible(h),g.GetWindowRect(h)))
                    return True
                g.EnumWindows(dbg,None)
                print("Private test windows:",rows,"menu rect",g.GetWindowRect(menu),"click",lp,flush=True)
                candidate=get_window(pid,"OuuutputVocabularyWnd")
                if candidate:
                    print("raw style",hex(g.GetWindowLong(candidate,k.GWL_STYLE)&0xffffffff),"child",g.GetDlgItem(candidate,101),flush=True)
                    try:
                        print("WM_NULL",g.SendMessageTimeout(candidate,0,0,0,k.SMTO_ABORTIFHUNG,500),flush=True)
                    except Exception as e:print("WM_NULL failed",repr(e),flush=True)
                    g.ShowWindow(candidate,k.SW_SHOW)
                    time.sleep(.15)
                    print("after external show",g.IsWindowVisible(candidate),hex(g.GetWindowLong(candidate,k.GWL_STYLE)&0xffffffff),flush=True)
                print((root/"qa-process.log").read_text(encoding="utf-8",errors="replace")[-3000:],flush=True)
                raise
            time.sleep(.12)
            assert g.GetWindowText(d) == "自定义热词 · ouuutput"
            assert g.GetWindowLong(d,k.GWL_STYLE)&k.WS_VISIBLE, "editor requested visibility even on private noninteractive station"
            return d

        def read(d, id):
            b = c.create_unicode_buffer(4096)
            get_text(g.GetDlgItem(d, id), k.WM_GETTEXT, 4096, c.addressof(b))
            return b.value

        def edit(d, id, text):
            g.SendMessage(g.GetDlgItem(d, id), k.WM_SETTEXT, 0, text)

        def click(d, x, y):
            r = g.GetWindowRect(d)
            scale = (r[2] - r[0]) / 384.0
            g.SendMessage(d, k.WM_LBUTTONUP, 0, (round(y*scale)<<16)|round(x*scale))
            time.sleep(.18)

        def contents():
            return words.read_text(encoding="utf-8") if words.exists() else ""

        hp, pid = start()
        try:
            tray = until(lambda: get_window(pid, "OuuutputTrayWnd"), 25)
            d = popup(pid, tray)
            assert read(d,101)=="" and read(d,102)==""
            assert contents()==legacy
            print("PASS hidden-start unified Fluent panel visible style; legacy file untouched on open", flush=True)
            # Both duplicate Claude entries appear as one row, with the correct
            # word first and optional aliases second. skill is the next row.
            click(d,305,282)
            assert read(d,101)=="Claude" and read(d,102)=="cloud"
            click(d,243,204)
            click(d,305,322)
            assert read(d,101)=="skill" and read(d,102)=="scale"
            click(d,243,204)
            assert contents()==legacy
            print("PASS legacy repeated hint + correction displayed as one target row",flush=True)
            edit(d,101,"bad/word")
            edit(d,102,"")
            click(d,330,204)
            assert contents()==legacy
            edit(d,101,"CLAUDE")
            edit(d,102,"clod，CLOUD")
            click(d,330,204)
            assert contents()==legacy, "case conflict cannot silently keep earlier spelling"
            edit(d,101,"Claude")
            click(d,330,204)
            assert contents()=="cloud -> Claude\nclod -> Claude\nscale -> skill\n!cloud storage"
            # Repeated click must raise the same dialog instead of silently ignoring it.
            g.ShowWindow(d,k.SW_HIDE)
            time.sleep(.3)
            assert not (g.GetWindowLong(d,k.GWL_STYLE)&k.WS_VISIBLE)
            assert popup(pid,tray)==d
            assert g.GetWindowLong(d,k.GWL_STYLE)&k.WS_VISIBLE
            print("PASS hidden existing unified editor restored on repeated tray click",flush=True)
            click(d,305,282)
            assert read(d,101)=="Claude" and read(d,102)=="cloud，clod"
            click(d,243,204)
            # Add additional skill aliases, not another correct-word row.
            edit(d,101,"skill")
            edit(d,102,"skil")
            click(d,330,204)
            assert contents()=="cloud -> Claude\nclod -> Claude\nscale -> skill\nskil -> skill\n!cloud storage"
            edit(d,101,"语音输入")
            edit(d,102,"")
            click(d,330,204)
            assert "语音输入" in contents().splitlines()
            conflict=contents()
            edit(d,101,"Other")
            edit(d,102,"cloud")
            click(d,330,204)
            assert contents()==conflict
            print("PASS same target merged, multi-alias dedup, optional correct-only hint, conflict rejected",flush=True)
            click(d,305,322)
            assert read(d,101)=="skill" and read(d,102)=="scale，skil"
            edit(d,102,"")
            click(d,330,204)
            assert "skill" in contents().splitlines() and "-> skill" not in contents()
            click(d,285,80)
            assert not (g.GetWindowLong(g.GetDlgItem(d,102),k.GWL_STYLE)&k.WS_VISIBLE)
            edit(d,101,"public cloud")
            click(d,330,204)
            assert "!cloud storage" in contents().splitlines() and "!public cloud" in contents().splitlines()
            print("PASS clearing optional aliases keeps hint; protected phrases independent",flush=True)
            click(d,100,80)
            edit(d,101,"AGENTS.md")
            edit(d,102,"agents md，agent md，agents dot md")
            click(d,330,204)
            for line in ("agents md -> AGENTS.md","agent md -> AGENTS.md","agents dot md -> AGENTS.md"):
                assert line in contents().splitlines()
            click(d,305,402) # fourth target row (Claude, skill, 语音输入, AGENTS.md)
            assert read(d,101)=="AGENTS.md" and read(d,102)=="agents md，agent md，agents dot md"
            click(d,347,322) # editing draft: remove only the second alias
            assert read(d,102)=="agents md，agents dot md"
            assert "agent md -> AGENTS.md" in contents().splitlines(),"must not change disk until saving"
            click(d,330,204)
            assert "agent md -> AGENTS.md" not in contents().splitlines()
            assert "agents md -> AGENTS.md" in contents().splitlines()
            edit(d,101,"AGENTS.md")
            edit(d,102,"agent md")
            click(d,330,204)
            assert all(line in contents().splitlines() for line in ("agents md -> AGENTS.md","agent md -> AGENTS.md","agents dot md -> AGENTS.md"))
            # Native GUI accepts punctuation and actual spellings as well as Japanese.
            for target in ("C++","C#",".NET","GPT-4o","foo_bar","node.js","OpenAI API","日本語","テスト","CLAUDE.md"):
                edit(d,101,target);edit(d,102,"");click(d,330,204)
                assert target in contents().splitlines(), target
            print("PASS actual editor accepts technical/Japanese literals, three-to-one aliases, individually removes and appends aliases",flush=True)
            click(d,368,28)
            until(lambda:not g.IsWindow(d))
        finally:
            stop(hp,pid)
        hp,pid=start()
        try:
            tray = until(lambda: get_window(pid, "OuuutputTrayWnd"), 25)
            d=popup(pid,tray)
            assert {"cloud -> Claude","clod -> Claude","skill","语音输入","!cloud storage","!public cloud","agents md -> AGENTS.md","agent md -> AGENTS.md","agents dot md -> AGENTS.md","C++","C#",".NET","GPT-4o","foo_bar","node.js","OpenAI API","日本語","テスト","CLAUDE.md"}==set(contents().splitlines())
            click(d,305,282)
            assert read(d,101)=="Claude" and read(d,102)=="cloud，clod"
            click(d,243,204)
            # Delete all 14 correct targets, each row takes all of its aliases.
            for _ in range(14):
                click(d,347,282)
            assert set(contents().splitlines())=={"!cloud storage","!public cloud"}
            click(d,285,80)
            click(d,347,282)
            click(d,347,282)
            assert contents()==""
            click(d,368,28)
            until(lambda:not g.IsWindow(d))
            print("PASS restart, deleting one correct-word row removes all aliases and corresponding hint",flush=True)
            assert u.CountClipboardFormats()==0
            print("PASS isolated clipboard untouched; no microphone",flush=True)
        finally:
            stop(hp,pid)


if __name__ == "__main__":
    main()
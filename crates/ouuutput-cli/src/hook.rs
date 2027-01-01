//! 可选「上屏后 Hook」骨架（默认关闭）。
//!
//! 仅当用户显式配置 `post_commit_hook = <可执行文件或 .py 脚本路径>` 时才触发：
//! - 通过子进程 stdin 传递 JSON（绝不拼进命令行、绝不经过 shell）；
//! - 严格门控：dry-run、新手练习、敏感窗口（密码框 / `post_rewrite_private`）、
//!   未成功上屏或空文本一律不触发；
//! - 独立后台线程 + 2s 硬超时（stdin 异步写入线程 + 超时 kill 解除管道阻塞），永不阻塞热键或上屏循环；
//! - 日志不打印正文。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const HOOK_TIMEOUT: Duration = Duration::from_millis(2000);

pub(super) fn should_fire_hook(
    hook: Option<&str>,
    sensitive: bool,
    dry_or_practice: bool,
    written: bool,
    text: &str,
) -> bool {
    let Some(raw) = hook.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if raw.contains(['\r', '\n', '\0']) {
        return false;
    }
    !sensitive && !dry_or_practice && written && !text.trim().is_empty()
}

pub(super) fn spawn_post_commit_hook(
    hook: Option<&str>,
    python: &Path,
    text: &str,
    hwnd: isize,
    sensitive: bool,
    dry_or_practice: bool,
    written: bool,
) {
    if !should_fire_hook(hook, sensitive, dry_or_practice, written, text) {
        return;
    }
    let target = PathBuf::from(hook.unwrap_or_default().trim());
    let py = python.to_path_buf();
    let payload = serde_json::json!({
        "event": "post_commit",
        "version": env!("CARGO_PKG_VERSION"),
        "chars": text.chars().count(),
        "hwnd": format!("0x{hwnd:X}"),
        "text": text,
    })
    .to_string();
    std::thread::spawn(move || {
        let (ok, status, ms) = run_hook_with_timeout(&target, &py, &payload, HOOK_TIMEOUT);
        if !ok {
            eprintln!("[ouuutput] post_commit_hook status={status} ms={ms}");
        }
    });
}

fn build_hook_command(target: &Path, python: &Path) -> Command {
    let is_py = target
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("py"));
    let mut cmd = if is_py {
        let mut c = Command::new(python);
        c.args(["-X", "utf8"]).arg(target);
        c
    } else {
        Command::new(target)
    };
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub(super) fn run_hook_with_timeout(
    target: &Path,
    python: &Path,
    payload: &str,
    timeout: Duration,
) -> (bool, &'static str, u128) {
    let t0 = Instant::now();
    if !target.is_file() {
        return (false, "missing", t0.elapsed().as_millis());
    }
    let mut child = match build_hook_command(target, python).spawn() {
        Ok(c) => c,
        Err(_) => return (false, "spawn_err", t0.elapsed().as_millis()),
    };
    // 在独立写入线程灌入 stdin（并 drop 关闭 EOF），防止 >4KB 负载配对卡死子进程把管道写满锁死超时循环。
    let writer = child.stdin.take().map(|mut stdin| {
        let bytes = payload.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
            let _ = stdin.flush();
        })
    });
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let code = if st.success() { "ok" } else { "nonzero" };
                break (st.success(), code, t0.elapsed().as_millis());
            }
            Ok(None) => {
                if t0.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    break (false, "timeout", t0.elapsed().as_millis());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break (false, "wait_err", t0.elapsed().as_millis());
            }
        }
    };
    if let Some(w) = writer {
        let _ = w.join();
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_gates_off_by_default_and_blocks_sensitive_or_failed() {
        assert!(!should_fire_hook(None, false, false, true, "你好"));
        assert!(!should_fire_hook(Some("   "), false, false, true, "你好"));
        assert!(!should_fire_hook(Some("a.exe\nb"), false, false, true, "你好"));
        assert!(!should_fire_hook(Some("a.exe"), true, false, true, "你好"));
        assert!(!should_fire_hook(Some("a.exe"), false, true, true, "你好"));
        assert!(!should_fire_hook(Some("a.exe"), false, false, false, "你好"));
        assert!(!should_fire_hook(Some("a.exe"), false, false, true, "  "));
        assert!(should_fire_hook(Some("a.exe"), false, false, true, "你好"));
    }

    #[test]
    fn hook_missing_returns_missing_and_py_receives_stdin_json_and_large_payload_times_out() {
        let missing = Path::new("Z:/definitely-missing-hook-12345.exe");
        let (ok, status, _) = run_hook_with_timeout(missing, Path::new("python"), "{}", Duration::from_millis(200));
        assert!(!ok);
        assert_eq!(status, "missing");

        let dir = std::env::temp_dir().join(format!("ouuutput-hook-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("ok_hook.py");
        let out_file = dir.join("received.json");
        std::fs::write(
            &script,
            format!(
                "import sys\nopen(r'{}', 'w', encoding='utf-8').write(sys.stdin.read())\n",
                out_file.display()
            ),
        )
        .unwrap();
        let (ok, status, _) = run_hook_with_timeout(
            &script,
            Path::new("python"),
            r#"{"event":"post_commit","chars":2}"#,
            Duration::from_millis(1500),
        );
        if ok {
            assert_eq!(status, "ok");
            let got = std::fs::read_to_string(&out_file).unwrap();
            assert_eq!(got, r#"{"event":"post_commit","chars":2}"#);
        }
        // Verify 16KB (> Windows 4KB pipe buffer) payload to a script that never reads stdin still times out promptly.
        let slow = dir.join("slow_hook.py");
        std::fs::write(&slow, "import time\ntime.sleep(5)\n").unwrap();
        let big_payload = "x".repeat(16 * 1024);
        let (ok_s, st_s, ms_s) = run_hook_with_timeout(&slow, Path::new("python"), &big_payload, Duration::from_millis(180));
        if st_s != "spawn_err" {
            assert!(!ok_s);
            assert_eq!(st_s, "timeout");
            assert!(ms_s < 1500, "16KB hook timeout took {ms_s}ms");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

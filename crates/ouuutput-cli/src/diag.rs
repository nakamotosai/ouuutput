//! 脱敏诊断导出（`ouuutput export-diag`）。
//!
//! 只输出排障所需的运行元数据、脱敏配置与**严格行首白名单遥测日志**：
//! - 严禁导出环境变量值（仅输出是否设置）；
//! - 严禁导出密钥、命令、令牌、邮箱、用户名路径、URL 查询参数；
//! - 识别原文 / partial / final 行整行丢弃（仅保留已打标脱敏条目与结构化遥测字段）。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

const ENV_FLAGS: &[&str] = &[
    "OUUUTPUT_LLAMA_SERVER",
    "OUUUTPUT_REWRITE_KEY_CMD",
    "OUUUTPUT_REWRITE_API_KEY",
    "OUUUTPUT_SINGLE_NS",
    "OUUUTPUT_TSF_LOG",
];

const SENSITIVE_KEY_PARTS: &[&str] = &[
    "key",
    "token",
    "secret",
    "pass",
    "auth",
    "cookie",
    "cred",
    "hook",
    "cmd",
];

const ALLOWED_KV_PREFIXES: &[&str] = &[
    "post_id=",
    "tier=",
    "status=",
    "bs=",
    "ins=",
    "ms=",
    "spans=",
    "cur_pending=",
    "remote_status=",
    "changed=",
    "len=",
];

const SECRET_TOKEN_PREFIXES: &[&str] = &[
    "sk-",
    "pk-",
    "rk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "github_pat_",
    "aiza",
    "hf_",
    "xai-",
    "akia",
    "asia",
    "xoxb-",
    "xoxp-",
    "sq0",
];

pub(super) fn cmd_export_diag(args: &[String], root: &Path) -> Result<()> {
    let to_stdout = args.iter().any(|x| x == "--stdout");
    let out_path = args
        .windows(2)
        .find(|w| w[0] == "--out")
        .map(|w| PathBuf::from(&w[1]));
    let bundle = build_diag_bundle(root, 2, 120);
    if to_stdout {
        print!("{bundle}");
        return Ok(());
    }
    let path = out_path.unwrap_or_else(|| {
        let log_dir = root.join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        log_dir.join(format!("diag-{}.txt", super::chrono_like_stamp()))
    });
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("创建诊断导出目录失败: {}", parent.display()))?;
    }
    std::fs::write(&path, bundle)
        .with_context(|| format!("写出诊断包失败: {}", path.display()))?;
    println!(
        "[ouuutput] 已导出脱敏诊断包: {}",
        redact_paths(&path.display().to_string())
    );
    Ok(())
}

pub(super) fn build_diag_bundle(root: &Path, max_logs: usize, max_lines_per_log: usize) -> String {
    let mut out = String::new();
    out.push_str("=== ouuutput sanitized diagnostic export ===\n");
    out.push_str(&format!("version: {}\n", env!("CARGO_PKG_VERSION")));
    out.push_str(&format!("os: {} / {}\n", std::env::consts::OS, std::env::consts::ARCH));
    out.push_str(&format!("root: {}\n", redact_paths(&root.display().to_string())));

    out.push_str("\n[env_presence]\n");
    for name in ENV_FLAGS {
        let set = std::env::var_os(name).is_some_and(|v| !v.is_empty());
        out.push_str(&format!("{name}: {}\n", if set { "set" } else { "unset" }));
    }

    out.push_str("\n[models_present]\n");
    let models_dir = root.join("models");
    if let Ok(rd) = std::fs::read_dir(&models_dir) {
        let mut names: Vec<String> = rd
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        if names.is_empty() {
            out.push_str("(none)\n");
        } else {
            for n in names {
                out.push_str(&format!("- {}\n", redact_paths(&n)));
            }
        }
    } else {
        out.push_str("(models dir missing)\n");
    }

    out.push_str("\n[config_redacted]\n");
    let conf_path = root.join(super::CONF_NAME);
    if let Ok(txt) = std::fs::read_to_string(&conf_path) {
        for line in txt.lines() {
            if let Some(r) = redact_conf_line(line) {
                out.push_str(&r);
                out.push('\n');
            }
        }
    } else {
        out.push_str("(ouuutput.conf missing)\n");
    }

    out.push_str("\n[logs_telemetry_only]\n");
    let log_dir = root.join("logs");
    let mut logs: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&log_dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            name.starts_with("ouuutput-") && name.ends_with(".log")
        })
        .filter_map(|p| {
            let m = std::fs::metadata(&p).ok()?.modified().ok()?;
            Some((m, p))
        })
        .collect();
    logs.sort_by_key(|a| std::cmp::Reverse(a.0));
    if logs.is_empty() {
        out.push_str("(no ouuutput-*.log found)\n");
    }
    for (_, lp) in logs.into_iter().take(max_logs) {
        let name = lp.file_name().and_then(|s| s.to_str()).unwrap_or("log");
        out.push_str(&format!("--- {name} ---\n"));
        if let Ok(txt) = std::fs::read_to_string(&lp) {
            let lines: Vec<&str> = txt.lines().collect();
            let start = lines.len().saturating_sub(max_lines_per_log);
            for line in &lines[start..] {
                if let Some(san) = sanitize_log_line(line) {
                    out.push_str(&san);
                    out.push('\n');
                }
            }
        }
    }
    out
}

pub(super) fn redact_conf_line(line: &str) -> Option<String> {
    let trimmed = line.trim().trim_start_matches('\u{feff}');
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (k, v) = trimmed.split_once('=')?;
    let key = k.trim();
    let norm = key.to_ascii_lowercase().replace('-', "_");
    let is_non_secret_pass = matches!(norm.as_str(), "twopass" | "twopass_model_dir");
    if !is_non_secret_pass && SENSITIVE_KEY_PARTS.iter().any(|p| norm.contains(p)) {
        return Some(format!("{key} = [REDACTED]"));
    }
    let val = v.trim();
    if val.is_empty() {
        return Some(format!("{key} ="));
    }
    Some(format!("{key} = {}", redact_text_secrets(val)))
}

fn sanitize_allowlisted_kv_line(tag: &str, rest: &str) -> String {
    let mut out = vec![tag.to_string()];
    let mut in_spans_brackets = false;
    let mut skipping_disallowed = false;
    for tok in rest.split_whitespace() {
        if in_spans_brackets {
            if tok
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '(' | ')' | '[' | ']' | ','))
            {
                out.push(tok.to_string());
                if tok.contains(']') {
                    in_spans_brackets = false;
                }
            } else {
                in_spans_brackets = false;
                skipping_disallowed = true;
            }
            continue;
        }
        if ALLOWED_KV_PREFIXES.iter().any(|p| tok.starts_with(p)) {
            skipping_disallowed = false;
            if let Some(sv) = tok.strip_prefix("spans=") {
                if !sv
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '(' | ')' | '[' | ']' | ','))
                {
                    skipping_disallowed = true;
                    continue;
                }
                if sv.contains('[') && !sv.contains(']') {
                    in_spans_brackets = true;
                }
            }
            out.push(redact_text_secrets(tok));
            continue;
        }
        if tag == "L" && matches!(tok, "user_edit" | "cloud_post") {
            skipping_disallowed = false;
            out.push(tok.to_string());
            continue;
        }
        if tok.contains('=') {
            skipping_disallowed = true;
            continue;
        }
        if skipping_disallowed {
            continue;
        }
    }
    out.join(" ")
}

pub(super) fn sanitize_log_line(line: &str) -> Option<String> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    // 1) 识别明细行（P <ms> / F <ms>）永不导出识别正文，即使文本里碰巧出现启动/timeout等词。
    if let Some(rest) = t.strip_prefix("P post_id=") {
        return Some(sanitize_allowlisted_kv_line("P", &format!("post_id={rest}")));
    }
    if t.starts_with("P ") {
        if t.contains("[sensitive redacted]") {
            return Some("P [sensitive redacted]".to_string());
        }
        return None;
    }
    if t.starts_with("F ") {
        if t.contains("[sensitive redacted") {
            return Some("F [sensitive redacted]".to_string());
        }
        return None;
    }
    // 2) 结构化遥测与事件前缀白名单（严格锚定行首）。
    if let Some(rest) = t.strip_prefix("R post_id=") {
        return Some(sanitize_allowlisted_kv_line("R", &format!("post_id={rest}")));
    }
    if let Some(rest) = t.strip_prefix("L ") {
        if rest.starts_with("user_edit ") || rest.starts_with("cloud_post ") {
            return Some(sanitize_allowlisted_kv_line("L", rest));
        }
        return None;
    }
    if t.starts_with("=== ouuutput ") || t.starts_with("T ") || t.starts_with("D ") {
        return Some(strip_arrow_and_quotes(&redact_text_secrets(t)));
    }
    if t.starts_with("! ")
        || t.starts_with("[ouuutput] 上屏策略:")
        || t.starts_with("[ouuutput] 上屏改用 ")
        || t.starts_with("[asr] ")
        || t.starts_with("[inject] ")
    {
        return Some(strip_arrow_and_quotes(&redact_text_secrets(t)));
    }
    None
}

fn strip_arrow_and_quotes(s: &str) -> String {
    let mut out = s.to_string();
    // Strip trailing rewritten/committed text after ':' if any telemetry prefix ever carries it.
    if out.contains("改写完成") || out.contains("已还原") || out.contains("已上屏") {
        if let Some((head, _)) = out.split_once(':') {
            out = format!("{head}: [TEXT_REDACTED]");
        }
    }
    // Strip quoted text segments inside 「...」.
    let mut res = String::with_capacity(out.len());
    let mut in_corner = false;
    for ch in out.chars() {
        match ch {
            '「' => {
                in_corner = true;
                res.push_str("「[TEXT_REDACTED]");
            }
            '」' => {
                in_corner = false;
                res.push('」');
            }
            _ if !in_corner => res.push(ch),
            _ => {}
        }
    }
    res
}

pub(super) fn redact_text_secrets(s: &str) -> String {
    let mut out = redact_paths(s);
    out = redact_urls(&out);
    out = redact_prefixed_tokens(&out);
    out = redact_emails(&out);
    out
}

fn redact_paths(s: &str) -> String {
    let mut out = s.to_string();
    for marker in ["\\Users\\", "/Users/", "/home/"] {
        let lower_m = marker.to_ascii_lowercase();
        let mut cursor = 0usize;
        while cursor < out.len() {
            let lower = out.to_ascii_lowercase();
            let Some(rel) = lower[cursor..].find(&lower_m) else {
                break;
            };
            let pos = cursor + rel;
            let name_start = pos + marker.len();
            if name_start >= out.len() {
                break;
            }
            let name_len = out[name_start..]
                .find(['\\', '/', ' ', '\t', '"', '\'', ':', ',', ';', ')'])
                .unwrap_or(out.len() - name_start);
            if name_len == 0 {
                cursor = name_start;
                continue;
            }
            let rep = format!("{marker}<USER>");
            out.replace_range(pos..name_start + name_len, &rep);
            cursor = pos + rep.len();
        }
    }
    out
}

fn redact_urls(s: &str) -> String {
    let mut out = s.to_string();
    for scheme in ["https://", "http://"] {
        let mut cursor = 0usize;
        while cursor < out.len() {
            let lower = out.to_ascii_lowercase();
            let Some(rel) = lower[cursor..].find(scheme) else {
                break;
            };
            let start = cursor + rel + scheme.len();
            let end = out[start..]
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | ',' | ';'))
                .map(|d| start + d)
                .unwrap_or(out.len());
            let body = &out[start..end];
            // Strip user:pass@ prefix if present.
            let mut clean = if let Some(at) = body.find('@') {
                let slash = body.find('/').unwrap_or(body.len());
                if at < slash {
                    format!("[REDACTED]@{}", &body[at + 1..])
                } else {
                    body.to_string()
                }
            } else {
                body.to_string()
            };
            // Strip query string / fragment.
            if let Some(q) = clean.find(['?', '#']) {
                clean.truncate(q);
                clean.push_str("?[REDACTED]");
            }
            out.replace_range(start..end, &clean);
            cursor = start + clean.len();
        }
    }
    out
}

fn is_secret_token_core(core: &str) -> bool {
    let low = core.to_ascii_lowercase();
    if SECRET_TOKEN_PREFIXES
        .iter()
        .any(|p| low.starts_with(p) && core.len() >= p.len() + 6)
    {
        return true;
    }
    // JWT-like token (eyJ...)
    low.starts_with("eyj") && core.len() >= 16 && core.contains('.')
}

fn split_token_wrappers(tok: &str) -> (&str, &str, &str) {
    let is_wrap = |c: char| matches!(c, '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']' | '<' | '>' | '`');
    let start = tok.char_indices().find(|&(_, c)| !is_wrap(c)).map(|(i, _)| i).unwrap_or(tok.len());
    let end = tok
        .char_indices()
        .rev()
        .find(|&(_, c)| !is_wrap(c))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(start);
    if start >= end {
        return (tok, "", "");
    }
    (&tok[..start], &tok[start..end], &tok[end..])
}

fn redact_prefixed_tokens(s: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut redact_next = false;
    for tok in s.split_whitespace() {
        let (lead, core, trail) = split_token_wrappers(tok);
        let low = core.to_ascii_lowercase();
        if redact_next {
            parts.push(format!("{lead}[REDACTED]{trail}"));
            redact_next = false;
            continue;
        }
        if low == "bearer" {
            parts.push(tok.to_string());
            redact_next = true;
            continue;
        }
        if is_secret_token_core(core) {
            parts.push(format!("{lead}[REDACTED]{trail}"));
            continue;
        }
        if let Some((k, v)) = core.split_once('=') {
            let kl = k.to_ascii_lowercase();
            let (_, vc, _) = split_token_wrappers(v);
            if kl.contains("token")
                || kl.contains("api_key")
                || kl.contains("apikey")
                || kl.contains("secret")
                || kl.contains("password")
                || kl.contains("passwd")
                || is_secret_token_core(vc)
            {
                parts.push(format!("{lead}{k}=[REDACTED]{trail}"));
                continue;
            }
        }
        if let Some((k, _)) = core.split_once(':') {
            let kl = k.to_ascii_lowercase();
            if matches!(
                kl.as_str(),
                "x-api-key" | "authorization" | "bearer" | "cookie" | "x-auth-token"
            ) {
                parts.push(format!("{lead}{k}:[REDACTED]{trail}"));
                continue;
            }
        }
        parts.push(tok.to_string());
    }
    parts.join(" ")
}

fn redact_emails(s: &str) -> String {
    s.split(' ')
        .map(|tok| {
            let (lead, core, trail) = split_token_wrappers(tok);
            if let Some((local, dom)) = core.split_once('@') {
                if !local.is_empty()
                    && !local.contains('/')
                    && !local.contains('[')
                    && dom.contains('.')
                    && dom.len() >= 4
                {
                    format!("{lead}[EMAIL]{trail}")
                } else {
                    tok.to_string()
                }
            } else {
                tok.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_conf_masks_secrets_paths_urls_and_emails() {
        assert_eq!(
            redact_conf_line("rewrite_cloud_key_cmd = python F:\\secret\\gateway-key.py"),
            Some("rewrite_cloud_key_cmd = [REDACTED]".into())
        );
        assert_eq!(
            redact_conf_line("rewrite_cloud_api_key = sk-abcdefghijklmnop"),
            Some("rewrite_cloud_api_key = [REDACTED]".into())
        );
        assert_eq!(
            redact_conf_line("post_commit_hook = F:\\tools\\my-hook.exe"),
            Some("post_commit_hook = [REDACTED]".into())
        );
        assert_eq!(
            redact_conf_line("rewrite_cloud_url = https://alice:pass@example.com/v1/chat?token=xyz"),
            Some("rewrite_cloud_url = https://[REDACTED]@example.com/v1/chat?[REDACTED]".into())
        );
        assert_eq!(
            redact_conf_line("rewrite_cloud_url = HTTPS://alice:pass@Example.COM/v1?key=abc"),
            Some("rewrite_cloud_url = HTTPS://[REDACTED]@Example.COM/v1?[REDACTED]".into())
        );
        assert_eq!(
            redact_conf_line("model_dir = C:\\Users\\alice\\models\\xasr"),
            Some("model_dir = C:\\Users\\<USER>\\models\\xasr".into())
        );
        assert_eq!(
            redact_conf_line("post_rewrite_private ="),
            Some("post_rewrite_private =".into())
        );
        assert_eq!(
            redact_conf_line("twopass = false"),
            Some("twopass = false".into())
        );
        assert_eq!(
            redact_conf_line("twopass_model_dir = models/demo"),
            Some("twopass_model_dir = models/demo".into())
        );
        assert_eq!(redact_conf_line("# comment with secret=sk-1234567890"), None);
    }

    #[test]
    fn sanitize_log_preserves_telemetry_and_drops_utterance_even_with_keywords() {
        assert_eq!(
            sanitize_log_line("P post_id=7 tier=tier1 status=patched bs=2 ins=3 ms=412.5 spans=[(0, 2)]"),
            Some("P post_id=7 tier=tier1 status=patched bs=2 ins=3 ms=412.5 spans=[(0, 2)]".into())
        );
        assert_eq!(
            sanitize_log_line("R post_id=7 tier=tier1 status=reverted bs=3 ins=2"),
            Some("R post_id=7 tier=tier1 status=reverted bs=3 ins=2".into())
        );
        // Spoken text accidentally containing telemetry-sounding words must STILL be dropped completely.
        assert_eq!(
            sanitize_log_line("F  1200ms  (finish)  这是包含 timeout engine 启动 退出 v0. WARN ERROR ⚠ 的私人话   [raw] timeout engine"),
            None
        );
        assert_eq!(
            sanitize_log_line("P   192ms  我的启动密码和 timeout 参数   [raw] 我的启动密码  (12.3ms)"),
            None
        );
        assert_eq!(
            sanitize_log_line("F  400ms  (finish)  [sensitive redacted len=12]"),
            Some("F [sensitive redacted]".into())
        );
        // Multi-word disallowed fields like raw=hello world secret must drop ALL words in that field.
        let stripped = sanitize_log_line("P post_id=8 raw=hello world secret text=another secret status=expired ms=4001").unwrap();
        assert_eq!(stripped, "P post_id=8 status=expired ms=4001");
        assert!(!stripped.contains("secret"));
        assert!(!stripped.contains("hello"));
        assert!(!stripped.contains("world"));

        let red = redact_text_secrets(
            "\"sk-0123456789ab\" Authorization:BearerTok123 Authorization: Bearer secretTok123 Bearer:tok999 ghp_0123456789abcdef AIzaSyDummyToken12345 hf_abcdef123456 xai-abcdef123456 AKIAIOSFODNN7EXAMPLE (alice@example.com)",
        );
        for leaked in [
            "sk-0123456789ab",
            "BearerTok123",
            "secretTok123",
            "tok999",
            "ghp_0123456789abcdef",
            "AIzaSyDummyToken12345",
            "hf_abcdef123456",
            "xai-abcdef123456",
            "AKIAIOSFODNN7EXAMPLE",
            "alice@example.com",
        ] {
            assert!(!red.contains(leaked), "leaked token {leaked} in {red}");
        }
    }

    #[test]
    fn build_diag_bundle_omits_env_values_and_raw_logs() {
        let dir = std::env::temp_dir().join(format!("ouuutput-diag-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        std::fs::write(
            dir.join("ouuutput.conf"),
            "rewrite_cloud_api_key = sk-supersecret999\npost_rewrite_window_ms = 4000\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("logs/ouuutput-20270102-010101.log"),
            "F  500ms  (finish)  用户说过的敏感原话 engine timeout 启动\nP post_id=1 tier=tier2 status=patched bs=1 ins=2 ms=300.0\n",
        )
        .unwrap();
        let bundle = build_diag_bundle(&dir, 2, 50);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!bundle.contains("sk-supersecret999"));
        assert!(!bundle.contains("用户说过的敏感原话"));
        assert!(bundle.contains("post_rewrite_window_ms = 4000"));
        assert!(bundle.contains("P post_id=1 tier=tier2 status=patched"));
    }
}

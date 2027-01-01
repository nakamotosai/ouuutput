//! Explicit, editable hints. No observation of another app's edits, clipboard,
//! or history. The previous final is read-only and is never saved for the user.
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
pub const FILE: &str = "personal-words.txt";
fn lexical(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || ('\u{4e00}'..='\u{9fff}').contains(&c)
        || ('\u{3041}'..='\u{3096}').contains(&c)
        || ('\u{30a1}'..='\u{30fa}').contains(&c)
        || matches!(c, '々' | 'ー')
}
pub(crate) fn term(value: &str) -> Option<String> {
    let word = value.trim();
    // These literal technical symbols are not grammar delimiters. Reject
    // controls, quotes, slash, colon, commas, arrows, and comment prefixes.
    if !(2..=64).contains(&word.chars().count())
        || word.starts_with('#')
        || word.contains(" # ")
        || !word.chars().any(lexical)
        || !word
            .chars()
            .all(|c| lexical(c) || matches!(c, ' ' | '.' | '+' | '#' | '-' | '_'))
    {
        return None;
    }
    Some(word.to_owned())
}
pub(crate) fn match_key(value: &str) -> String {
    value
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}
pub(crate) fn normalize(text: &str) -> Result<String, &'static str> {
    let mut words: Vec<String> = Vec::new();
    let mut aliases: Vec<(String, String)> = Vec::new();
    let invalid =
        "每行可填 2–64 字的热词、错词 -> 正确词、或 !保留短语。支持汉字、日语假名、字母、数字及 . + # - _。";
    for line in text.trim_start_matches('\u{feff}').lines() {
        let word = line.trim();
        if word.is_empty() {
            continue;
        }
        let clean = if let Some(phrase) = word.strip_prefix('!') {
            format!("!{}", term(phrase).ok_or(invalid)?)
        } else if let Some((before, after)) = word.split_once("->") {
            let before = term(before).ok_or(invalid)?;
            let after = term(after).ok_or(invalid)?;
            if let Some((_, previous)) = aliases
                .iter()
                .find(|(src, _)| match_key(src) == match_key(&before))
            {
                if previous != &after {
                    return Err("同一个错词不能指向多个正确词，请保留一条。");
                }
                continue;
            } else {
                aliases.push((before.clone(), after.clone()));
            }
            format!("{before} -> {after}")
        } else {
            term(word).ok_or(invalid)?
        };
        // Match normalization is not an instruction to change the literal
        // output. Preserve distinctly spelled legacy words for user resolution.
        if !words.iter().any(|w| {
            w == &clean
                || (w.starts_with('!')
                    && clean.starts_with('!')
                    && match_key(w) == match_key(&clean))
        }) {
            words.push(clean);
        }
        if words.len() > 64 {
            return Err("最多可保存 64 条。请删去不常用的词再保存。");
        }
    }
    // An explicit correction already inserts its correct target into the
    // native ASR hint graph. Drop redundant standalone hints, including legacy
    // copies with exactly the same literal spelling. Keep conflicting legacy
    // capitalizations as separate records, rather than selecting one silently.
    words.retain(|line| {
        line.starts_with('!')
            || line.contains(" -> ")
            || !aliases.iter().any(|(_, target)| target == line)
    });
    Ok(words.join("\r\n"))
}

pub(crate) fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(m) if m.len() > 32_768 => Err(io::Error::other("vocabulary too large")),
        Ok(_) => fs::read_to_string(path).map(Some),
    }
}

pub(crate) struct Editor {
    pub(crate) path: PathBuf,
    pub(crate) initial: Option<String>,
    #[cfg(test)]
    pub(crate) reference: String,
}

impl Editor {
    pub(crate) fn save(&self, words: &str) -> Result<(), &'static str> {
        let clean = normalize(words)?;
        let tmp = self.path.with_extension("txt.tmp");
        let error = "无法写入词库。请检查文件夹权限和临时文件。";
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|_| error)?;
        let result = file
            .write_all(clean.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        let saved = if read(&self.path).as_ref().ok() != Some(&self.initial) {
            Err("文件已在外部改变。请取消并重新打开词库。")
        } else {
            result
                .and_then(|()| fs::rename(&tmp, &self.path))
                .map_err(|_| error)
        };
        if saved.is_err() {
            let _ = fs::remove_file(tmp);
        }
        saved
    }
}

/// Open the visual editor in the same Fluent style as the tray menu.
/// Recent recognized text is intentionally not displayed or retained here.
pub fn open(path: PathBuf, _recent: Option<String>) {
    crate::tray_menu::vocab_panel::open(path);
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_words_only() {
        assert_eq!(
            normalize(" \n ABC\nabc\n 语音输入  \r\n").unwrap(),
            "ABC\r\nabc\r\n语音输入"
        );
        assert_eq!(normalize("").unwrap(), "");
        for s in ["free:3", "bad/word", "abc # extra", "一", &"文".repeat(65)] {
            assert!(normalize(s).is_err(), "{s}");
        }
        assert!(normalize(&(0..65).map(|i| format!("tt{i}\n")).collect::<String>()).is_err());
    }
    #[test]
    fn explicit_corrections_and_exceptions() {
        assert_eq!(
            normalize("Claude\n cloud->Claude\n!cloud storage\n云 测试 -> 云端").unwrap(),
            "cloud -> Claude\r\n!cloud storage\r\n云 测试 -> 云端"
        );
        assert!(normalize("cloud -> Claude\nCLOUD -> Other").is_err());
        assert_eq!(
            normalize("skill\nSKILL\nscale -> skill\nskil -> skill\n!scale up").unwrap(),
            "SKILL\r\nscale -> skill\r\nskil -> skill\r\n!scale up"
        );
        for bad in [
            "cloud -> ",
            "a -> Claude",
            "cloud -> Claude -> Other",
            "!bad/format",
            "cloud -> bad:2",
        ] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn technical_words_and_japanese_are_safe_literal_terms() {
        for value in [
            "AGENTS.md",
            "C++",
            "C#",
            ".NET",
            "GPT-4o",
            "foo_bar",
            "node.js",
            "OpenAI API",
            "日本語",
            "こんにちは",
            "カタカナ",
            "東京テスト",
            "语音输入",
        ] {
            assert_eq!(term(value).as_deref(), Some(value));
            assert_eq!(normalize(value).as_deref(), Ok(value));
        }
        assert_eq!(
            normalize("AGENTS.md\nagents md -> AGENTS.md\nagents dot md -> AGENTS.md").unwrap(),
            "agents md -> AGENTS.md\r\nagents dot md -> AGENTS.md"
        );
        for bad in [
            "++",
            "#AI",
            "a/b",
            "a:b",
            "a,b",
            "a; b",
            "\"AGENTS.md\"",
            "a->b",
            "a\t b",
            "a\nb",
            "a\\b",
            "a|b",
        ] {
            assert!(term(bad).is_none(), "{bad}");
        }
        assert!(term(&"a".repeat(64)).is_some());
        assert!(term(&"a".repeat(65)).is_none());
    }
    #[test]
    fn edits_never_persist_the_reference_or_clobber_a_newer_copy() {
        let path = std::env::temp_dir().join(format!("ouuutput-words-{}.txt", std::process::id()));
        let e = Editor {
            path: path.clone(),
            initial: None,
            reference: "not in the file".into(),
        };
        assert_eq!(e.reference, "not in the file");
        assert!(!path.exists());
        e.save("词库").unwrap();
        assert!(e.save("覆盖").is_err());
        assert_eq!(read(&path).unwrap().unwrap(), "词库");
        let e = Editor {
            initial: read(&path).unwrap(),
            ..e
        };
        e.save("").unwrap();
        assert_eq!(read(&path).unwrap().unwrap(), "");
        fs::remove_file(path).unwrap();
    }
}

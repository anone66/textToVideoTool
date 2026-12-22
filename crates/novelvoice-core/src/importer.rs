//! 简体中文小说导入、编码自动识别、分章与文本清洗（含 Fish 冲突符转义）。

use chardetng::EncodingDetector;
use encoding_rs::{GB18030, UTF_8, UTF_16BE, UTF_16LE};
use novelvoice_domain::{Chapter, ChapterStatus};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

pub const DEFAULT_CHAPTER_PATTERN: &str = r"^\s*(?:第[零一二三四五六七八九十百千万两0-9]+[章节回](?:[\s\u3000:：、.\-—].*)?|(?:序章|序幕|楔子|引子|尾声|番外|后记|完本感言)(?:[\s\u3000:：、.\-—].*)?)$";
pub const DEFAULT_VOLUME_PATTERN: &str =
    r"^\s*(?:第[零一二三四五六七八九十百千万两0-9]+[卷部集篇](?:[\s\u3000:：、.\-—].*)?)$";

fn zero_width_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\u{200b}\u{200c}\u{200d}\u{2060}\u{feff}]").unwrap())
}

fn md_bold_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\*\*(.+?)\*\*|__(.+?)__").unwrap())
}

fn md_line_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:#{1,6}\s+|>\s+|[-*+]\s+)").unwrap())
}

fn reserved_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<\|[^|>]*\|>|<\||\|>").unwrap())
}

fn multi_blank_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\n{3,}").unwrap())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterDraft {
    pub index: i32,
    pub volume_name: String,
    pub title: String,
    pub raw_text: String,
    pub clean_text: String,
    pub char_count: i32,
}

/// 检测并解码简体中文小说文本，返回 `(文本内容, 编码名)`。
pub fn detect_and_decode(raw_bytes: &[u8], encoding_override: Option<&str>) -> (String, String) {
    if let Some(enc_name) = encoding_override.filter(|s| !s.trim().is_empty())
        && let Some(enc) = encoding_rs::Encoding::for_label(enc_name.trim().as_bytes()) {
            let (cow, _, _) = enc.decode(raw_bytes);
            return (cow.into_owned(), enc.name().to_ascii_lowercase());
        }

    if raw_bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let (cow, _, _) = UTF_8.decode(&raw_bytes[3..]);
        return (cow.into_owned(), "utf-8-sig".to_string());
    }
    if raw_bytes.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, _) = UTF_16LE.decode(&raw_bytes[2..]);
        return (cow.into_owned(), "utf-16le".to_string());
    }
    if raw_bytes.starts_with(&[0xFE, 0xFF]) {
        let (cow, _, _) = UTF_16BE.decode(&raw_bytes[2..]);
        return (cow.into_owned(), "utf-16be".to_string());
    }

    // 优先严格尝试 UTF-8
    if let Ok(s) = std::str::from_utf8(raw_bytes) {
        return (s.to_string(), "utf-8".to_string());
    }

    // 简中 TXT 最常见的 GB18030（严格超集，兼容 GBK/GB2312）
    let (gb_cow, _, had_errors) = GB18030.decode(raw_bytes);
    if !had_errors {
        return (gb_cow.into_owned(), "gb18030".to_string());
    }

    // 使用 chardetng 启发式检测
    let mut detector = EncodingDetector::new();
    detector.feed(raw_bytes, true);
    let detected = detector.guess(None, true);
    let (cow, _, _) = detected.decode(raw_bytes);
    (cow.into_owned(), detected.name().to_ascii_lowercase())
}

/// 转义原文中会被 Fish Audio 误识别为指令/保留符/Markdown 的字符。
pub fn escape_fish_conflicts(text: &str) -> String {
    let s = reserved_token_re().replace_all(text, "");
    let s = s
        .replace('[', "【")
        .replace(']', "】")
        .replace('<', "〈")
        .replace('>', "〉");
    let s = md_bold_re()
        .replace_all(&s, |caps: &regex::Captures<'_>| {
            caps.get(1)
                .or_else(|| caps.get(2))
                .map(|m| m.as_str().to_string())
                .unwrap_or_default()
        })
        .into_owned();
    s.split('\n')
        .map(|line| md_line_prefix_re().replace(line, "").into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 清洗文本并返回 `(清洗后文本, 被过滤的广告行列表)`。
fn clean_novel_text_with_compiled(
    text: &str,
    compiled_ads: &[Regex],
) -> (String, Vec<String>) {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let normalized = zero_width_re().replace_all(&normalized, "");

    let mut kept_lines = Vec::new();
    let mut removed_lines = Vec::new();

    for raw_line in normalized.split('\n') {
        let line = raw_line.trim().trim_matches('\u{3000}').trim();
        if line.is_empty() {
            kept_lines.push(String::new());
            continue;
        }
        if !compiled_ads.is_empty() && compiled_ads.iter().any(|rx| rx.is_match(line)) {
            removed_lines.push(line.to_string());
            continue;
        }
        kept_lines.push(line.to_string());
    }

    let joined = kept_lines.join("\n");
    let joined = multi_blank_re().replace_all(&joined, "\n\n").trim().to_string();
    let cleaned = escape_fish_conflicts(&joined);
    (cleaned, removed_lines)
}

pub fn clean_novel_text(
    text: &str,
    ad_patterns: &[String],
    remove_ads: bool,
) -> (String, Vec<String>) {
    let compiled_ads: Vec<Regex> = if remove_ads {
        ad_patterns
            .iter()
            .filter_map(|p| RegexBuilder::new(p).case_insensitive(true).build().ok())
            .collect()
    } else {
        Vec::new()
    };
    clean_novel_text_with_compiled(text, &compiled_ads)
}

/// 按正则识别卷/章标题，返回待导入的章节草稿列表。
pub fn split_chapters(
    text: &str,
    pattern: &str,
    volume_pattern: &str,
    ad_patterns: &[String],
    remove_ads: bool,
) -> Result<Vec<ChapterDraft>, String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let chapter_rx =
        Regex::new(pattern).map_err(|e| format!("章节正则语法错误：{e}"))?;
    let volume_rx = if volume_pattern.trim().is_empty() {
        None
    } else {
        Some(Regex::new(volume_pattern).map_err(|e| format!("卷标题正则语法错误：{e}"))?)
    };

    let mut raw_sections: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut current_volume = String::new();
    let mut current_title: Option<String> = None;
    let mut buffer: Vec<String> = Vec::new();

    for line in normalized.split('\n') {
        let stripped = line.trim().trim_matches('\u{3000}').trim();
        let char_len = stripped.chars().count();

        if let Some(vrx) = &volume_rx
            && !stripped.is_empty() && char_len <= 45 && vrx.is_match(stripped) {
                if let Some(title) = current_title.take() {
                    if buffer.iter().any(|x| !x.trim().is_empty()) {
                        raw_sections.push((current_volume.clone(), title, std::mem::take(&mut buffer)));
                    } else {
                        buffer.clear();
                    }
                }
                current_volume = stripped.to_string();
                continue;
            }

        if !stripped.is_empty() && char_len <= 50 && chapter_rx.is_match(stripped) {
            if let Some(prev_title) = current_title.take() {
                raw_sections.push((current_volume.clone(), prev_title, std::mem::take(&mut buffer)));
            } else if buffer.iter().any(|x| !x.trim().is_empty()) {
                raw_sections.push((
                    current_volume.clone(),
                    "序言".to_string(),
                    std::mem::take(&mut buffer),
                ));
            }
            current_title = Some(stripped.to_string());
        } else {
            buffer.push(line.to_string());
        }
    }

    if let Some(title) = current_title {
        raw_sections.push((current_volume, title, buffer));
    } else if buffer.iter().any(|x| !x.trim().is_empty()) {
        raw_sections.push((current_volume, "第1章 正文".to_string(), buffer));
    }

    let compiled_ads: Vec<Regex> = if remove_ads {
        ad_patterns
            .iter()
            .filter_map(|p| RegexBuilder::new(p).case_insensitive(true).build().ok())
            .collect()
    } else {
        Vec::new()
    };

    let mut drafts = Vec::new();
    let mut idx = 1i32;
    for (vol, title, lines) in raw_sections {
        let raw_body = lines.join("\n").trim().to_string();
        if raw_body.is_empty() {
            continue;
        }
        let (clean_body, _) = clean_novel_text_with_compiled(&raw_body, &compiled_ads);
        if clean_body.is_empty() {
            continue;
        }
        let clean_title = escape_fish_conflicts(title.trim());
        let char_count = clean_body.chars().filter(|&c| c != '\n').count() as i32;
        drafts.push(ChapterDraft {
            index: idx,
            volume_name: vol,
            title: clean_title,
            raw_text: raw_body,
            clean_text: clean_body,
            char_count,
        });
        idx += 1;
    }

    Ok(drafts)
}

pub fn import_txt_file(
    file_path: &Path,
    encoding_override: Option<&str>,
    pattern: &str,
    volume_pattern: &str,
    ad_patterns: &[String],
) -> Result<(String, Vec<ChapterDraft>), String> {
    let raw_bytes = fs::read(file_path).map_err(|e| format!("读取小说文件失败：{e}"))?;
    let (text, enc) = detect_and_decode(&raw_bytes, encoding_override);
    let drafts = split_chapters(&text, pattern, volume_pattern, ad_patterns, true)?;
    Ok((enc, drafts))
}

pub fn drafts_to_chapters(drafts: &[ChapterDraft], start_index: i32) -> Vec<Chapter> {
    drafts
        .iter()
        .enumerate()
        .map(|(offset, d)| {
            let idx = start_index + offset as i32;
            Chapter {
                id: format!("c{idx:04}"),
                volume_name: d.volume_name.clone(),
                chapter_index: idx,
                title: d.title.clone(),
                raw_text: d.raw_text.clone(),
                clean_text: d.clean_text.clone(),
                char_count: d.char_count,
                status: ChapterStatus::Raw,
                ..Default::default()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_gb18030_and_splits_chapters_with_fish_escaping() {
        let novel = "第一卷 初出茅庐\n第一章 风起[测试]\n“你好，<世界>！”\n求月票求订阅\n\n第二章 剑鸣\n**他拔出了长剑。**";
        let (encoded, _, _) = GB18030.encode(novel);
        let (decoded, enc) = detect_and_decode(&encoded, None);
        assert_eq!(enc, "gb18030");
        assert!(decoded.contains("第一章"));

        let ads = vec!["求月票".to_string()];
        let drafts = split_chapters(
            &decoded,
            DEFAULT_CHAPTER_PATTERN,
            DEFAULT_VOLUME_PATTERN,
            &ads,
            true,
        )
        .unwrap();
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts[0].volume_name, "第一卷 初出茅庐");
        assert_eq!(drafts[0].title, "第一章 风起【测试】");
        assert!(drafts[0].clean_text.contains("〈世界〉"));
        assert!(!drafts[0].clean_text.contains("求月票"));
        assert_eq!(drafts[1].clean_text, "他拔出了长剑。");
    }
}

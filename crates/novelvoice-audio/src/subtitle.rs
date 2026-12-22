//! 采样级时间轴切分、长句二次分屏、SRT / LRC 字幕编码与分镜时间对齐。

use novelvoice_domain::{
    Segment, SegmentType, StoryboardShot, SubtitleCue, SubtitleSettings, TimelineEntry,
};
use regex::Regex;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use crate::decode::AudioError;
use crate::encode::AudioMetadata;

fn multi_ws_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

fn control_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"<\|phoneme_start\|>.*?<\|phoneme_end\|>|\[[^\]\n]{1,40}\]|</?[a-zA-Z_][a-zA-Z0-9_-]*>")
            .unwrap()
    })
}

/// 清洗用于字幕展示的文本：去除可能混入的标签、换行与多余空白。
pub fn clean_subtitle_text(raw: &str) -> String {
    let stripped = control_tag_re().replace_all(raw, "");
    multi_ws_re().replace_all(stripped.trim(), " ").trim().to_string()
}

/// 计算一段中文/中英混排文本的朗读时间权重（字数 + 标点停顿等效权重）。
pub fn speech_weight(text: &str) -> f64 {
    let mut w = 0.0f64;
    for ch in text.chars() {
        if ch.is_whitespace() {
            continue;
        }
        match ch {
            '。' | '！' | '？' | '!' | '?' | '；' | ';' | '…' => w += 1.2,
            '，' | '、' | ',' | '：' | ':' | '—' => w += 0.6,
            '“' | '”' | '‘' | '’' | '「' | '」' | '『' | '』' | '"' | '\'' | '（' | '）' | '(' | ')' | '《' | '》' => {}
            _ => w += 1.0,
        }
    }
    w.max(1.0)
}

/// 将一个 Clip（单句或合并句组）的精确采样区间 `[start_ms, end_ms]` 分配给其覆盖的每个 Segment。
pub fn allocate_clip_group_timings(
    segs: &[&Segment],
    start_ms: u64,
    end_ms: u64,
    speaker_names: &HashMap<String, String>,
) -> Vec<TimelineEntry> {
    if segs.is_empty() {
        return Vec::new();
    }
    let total_dur = end_ms.saturating_sub(start_ms);
    let is_merged = segs.len() > 1;

    let mut weights: Vec<f64> = Vec::with_capacity(segs.len());
    for (idx, seg) in segs.iter().enumerate() {
        let cleaned = clean_subtitle_text(&seg.raw_text);
        let mut w = speech_weight(&cleaned);
        if is_merged && idx + 1 < segs.len() && seg.pause_after_ms > 0 {
            // 句间停顿按 250ms ≈ 1 字折算权重，贴近自然语流
            w += (seg.pause_after_ms.clamp(0, 1500) as f64) / 250.0;
        }
        weights.push(w);
    }
    let weight_sum: f64 = weights.iter().sum::<f64>().max(1.0);

    let mut entries = Vec::with_capacity(segs.len());
    let mut acc_weight = 0.0f64;
    let mut cur_start = start_ms;

    for (idx, seg) in segs.iter().enumerate() {
        acc_weight += weights[idx];
        let seg_end = if idx + 1 == segs.len() {
            end_ms
        } else {
            let ratio = (acc_weight / weight_sum).clamp(0.0, 1.0);
            let candidate = start_ms + ((total_dur as f64) * ratio).round() as u64;
            candidate.clamp(cur_start, end_ms)
        };
        let spk_name = speaker_names
            .get(&seg.speaker_id)
            .cloned()
            .unwrap_or_else(|| {
                if seg.speaker_id == "narrator" {
                    "旁白".to_string()
                } else {
                    seg.speaker_id.clone()
                }
            });
        entries.push(TimelineEntry {
            segment_id: seg.id.clone(),
            seq_order: seg.seq_order,
            speaker_id: seg.speaker_id.clone(),
            speaker_name: spk_name,
            seg_type: seg.seg_type,
            raw_text: clean_subtitle_text(&seg.raw_text),
            start_ms: cur_start,
            end_ms: seg_end.max(cur_start),
            is_estimated_within_merge: is_merged,
        });
        cur_start = seg_end.max(cur_start);
    }

    entries
}

/// 按标点优先、字数上限兜底切分超长句，避免单屏字幕溢出或碎片过短。
fn split_text_for_screen(text: &str, max_chars: usize) -> Vec<String> {
    let cleaned = text.trim();
    if cleaned.is_empty() {
        return Vec::new();
    }
    let max_c = max_chars.max(8);
    if cleaned.chars().count() <= max_c {
        return vec![cleaned.to_string()];
    }

    let is_strong = |c: char| matches!(c, '。' | '！' | '？' | '!' | '?' | '；' | ';' | '…');
    let is_weak = |c: char| matches!(c, '，' | '、' | ',' | '：' | ':' | '—');
    let is_closing = |c: char| matches!(c, '”' | '’' | '」' | '』' | '》' | '）' | ')' | '"' | ']');

    // 先按标点切分成自然子句
    let chars: Vec<char> = cleaned.chars().collect();
    let mut clauses: Vec<String> = Vec::new();
    let mut buf = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        buf.push(ch);
        if is_strong(ch) || is_weak(ch) {
            // 吸收紧随其后的闭合引号/省略号
            while i + 1 < chars.len() && (is_closing(chars[i + 1]) || chars[i + 1] == '…') {
                i += 1;
                buf.push(chars[i]);
            }
            let t = buf.trim().to_string();
            if !t.is_empty() {
                clauses.push(t);
            }
            buf.clear();
        }
        i += 1;
    }
    if !buf.trim().is_empty() {
        clauses.push(buf.trim().to_string());
    }

    // 贪心合并短子句至不超过 max_c；超长单子句按字数等分
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for clause in clauses {
        let clause_len = clause.chars().count();
        if clause_len > max_c {
            if !cur.is_empty() {
                chunks.push(std::mem::take(&mut cur));
            }
            // 等分超长无标点子句，避免最后一片过短
            let parts = clause_len.div_ceil(max_c);
            let per = clause_len.div_ceil(parts);
            let cvec: Vec<char> = clause.chars().collect();
            for slice in cvec.chunks(per) {
                let s: String = slice.iter().collect();
                if !s.trim().is_empty() {
                    chunks.push(s.trim().to_string());
                }
            }
            continue;
        }
        let cur_len = cur.chars().count();
        if cur_len > 0 && cur_len + clause_len > max_c {
            chunks.push(std::mem::take(&mut cur));
        }
        cur.push_str(&clause);
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }

    // 若最后一片太短（<= 4 字）且前一片存在且合并后不严重超限（<= max_c + 5），并入前一片
    if chunks.len() >= 2 {
        let last_len = chunks.last().unwrap().chars().count();
        let prev_len = chunks[chunks.len() - 2].chars().count();
        if last_len <= 4 && prev_len + last_len <= max_c + 5 {
            let tail = chunks.pop().unwrap();
            chunks.last_mut().unwrap().push_str(&tail);
        }
    }

    chunks
}

/// 由片段时间轴生成严格单调、无重叠的单屏字幕条目列表。
pub fn build_subtitle_cues(
    entries: &[TimelineEntry],
    settings: &SubtitleSettings,
) -> Vec<SubtitleCue> {
    let mut cues: Vec<SubtitleCue> = Vec::new();
    let max_chars = settings.max_chars_per_cue.max(8);
    let min_dur = settings.min_cue_duration_ms.max(100);

    for entry in entries {
        if entry.seg_type == SegmentType::SceneBreak {
            continue;
        }
        let base_text = clean_subtitle_text(&entry.raw_text);
        if base_text.is_empty() {
            continue;
        }
        let prefix = if settings.include_speaker_prefix
            && entry.seg_type == SegmentType::Dialogue
            && !matches!(entry.speaker_id.as_str(), "narrator" | "system" | "crowd" | "unknown")
            && !entry.speaker_name.trim().is_empty()
        {
            format!("{}：", entry.speaker_name.trim())
        } else {
            String::new()
        };

        let full_text = if prefix.is_empty() {
            base_text
        } else {
            format!("{prefix}{base_text}")
        };

        let pieces = split_text_for_screen(&full_text, max_chars);
        if pieces.is_empty() {
            continue;
        }

        let seg_start = entry.start_ms;
        let seg_end = entry.end_ms.max(seg_start + 1);
        let seg_dur = seg_end - seg_start;

        if pieces.len() == 1 {
            let prev_end = cues.last().map(|c| c.end_ms).unwrap_or(0);
            let s = seg_start.max(prev_end);
            let e = seg_end.max(s + min_dur.min(seg_dur.max(1)));
            cues.push(SubtitleCue {
                index: cues.len() + 1,
                segment_id: entry.segment_id.clone(),
                speaker_id: entry.speaker_id.clone(),
                speaker_name: entry.speaker_name.clone(),
                start_ms: s,
                end_ms: e,
                text: pieces[0].clone(),
            });
            continue;
        }

        let weights: Vec<f64> = pieces.iter().map(|p| speech_weight(p)).collect();
        let w_sum: f64 = weights.iter().sum::<f64>().max(1.0);
        let prev_end = cues.last().map(|c| c.end_ms).unwrap_or(0);
        let eff_start = seg_start.max(prev_end);
        let eff_end = seg_end.max(eff_start + 1);
        let eff_dur = eff_end - eff_start;
        let mut cur_s = eff_start;
        let mut acc_w = 0.0f64;

        for (i, piece) in pieces.iter().enumerate() {
            acc_w += weights[i];
            let next_e = if i + 1 == pieces.len() {
                eff_end
            } else {
                let ratio = (acc_w / w_sum).clamp(0.0, 1.0);
                let cand = eff_start + ((eff_dur as f64) * ratio).round() as u64;
                let remaining = (pieces.len() - 1 - i) as u64;
                let max_e = eff_end.saturating_sub(remaining);
                cand.clamp(cur_s + 1, max_e.max(cur_s + 1))
            };
            cues.push(SubtitleCue {
                index: cues.len() + 1,
                segment_id: entry.segment_id.clone(),
                speaker_id: entry.speaker_id.clone(),
                speaker_name: entry.speaker_name.clone(),
                start_ms: cur_s,
                end_ms: next_e.max(cur_s + 1),
                text: piece.clone(),
            });
            cur_s = next_e.max(cur_s + 1);
        }
    }

    // 最终防重叠与最小展示时长修正（不越过下一条 start_ms）
    for i in 0..cues.len() {
        cues[i].index = i + 1;
        let next_start = cues.get(i + 1).map(|c| c.start_ms);
        if cues[i].end_ms <= cues[i].start_ms {
            cues[i].end_ms = cues[i].start_ms + 100;
        }
        if let Some(ns) = next_start
            && cues[i].end_ms > ns {
                cues[i].end_ms = ns.max(cues[i].start_ms + 1);
            }
    }

    cues
}

pub fn format_srt_timestamp(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms % 3_600_000) / 60_000;
    let seconds = (ms % 60_000) / 1000;
    let millis = ms % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02},{millis:03}")
}

pub fn format_srt(cues: &[SubtitleCue]) -> String {
    let mut out = String::new();
    for (idx, cue) in cues.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n",
            idx + 1,
            format_srt_timestamp(cue.start_ms),
            format_srt_timestamp(cue.end_ms),
            cue.text
        ));
    }
    out
}

pub fn write_srt_file(cues: &[SubtitleCue], path: &Path) -> Result<(), AudioError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = novelvoice_infra::unique_temp_path(path, "srt");
    fs::write(&tmp, format_srt(cues).as_bytes())?;
    novelvoice_infra::replace_file_atomic(&tmp, path)?;
    Ok(())
}

pub fn format_lrc_timestamp(ms: u64) -> String {
    let total_cs = (ms + 5) / 10; // 四舍五入到百分秒
    let minutes = total_cs / 6000;
    let seconds = (total_cs % 6000) / 100;
    let cs = total_cs % 100;
    format!("[{minutes:02}:{seconds:02}.{cs:02}]")
}

pub fn format_lrc(cues: &[SubtitleCue], meta: &AudioMetadata) -> String {
    let mut out = String::new();
    if !meta.chapter_title.trim().is_empty() {
        out.push_str(&format!("[ti:{}]\n", meta.chapter_title.trim()));
    }
    if !meta.author.trim().is_empty() {
        out.push_str(&format!("[ar:{}]\n", meta.author.trim()));
    }
    if !meta.book_title.trim().is_empty() {
        out.push_str(&format!("[al:{}]\n", meta.book_title.trim()));
    }
    out.push_str("[by:NovelVoice Studio]\n");
    for cue in cues {
        out.push_str(&format!(
            "{}{}\n",
            format_lrc_timestamp(cue.start_ms),
            cue.text.replace('\n', " ")
        ));
    }
    out
}

pub fn write_lrc_file(
    cues: &[SubtitleCue],
    meta: &AudioMetadata,
    path: &Path,
) -> Result<(), AudioError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = novelvoice_infra::unique_temp_path(path, "lrc");
    fs::write(&tmp, format_lrc(cues, meta).as_bytes())?;
    novelvoice_infra::replace_file_atomic(&tmp, path)?;
    Ok(())
}

/// 将分镜镜头列表的 `start_ms` / `end_ms` 无缝对齐到章节音频时间轴，消除镜头间黑屏缝隙。
pub fn align_shots_to_timeline(
    shots: &mut [StoryboardShot],
    entries: &[TimelineEntry],
    total_duration_ms: u64,
) {
    if shots.is_empty() {
        return;
    }
    let by_seg: HashMap<&str, &TimelineEntry> = entries
        .iter()
        .map(|e| (e.segment_id.as_str(), e))
        .collect();

    // 1. 先重置并按覆盖的首尾片段确定原始起止时间（避免残留旧时间戳污染）
    for shot in shots.iter_mut() {
        shot.start_ms = 0;
        shot.end_ms = 0;
        let mut min_s: Option<u64> = None;
        let mut max_e: Option<u64> = None;
        for sid in &shot.segment_ids {
            if let Some(ent) = by_seg.get(sid.as_str()) {
                min_s = Some(min_s.map_or(ent.start_ms, |v| v.min(ent.start_ms)));
                max_e = Some(max_e.map_or(ent.end_ms, |v| v.max(ent.end_ms)));
            }
        }
        if let (Some(s), Some(e)) = (min_s, max_e) {
            shot.start_ms = s;
            shot.end_ms = e.max(s);
        }
    }

    // 2. 首镜从 0 开始无缝承接，相邻镜头首尾衔接，末镜对齐音频总时长
    let dur = if total_duration_ms > 0 {
        total_duration_ms
    } else {
        shots.iter().map(|s| s.end_ms).max().unwrap_or(0)
    };
    if dur == 0 {
        return;
    }

    shots[0].start_ms = 0;
    for i in 0..shots.len() {
        if i + 1 < shots.len() {
            let next_start = shots[i + 1].start_ms;
            let boundary = if next_start > shots[i].start_ms {
                next_start
            } else {
                // 若后镜尚未匹配到时间，按剩余镜头均分
                let remaining = (shots.len() - i) as u64;
                let rem_dur = dur.saturating_sub(shots[i].start_ms);
                shots[i].start_ms + (rem_dur / remaining).max(1)
            };
            shots[i].end_ms = boundary.min(dur);
            shots[i + 1].start_ms = shots[i].end_ms;
        } else {
            shots[i].end_ms = dur.max(shots[i].start_ms + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_merged_group_timings_monotonically_and_splits_long_lines() {
        let s1 = Segment {
            id: "c1-p1-s1".to_string(),
            seq_order: 1,
            seg_type: SegmentType::Narration,
            speaker_id: "narrator".to_string(),
            raw_text: "雨夜，破庙的木门被人一脚踹开，冷风夹杂着雨水灌入大殿，摇曳的烛火瞬间熄灭。".to_string(),
            pause_after_ms: 300,
            ..Default::default()
        };
        let s2 = Segment {
            id: "c1-p1-s2".to_string(),
            seq_order: 2,
            seg_type: SegmentType::Dialogue,
            speaker_id: "char_a".to_string(),
            raw_text: "谁在那里？".to_string(),
            pause_after_ms: 250,
            ..Default::default()
        };
        let mut names = HashMap::new();
        names.insert("narrator".to_string(), "旁白".to_string());
        names.insert("char_a".to_string(), "林风".to_string());

        let entries = allocate_clip_group_timings(&[&s1, &s2], 1000, 9000, &names);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].start_ms, 1000);
        assert_eq!(entries[1].end_ms, 9000);
        assert!(entries[0].end_ms > entries[0].start_ms);
        assert_eq!(entries[0].end_ms, entries[1].start_ms);
        assert!(entries[0].is_estimated_within_merge);

        let cfg = SubtitleSettings {
            include_speaker_prefix: true,
            max_chars_per_cue: 18,
            ..Default::default()
        };
        let cues = build_subtitle_cues(&entries, &cfg);
        assert!(cues.len() >= 3);
        assert!(cues.last().unwrap().text.starts_with("林风："));
        for w in cues.windows(2) {
            assert!(w[0].start_ms < w[0].end_ms);
            assert!(w[0].end_ms <= w[1].start_ms);
        }

        let srt = format_srt(&cues);
        assert!(srt.contains("00:00:01,000 --> "));
        let lrc = format_lrc(
            &cues,
            &AudioMetadata {
                book_title: "雪中".into(),
                author: "烽火".into(),
                chapter_title: "第一章".into(),
                track_no: 1,
            },
        );
        assert!(lrc.contains("[ti:第一章]"));
        assert!(lrc.contains("[00:01.00]"));
    }

    #[test]
    fn aligns_storyboard_shots_seamlessly_across_full_duration() {
        let entries = vec![
            TimelineEntry {
                segment_id: "s1".into(),
                start_ms: 800,
                end_ms: 3000,
                ..Default::default()
            },
            TimelineEntry {
                segment_id: "s2".into(),
                start_ms: 3400,
                end_ms: 7200,
                ..Default::default()
            },
        ];
        let mut shots = vec![
            StoryboardShot {
                id: "sh0".into(),
                shot_index: 0,
                segment_ids: vec!["s1".into()],
                ..Default::default()
            },
            StoryboardShot {
                id: "sh1".into(),
                shot_index: 1,
                segment_ids: vec!["s2".into()],
                ..Default::default()
            },
        ];
        align_shots_to_timeline(&mut shots, &entries, 8500);
        assert_eq!(shots[0].start_ms, 0);
        assert_eq!(shots[0].end_ms, 3400);
        assert_eq!(shots[1].start_ms, 3400);
        assert_eq!(shots[1].end_ms, 8500);
    }
}

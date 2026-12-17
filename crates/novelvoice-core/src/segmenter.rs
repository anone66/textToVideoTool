//! 简体中文小说规则预切分器：按段落、引号与长句切分为单句/片段（不拆开 ……/？！ 等连续标点）。

use novelvoice_domain::{Segment, SegmentType, ValidationState};
use regex::Regex;
use std::sync::OnceLock;

fn scene_break_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\s*＊\-—_=＝~～☆★·•●◆◇■□#]{3,}$").unwrap())
}

fn quote_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(“[^”\n]+”|「[^」\n]+」|『[^』\n]+』|"[^"\n]+")"#).unwrap())
}

fn sentence_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"[^。！？!?…；;]+(?:[。！？!?…；;]+[”’」』》）\]】]*|$)").unwrap()
    })
}

fn soft_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^，,、：:]+(?:[，,、：:]+|$)").unwrap())
}

fn leadin_colon_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[：:]$").unwrap())
}

fn strong_end_punct_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[。！？!?…；;][”’」』》）\]】]*$").unwrap())
}

pub fn is_scene_break(line: &str) -> bool {
    let s = line.trim();
    !s.is_empty() && scene_break_re().is_match(s)
}

fn tokenize_by_re<'a>(text: &'a str, pattern: &Regex) -> Vec<&'a str> {
    pattern
        .find_iter(text)
        .map(|m| m.as_str())
        .filter(|s| !s.is_empty())
        .collect()
}

fn split_long_piece(text: &str, max_chars: usize) -> Vec<String> {
    let s = text.trim();
    if s.is_empty() {
        return Vec::new();
    }
    if s.chars().count() <= max_chars {
        return vec![s.to_string()];
    }

    let sentences = tokenize_by_re(s, sentence_token_re());
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();

    let flush = |cur: &mut String, out: &mut Vec<String>| {
        let trimmed = cur.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
        cur.clear();
    };

    for sent in sentences {
        let sent_len = sent.chars().count();
        if sent_len > max_chars {
            flush(&mut current, &mut chunks);
            let sub_parts = tokenize_by_re(sent, soft_token_re());
            let mut sub_cur = String::new();
            for sp in sub_parts {
                let sp_len = sp.chars().count();
                if sp_len > max_chars {
                    flush(&mut sub_cur, &mut chunks);
                    let chars: Vec<char> = sp.chars().collect();
                    for chunk in chars.chunks(max_chars) {
                        let piece: String = chunk.iter().collect();
                        let t = piece.trim();
                        if !t.is_empty() {
                            chunks.push(t.to_string());
                        }
                    }
                } else if sub_cur.chars().count() + sp_len > max_chars {
                    flush(&mut sub_cur, &mut chunks);
                    sub_cur.push_str(sp);
                } else {
                    sub_cur.push_str(sp);
                }
            }
            flush(&mut sub_cur, &mut chunks);
        } else if current.chars().count() + sent_len > max_chars {
            flush(&mut current, &mut chunks);
            current.push_str(sent);
        } else {
            current.push_str(sent);
        }
    }

    flush(&mut current, &mut chunks);
    chunks
}

fn split_paragraph_by_quotes(paragraph: &str) -> Vec<(SegmentType, String)> {
    let mut pieces = Vec::new();
    let mut last_end = 0usize;

    for m in quote_re().find_iter(paragraph) {
        if m.start() > last_end {
            let before = paragraph[last_end..m.start()].trim();
            if !before.is_empty() {
                pieces.push((SegmentType::Narration, before.to_string()));
            }
        }
        let quoted = m.as_str().trim();
        if !quoted.is_empty() {
            pieces.push((SegmentType::Dialogue, quoted.to_string()));
        }
        last_end = m.end();
    }

    if last_end < paragraph.len() {
        let tail = paragraph[last_end..].trim();
        if !tail.is_empty() {
            pieces.push((SegmentType::Narration, tail.to_string()));
        }
    }

    if pieces.is_empty() && !paragraph.trim().is_empty() {
        pieces.push((SegmentType::Narration, paragraph.trim().to_string()));
    }

    pieces
}

#[derive(Debug, Clone)]
pub struct SegmentOptions {
    pub chapter_title: String,
    pub include_title: bool,
    pub max_segment_chars: usize,
    pub pause_sentence_ms: i32,
    pub pause_speaker_switch_ms: i32,
    pub pause_paragraph_ms: i32,
    pub pause_scene_break_ms: i32,
}

impl Default for SegmentOptions {
    fn default() -> Self {
        Self {
            chapter_title: String::new(),
            include_title: false,
            max_segment_chars: 180,
            pause_sentence_ms: 250,
            pause_speaker_switch_ms: 350,
            pause_paragraph_ms: 600,
            pause_scene_break_ms: 1500,
        }
    }
}

pub fn segment_chapter(
    chapter_id: &str,
    clean_text: &str,
    opts: &SegmentOptions,
) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut seq = 1i32;

    if opts.include_title && !opts.chapter_title.trim().is_empty() {
        let t = opts.chapter_title.trim().to_string();
        segments.push(Segment {
            id: format!("{chapter_id}-p000-s01"),
            chapter_id: chapter_id.to_string(),
            seq_order: seq,
            seg_type: SegmentType::Title,
            speaker_id: "narrator".to_string(),
            raw_text: t.clone(),
            annotated_text: t,
            pause_after_ms: opts.pause_paragraph_ms,
            confidence: 1.0,
            validation_state: ValidationState::Ok,
            ..Default::default()
        });
        seq += 1;
    }

    let paragraphs: Vec<&str> = clean_text
        .split('\n')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();

    for (p_offset, para) in paragraphs.into_iter().enumerate() {
        let p_idx = p_offset + 1;
        if is_scene_break(para) {
            segments.push(Segment {
                id: format!("{chapter_id}-p{p_idx:03}-s01"),
                chapter_id: chapter_id.to_string(),
                seq_order: seq,
                seg_type: SegmentType::SceneBreak,
                speaker_id: "narrator".to_string(),
                raw_text: para.to_string(),
                annotated_text: String::new(),
                pause_after_ms: opts.pause_scene_break_ms,
                confidence: 1.0,
                validation_state: ValidationState::Ok,
                ..Default::default()
            });
            seq += 1;
            continue;
        }

        let raw_pieces = split_paragraph_by_quotes(para);
        let mut sub_idx = 1usize;
        let mut para_segs: Vec<Segment> = Vec::new();

        for (seg_type, piece_text) in raw_pieces {
            let has_unmatched_quote = seg_type == SegmentType::Narration
                && (piece_text.matches('“').count() != piece_text.matches('”').count()
                    || piece_text.matches('「').count() != piece_text.matches('」').count());
            let chunks = split_long_piece(&piece_text, opts.max_segment_chars.max(20));
            for chunk in chunks {
                let speaker = if seg_type == SegmentType::Narration {
                    "narrator"
                } else {
                    "unknown"
                };
                para_segs.push(Segment {
                    id: format!("{chapter_id}-p{p_idx:03}-s{sub_idx:02}"),
                    chapter_id: chapter_id.to_string(),
                    seq_order: seq,
                    seg_type,
                    speaker_id: speaker.to_string(),
                    raw_text: chunk.clone(),
                    annotated_text: chunk,
                    pause_after_ms: opts.pause_sentence_ms,
                    confidence: if has_unmatched_quote { 0.5 } else { 1.0 },
                    validation_state: ValidationState::Ok,
                    ..Default::default()
                });
                seq += 1;
                sub_idx += 1;
            }
        }

        let len = para_segs.len();
        for i in 0..len {
            if i == len - 1 {
                para_segs[i].pause_after_ms = opts.pause_paragraph_ms;
            } else {
                let cur_type = para_segs[i].seg_type;
                let next_type = para_segs[i + 1].seg_type;
                let raw_stripped = para_segs[i].raw_text.trim();
                if cur_type != next_type {
                    if cur_type == SegmentType::Narration && leadin_colon_re().is_match(raw_stripped) {
                        para_segs[i].pause_after_ms =
                            240.max((opts.pause_speaker_switch_ms as f64 * 0.65) as i32);
                    } else {
                        para_segs[i].pause_after_ms = opts.pause_speaker_switch_ms;
                    }
                } else if !strong_end_punct_re().is_match(raw_stripped) {
                    para_segs[i].pause_after_ms = 140.max(opts.pause_sentence_ms.min(180));
                } else {
                    para_segs[i].pause_after_ms = opts.pause_sentence_ms;
                }
            }
        }

        segments.extend(para_segs);
    }

    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_quotes_preserves_ellipsis_and_sets_pauses() {
        let text = "他冷笑道：“你以为这样就能赢吗……？！”说完转身离去。\n***\n夜色深沉。";
        let segs = segment_chapter(
            "c0001",
            text,
            &SegmentOptions {
                chapter_title: "第一章".to_string(),
                include_title: true,
                pause_sentence_ms: 350,
                pause_speaker_switch_ms: 480,
                pause_paragraph_ms: 750,
                pause_scene_break_ms: 1500,
                ..Default::default()
            },
        );
        assert_eq!(segs.len(), 6);
        assert_eq!(segs[0].seg_type, SegmentType::Title);
        assert_eq!(segs[1].raw_text, "他冷笑道：");
        assert_eq!(segs[1].pause_after_ms, (480.0 * 0.65) as i32);
        assert_eq!(segs[2].seg_type, SegmentType::Dialogue);
        assert_eq!(segs[2].raw_text, "“你以为这样就能赢吗……？！”");
        assert_eq!(segs[4].seg_type, SegmentType::SceneBreak);
        assert_eq!(segs[4].pause_after_ms, 1500);
    }
}

//! IR → Fish Audio 语法渲染器（按模型特性输出与降级、情绪延续、连续短旁白合并与发音词典子集匹配）。

use novelvoice_domain::{DictEntry, Segment, SegmentType, VoiceAssignment};
use novelvoice_infra::ResourceCatalog;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::OnceLock;

const OUTER_QUOTES_PAIRS: &[(&str, &str)] = &[("“", "”"), ("「", "」"), ("『", "』"), ("\"", "\"")];

fn speakable_char_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\u{4e00}-\u{9fff}A-Za-z0-9]").unwrap())
}

fn strip_tags_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[[^\]]*\]|</?[a-zA-Z_-]+>").unwrap())
}

fn para_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"-(p\d+)-").unwrap())
}

fn strong_end_punct_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[。！？!?…；;][”’」』》）\]】]*$").unwrap())
}

pub fn extract_paragraph_key(segment_id: &str) -> Option<String> {
    para_key_re()
        .captures(segment_id)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InlineDictItem {
    pub key: String,
    pub value: String,
    #[serde(rename = "type")]
    pub entry_type: String,
    pub case_sensitive: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RenderedPayload {
    pub text: String,
    pub utf8_bytes: usize,
    pub inline_dict_items: Vec<InlineDictItem>,
    pub dict_hash: String,
    pub is_speakable: bool,
}

pub fn strip_outer_quotes(text: &str) -> String {
    let s = text.trim();
    for &(left, right) in OUTER_QUOTES_PAIRS {
        if let Some(rest) = s.strip_prefix(left).and_then(|r| r.strip_suffix(right)) {
            let inner = rest.trim();
            if !inner.is_empty() {
                return inner.to_string();
            }
        }
    }
    s.to_string()
}

pub fn is_speakable_text(text: &str) -> bool {
    let no_tags = strip_tags_re().replace_all(text, "");
    speakable_char_re().is_match(&no_tags)
}

fn downgrade_scoped_tags(text: &str) -> String {
    const TAGS: &[(&str, &str)] = &[
        ("whisper", "[whispering]"),
        ("emphasis", "[emphasis]"),
        ("soft", "[soft tone]"),
        ("fast", "[in a hurry tone]"),
        ("slow", "[calm]"),
        ("stress", "[emphasis]"),
        ("forceful", "[confident]"),
    ];
    let mut out = text.to_string();
    for &(tag, prefix) in TAGS {
        let pat = format!(r"<{tag}>(.*?)</{tag}>");
        if let Ok(rx) = RegexBuilder::new(&pat)
            .case_insensitive(true)
            .dot_matches_new_line(true)
            .build()
        {
            out = rx
                .replace_all(&out, |caps: &regex::Captures<'_>| {
                    let inner = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                    format!("{prefix} {inner}").trim().to_string()
                })
                .into_owned();
        }
    }
    out
}

pub fn match_pronunciation_dict(
    text: &str,
    entries: &[DictEntry],
) -> (Vec<InlineDictItem>, String) {
    let mut matched: Vec<InlineDictItem> = entries
        .iter()
        .filter(|e| !e.key_text.is_empty() && text.contains(&e.key_text))
        .map(|e| InlineDictItem {
            key: e.key_text.clone(),
            value: e.value_text.clone(),
            entry_type: e.entry_type.clone(),
            case_sensitive: false,
        })
        .collect();
    if matched.is_empty() {
        return (Vec::new(), String::new());
    }
    matched.sort_by(|a, b| a.key.cmp(&b.key));
    matched.truncate(5000);
    let json_bytes = serde_json::to_vec(&matched).unwrap_or_default();
    let hash = hex::encode(Sha256::digest(&json_bytes));
    (matched, hash[..16].to_string())
}

pub fn compute_scene_carry_emotions(
    segments: &[Segment],
    catalog: &ResourceCatalog,
    max_neutral_span: usize,
) -> HashMap<String, String> {
    let valid_emotions = catalog.emotions();
    let mut carry = HashMap::new();
    let mut active_emotion = String::new();
    let mut neutral_run = 0usize;

    for seg in segments {
        if matches!(seg.seg_type, SegmentType::SceneBreak | SegmentType::Title) {
            active_emotion.clear();
            neutral_run = 0;
            continue;
        }
        let em = seg.emotion.trim().to_ascii_lowercase();
        let has_dir = !seg.direction.trim().is_empty();

        if valid_emotions.contains(&em) {
            if matches!(em.as_str(), "calm" | "relaxed" | "indifferent") {
                active_emotion.clear();
            } else {
                active_emotion = em;
            }
            neutral_run = 0;
            continue;
        }
        if has_dir {
            neutral_run = 0;
            continue;
        }
        if !active_emotion.is_empty() && neutral_run < max_neutral_span {
            carry.insert(seg.id.clone(), active_emotion.clone());
            neutral_run += 1;
        } else {
            active_emotion.clear();
            neutral_run = 0;
        }
    }

    carry
}

#[allow(clippy::too_many_arguments)]
pub fn render_segment_for_fish(
    segment: &Segment,
    fish_model: &str,
    catalog: &ResourceCatalog,
    voice_assignment: Option<&VoiceAssignment>,
    dict_entries: &[DictEntry],
    strip_dialogue_quotes: bool,
    max_tags: usize,
    carry_emotion: &str,
) -> RenderedPayload {
    if segment.seg_type == SegmentType::SceneBreak {
        return RenderedPayload::default();
    }

    let mut body = if segment.annotated_text.trim().is_empty() {
        segment.raw_text.trim().to_string()
    } else {
        segment.annotated_text.trim().to_string()
    };
    if strip_dialogue_quotes && segment.seg_type == SegmentType::Dialogue {
        body = strip_outer_quotes(&body);
    }
    if !is_speakable_text(&body) {
        return RenderedPayload::default();
    }

    let supports_scoped = catalog
        .get_fish_model_info(fish_model)
        .and_then(|v| v.get("supports_scoped_tags").and_then(|b| b.as_bool()))
        .unwrap_or(true);
    if !supports_scoped {
        body = downgrade_scoped_tags(&body);
    }

    let valid_sfx = catalog.sfx();
    let valid_emotions = catalog.emotions();
    let mut prefix_tags: Vec<String> = Vec::new();

    if !segment.sfx_before.is_empty() && valid_sfx.contains(&segment.sfx_before) {
        prefix_tags.push(format!("[{}]", segment.sfx_before));
    }

    let mut direction_parts: Vec<String> = Vec::new();
    if let Some(va) = voice_assignment {
        let dd = va.default_direction.trim();
        if !dd.is_empty() {
            direction_parts.push(dd.to_string());
        }
    }
    if !segment.direction.trim().is_empty() {
        direction_parts.push(segment.direction.trim().to_string());
    }

    let eff_emotion = segment.emotion.trim().to_ascii_lowercase();
    let eff_emotion = if valid_emotions.contains(&eff_emotion) {
        eff_emotion
    } else {
        String::new()
    };
    let fallback_carry = carry_emotion.trim().to_ascii_lowercase();
    let fallback_carry = if valid_emotions.contains(&fallback_carry) {
        fallback_carry
    } else {
        String::new()
    };

    if !direction_parts.is_empty() {
        let combined = direction_parts
            .join("，")
            .replace(['[', ']'], "");
        prefix_tags.push(format!("[{combined}]"));
    } else if !eff_emotion.is_empty() {
        prefix_tags.push(format!("[{eff_emotion}]"));
    } else if !fallback_carry.is_empty() {
        prefix_tags.push(format!("[{fallback_carry}]"));
    }

    prefix_tags.truncate(max_tags);
    let rendered = if prefix_tags.is_empty() {
        body
    } else {
        format!("{} {body}", prefix_tags.join(" ")).trim().to_string()
    };

    let mut all_dict = dict_entries.to_vec();
    for poly in &segment.polyphones {
        if !poly.word.is_empty() && !poly.pinyin.is_empty() {
            all_dict.push(DictEntry {
                id: None,
                key_text: poly.word.clone(),
                entry_type: "phoneme".to_string(),
                value_text: poly.pinyin.clone(),
                note: String::new(),
            });
        }
    }

    let (inline_dict_items, dict_hash) = match_pronunciation_dict(&rendered, &all_dict);
    let utf8_bytes = rendered.len();
    RenderedPayload {
        text: rendered,
        utf8_bytes,
        inline_dict_items,
        dict_hash,
        is_speakable: true,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_merged_segments_for_fish(
    segments: &[Segment],
    fish_model: &str,
    catalog: &ResourceCatalog,
    voice_assignment: Option<&VoiceAssignment>,
    dict_entries: &[DictEntry],
    strip_dialogue_quotes: bool,
    max_tags: usize,
    carry_emotions: &HashMap<String, String>,
) -> RenderedPayload {
    if segments.is_empty() {
        return RenderedPayload::default();
    }
    if segments.len() == 1 {
        let seg = &segments[0];
        let carry = carry_emotions.get(&seg.id).map(String::as_str).unwrap_or("");
        return render_segment_for_fish(
            seg,
            fish_model,
            catalog,
            voice_assignment,
            dict_entries,
            strip_dialogue_quotes,
            max_tags,
            carry,
        );
    }

    let supports_scoped = catalog
        .get_fish_model_info(fish_model)
        .and_then(|v| v.get("supports_scoped_tags").and_then(|b| b.as_bool()))
        .unwrap_or(true);
    let default_dir = voice_assignment
        .map(|va| va.default_direction.trim())
        .unwrap_or("");
    let valid_sfx = catalog.sfx();
    let valid_emotions = catalog.emotions();

    let mut pieces: Vec<String> = Vec::new();
    let mut prev_cue = String::new();
    let mut all_dict = dict_entries.to_vec();

    for (idx, seg) in segments.iter().enumerate() {
        let mut body = if seg.annotated_text.trim().is_empty() {
            seg.raw_text.trim().to_string()
        } else {
            seg.annotated_text.trim().to_string()
        };
        if strip_dialogue_quotes && seg.seg_type == SegmentType::Dialogue {
            body = strip_outer_quotes(&body);
        }
        if !is_speakable_text(&body) {
            continue;
        }
        if !supports_scoped {
            body = downgrade_scoped_tags(&body);
        }

        for poly in &seg.polyphones {
            if !poly.word.is_empty() && !poly.pinyin.is_empty() {
                all_dict.push(DictEntry {
                    id: None,
                    key_text: poly.word.clone(),
                    entry_type: "phoneme".to_string(),
                    value_text: poly.pinyin.clone(),
                    note: String::new(),
                });
            }
        }

        let mut seg_tags: Vec<String> = Vec::new();
        if !seg.sfx_before.is_empty() && valid_sfx.contains(&seg.sfx_before) {
            seg_tags.push(format!("[{}]", seg.sfx_before));
        }

        let seg_dir = seg.direction.trim();
        let seg_em = seg.emotion.trim().to_ascii_lowercase();
        let seg_em = if valid_emotions.contains(&seg_em) {
            seg_em
        } else {
            String::new()
        };
        let carry_em = carry_emotions
            .get(&seg.id)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| valid_emotions.contains(s))
            .unwrap_or_default();

        let mut dir_parts: Vec<&str> = Vec::new();
        if idx == 0 && !default_dir.is_empty() {
            dir_parts.push(default_dir);
        }
        if !seg_dir.is_empty() {
            dir_parts.push(seg_dir);
        }

        let cue = if !dir_parts.is_empty() {
            dir_parts.join("，").replace(['[', ']'], "")
        } else if !seg_em.is_empty() {
            seg_em
        } else if idx == 0 && !carry_em.is_empty() {
            carry_em
        } else {
            String::new()
        };

        if !cue.is_empty() && cue != prev_cue {
            seg_tags.push(format!("[{cue}]"));
            prev_cue = cue;
        }

        seg_tags.truncate(max_tags);
        let seg_text = if seg_tags.is_empty() {
            body
        } else {
            format!("{} {body}", seg_tags.join(" ")).trim().to_string()
        };

        if !pieces.is_empty() {
            let prev_seg = &segments[idx - 1];
            let prev_pk = extract_paragraph_key(&prev_seg.id);
            let cur_pk = extract_paragraph_key(&seg.id);
            let cross_para =
                (prev_pk.is_some() && cur_pk.is_some() && prev_pk != cur_pk)
                    || prev_seg.pause_after_ms >= 500;
            if cross_para {
                pieces.push("\n[long-break]\n".to_string());
            } else if strong_end_punct_re().is_match(prev_seg.raw_text.trim()) {
                pieces.push(" [break] ".to_string());
            }
        }
        pieces.push(seg_text);
    }

    if pieces.is_empty() {
        return RenderedPayload::default();
    }

    let rendered = pieces.concat().trim().to_string();
    let (inline_dict_items, dict_hash) = match_pronunciation_dict(&rendered, &all_dict);
    let utf8_bytes = rendered.len();
    RenderedPayload {
        text: rendered,
        utf8_bytes,
        inline_dict_items,
        dict_hash,
        is_speakable: true,
    }
}

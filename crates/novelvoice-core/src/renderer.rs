//! IR → Fish Audio 语法渲染器（按模型特性输出与降级、情绪延续、连续短旁白合并与发音词典子集匹配）。

use novelvoice_domain::{DictEntry, FishSettings, Segment, SegmentType, VoiceAssignment};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VocalIntensity {
    #[default]
    Normal,
    Scream,
    Groan,
    Whisper,
}

impl VocalIntensity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "",
            Self::Scream => "scream",
            Self::Groan => "groan",
            Self::Whisper => "whisper",
        }
    }

    pub fn is_expressive_vocalization(self) -> bool {
        matches!(self, Self::Scream | Self::Groan)
    }

    pub fn merge_priority(self, other: Self) -> Self {
        let rank = |v: Self| match v {
            Self::Normal => 0,
            Self::Whisper => 1,
            Self::Groan => 2,
            Self::Scream => 3,
        };
        if rank(other) > rank(self) { other } else { self }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectiveTtsParams {
    pub model_id: String,
    pub speed: f64,
    pub volume_db: f64,
    pub temperature: f64,
    pub top_p: f64,
    pub normalize: bool,
    pub latency: String,
    pub vocal_intensity: VocalIntensity,
    pub boosted: bool,
    pub routed_to_drama: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RenderedPayload {
    pub text: String,
    pub utf8_bytes: usize,
    pub inline_dict_items: Vec<InlineDictItem>,
    pub dict_hash: String,
    pub is_speakable: bool,
    #[serde(default)]
    pub vocal_intensity: String,
    #[serde(default)]
    pub effective_model: String,
    #[serde(default)]
    pub effective_temperature: Option<f64>,
    #[serde(default)]
    pub effective_speed: Option<f64>,
    #[serde(default)]
    pub effective_normalize: Option<bool>,
}

/// 综合显式 `vocal_intensity` 与上下文标签/指令，推断片段的发声动态类型。
pub fn infer_vocal_intensity(segment: &Segment) -> VocalIntensity {
    match segment.vocal_intensity.trim().to_ascii_lowercase().as_str() {
        "scream" | "screaming" | "shout" | "shouting" => return VocalIntensity::Scream,
        "groan" | "groaning" | "moan" | "moaning" | "pant" | "panting" | "sob" | "sobbing" => {
            return VocalIntensity::Groan;
        }
        "whisper" | "whispering" => return VocalIntensity::Whisper,
        _ => {}
    }

    let sfx = segment.sfx_before.trim().to_ascii_lowercase();
    let em = segment.emotion.trim().to_ascii_lowercase();
    let dir = segment.direction.trim();
    let annot_lower = segment.annotated_text.to_ascii_lowercase();
    let script_lower = segment.tts_script.to_ascii_lowercase();

    let is_scream = matches!(sfx.as_str(), "screaming" | "shouting")
        || em == "hysterical"
        || annot_lower.contains("[screaming]")
        || annot_lower.contains("[shouting]")
        || script_lower.contains("[screaming")
        || script_lower.contains("[shouting")
        || ["惨叫", "尖叫", "嘶吼", "怒吼", "惊叫", "痛呼", "嚎叫", "破音", "歇斯底里", "咆哮"]
            .iter()
            .any(|kw| dir.contains(kw));
    if is_scream {
        return VocalIntensity::Scream;
    }

    let is_groan = matches!(
        sfx.as_str(),
        "groaning"
            | "moaning"
            | "panting"
            | "sobbing"
            | "crying loudly"
            | "whimpering"
            | "wailing"
            | "choking"
    ) || [
        "[groaning",
        "[moaning",
        "[panting",
        "[sobbing",
        "[crying loudly",
        "[whimpering",
        "[wailing",
    ]
    .iter()
    .any(|tag| annot_lower.contains(tag) || script_lower.contains(tag))
        || ["呻吟", "痛吟", "低吟", "喘息", "气喘", "抽泣", "呜咽", "闷哼", "哭嚎", "痛哼"]
            .iter()
            .any(|kw| dir.contains(kw));
    if is_groan {
        return VocalIntensity::Groan;
    }

    let is_whisper = annot_lower.contains("<whisper>")
        || annot_lower.contains("[whispering]")
        || ["耳语", "气声", "极轻声", "贴耳"].iter().any(|kw| dir.contains(kw));
    if is_whisper {
        return VocalIntensity::Whisper;
    }

    VocalIntensity::Normal
}

/// 判断是否为极短叫喊/呻吟前导片段（如「啊！」「呃……」），适合与同角色下一句台词合并合成以获得上下文爆发力。
pub fn is_short_vocalization_lead(segment: &Segment) -> bool {
    if segment.seg_type != SegmentType::Dialogue {
        return false;
    }
    let intensity = infer_vocal_intensity(segment);
    if !intensity.is_expressive_vocalization() {
        return false;
    }
    let plain = strip_tags_re().replace_all(&segment.raw_text, "");
    let speakable_count = plain
        .chars()
        .filter(|c| {
            ('\u{4e00}'..='\u{9fff}').contains(c) || c.is_ascii_alphanumeric()
        })
        .count();
    speakable_count > 0 && speakable_count <= 6
}

/// 解析片段（或合句组）实际生效的 Fish Audio 模型与推理参数。
pub fn resolve_tts_params_for_segments(
    segments: &[Segment],
    base_model: &str,
    base_speed: f64,
    base_volume_db: f64,
    fish_cfg: &FishSettings,
    catalog: &ResourceCatalog,
) -> EffectiveTtsParams {
    let mut intensity = VocalIntensity::Normal;
    for seg in segments {
        intensity = intensity.merge_priority(infer_vocal_intensity(seg));
    }

    let mut model_id = if base_model.trim().is_empty() {
        fish_cfg.model.clone()
    } else {
        base_model.trim().to_string()
    };
    let mut speed = base_speed.clamp(0.5, 2.0);
    let mut temperature = fish_cfg.temperature.clamp(0.1, 1.0);
    let mut top_p = fish_cfg.top_p.clamp(0.1, 1.0);
    let mut normalize = fish_cfg.normalize;
    let mut boosted = false;
    let mut routed_to_drama = false;

    if fish_cfg.expressive_vocalization_boost && intensity.is_expressive_vocalization() {
        boosted = true;
        normalize = false;
        match intensity {
            VocalIntensity::Scream => {
                temperature = temperature.max(0.90).min(0.95);
                top_p = top_p.max(0.88).min(0.95);
                speed = (base_speed * 1.03).clamp(0.5, 2.0);
            }
            VocalIntensity::Groan => {
                temperature = temperature.max(0.88).min(0.95);
                top_p = top_p.max(0.88).min(0.95);
                speed = (base_speed * 0.88).clamp(0.5, 2.0);
            }
            _ => {}
        }
    }

    if fish_cfg.route_vocalization_to_drama
        && intensity.is_expressive_vocalization()
        && model_id != "drama-3"
        && catalog.valid_fish_model_ids().contains("drama-3")
    {
        model_id = "drama-3".to_string();
        routed_to_drama = true;
    }

    let mut volume_db = base_volume_db;
    if !catalog.fish_model_supports_custom_prosody(&model_id) {
        speed = 1.0;
        volume_db = 0.0;
    }

    let latency = catalog
        .get_fish_model_info(&model_id)
        .and_then(|info| {
            info.get("allowed_latencies")
                .and_then(|arr| arr.as_array())
                .and_then(|arr| {
                    if arr
                        .iter()
                        .any(|v| v.as_str() == Some(fish_cfg.latency.as_str()))
                    {
                        Some(fish_cfg.latency.clone())
                    } else {
                        None
                    }
                })
        })
        .unwrap_or_else(|| "normal".to_string());

    EffectiveTtsParams {
        model_id,
        speed,
        volume_db,
        temperature,
        top_p,
        normalize,
        latency,
        vocal_intensity: intensity,
        boosted,
        routed_to_drama,
    }
}

/// 当未显式提供 `tts_script`、但原文是纯单字/机械叠字叫喊或呻吟（如「啊！」「啊啊啊啊！」「呃……唔……」「呜呜呜」）时，
/// 在渲染阶段提供自动呼吸与拖音展开兜底，避免老章节也退化为干读单字。
fn enhance_bare_vocalization_body(body: &str, intensity: VocalIntensity) -> String {
    if !intensity.is_expressive_vocalization() || body.contains('[') || body.contains('<') {
        return body.to_string();
    }
    const VOCAL_CHARS: &[char] = &[
        '啊', '呀', '哇', '呃', '唔', '呜', '嗯', '哈', '嘶', '噢', '喔', '呵', '哼', '唉', '哎',
        '嗷', '吼', '呜',
    ];
    let mut han_chars: Vec<char> = Vec::new();
    for ch in body.chars() {
        if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            if !VOCAL_CHARS.contains(&ch) {
                return body.to_string();
            }
            han_chars.push(ch);
        } else if ch.is_ascii_alphanumeric() {
            return body.to_string();
        }
    }
    if han_chars.is_empty() || han_chars.len() > 12 {
        return body.to_string();
    }

    let first = han_chars[0];
    let all_same = han_chars.iter().all(|&c| c == first);
    match intensity {
        VocalIntensity::Scream => {
            if han_chars.len() == 1 {
                format!("{first}——！")
            } else if all_same && han_chars.len() >= 3 {
                format!("{first}——！[gasping] 呃{first}——！")
            } else if all_same {
                format!("{first}——！[gasping] {first}——！")
            } else {
                let last = *han_chars.last().unwrap_or(&first);
                format!("{first}——！[gasping] {last}——！")
            }
        }
        VocalIntensity::Groan => {
            if first == '呜' {
                "[sobbing] 呜……[gasping] 呜呜……".to_string()
            } else if han_chars.len() == 1 {
                format!("{first}……[panting] {first}……")
            } else if all_same {
                format!("{first}……[panting] {first}……唔……")
            } else {
                let second = han_chars[1];
                format!("{first}……[panting] {second}……")
            }
        }
        _ => body.to_string(),
    }
}

fn select_segment_body(
    segment: &Segment,
    strip_dialogue_quotes: bool,
    intensity: VocalIntensity,
) -> String {
    let uses_tts_script = !segment.tts_script.trim().is_empty();
    let mut body = if uses_tts_script {
        segment.tts_script.trim().to_string()
    } else if segment.annotated_text.trim().is_empty() {
        segment.raw_text.trim().to_string()
    } else {
        segment.annotated_text.trim().to_string()
    };
    if strip_dialogue_quotes && segment.seg_type == SegmentType::Dialogue {
        body = strip_outer_quotes(&body);
    }
    if !uses_tts_script {
        body = enhance_bare_vocalization_body(&body, intensity);
    }
    body
}

fn body_starts_with_tag(body: &str, tag: &str) -> bool {
    let lower = body.trim_start().to_ascii_lowercase();
    let prefix = format!("[{}]", tag.trim().to_ascii_lowercase());
    let prefix_loose = format!("[{}", tag.trim().to_ascii_lowercase());
    lower.starts_with(&prefix) || lower.starts_with(&prefix_loose)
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

fn downgraded_scoped_tag_regexes() -> &'static [(&'static str, Regex)] {
    static RES: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    RES.get_or_init(|| {
        const TAGS: &[(&str, &str)] = &[
            ("whisper", "[whispering]"),
            ("emphasis", "[emphasis]"),
            ("soft", "[soft tone]"),
            ("fast", "[in a hurry tone]"),
            ("slow", "[calm]"),
            ("stress", "[emphasis]"),
            ("forceful", "[confident]"),
        ];
        TAGS.iter()
            .filter_map(|&(tag, prefix)| {
                let pat = format!(r"<{tag}>(.*?)</{tag}>");
                RegexBuilder::new(&pat)
                    .case_insensitive(true)
                    .dot_matches_new_line(true)
                    .build()
                    .ok()
                    .map(|rx| (prefix, rx))
            })
            .collect()
    })
}

fn downgrade_scoped_tags(text: &str) -> String {
    let mut out = text.to_string();
    for (prefix, rx) in downgraded_scoped_tag_regexes() {
        out = rx
            .replace_all(&out, |caps: &regex::Captures<'_>| {
                let inner = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                format!("{prefix} {inner}").trim().to_string()
            })
            .into_owned();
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

    let intensity = infer_vocal_intensity(segment);
    let mut body = select_segment_body(segment, strip_dialogue_quotes, intensity);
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

    if !segment.sfx_before.is_empty()
        && valid_sfx.contains(&segment.sfx_before)
        && !body_starts_with_tag(&body, &segment.sfx_before)
    {
        prefix_tags.push(format!("[{}]", segment.sfx_before));
    }

    // 强发声（叫喊/呻吟/耳语）时临时跳过角色常态 default_direction，避免「沉稳/温柔」滤镜压平爆发力或低吟感
    let skip_default_dir = intensity != VocalIntensity::Normal;
    let mut direction_parts: Vec<String> = Vec::new();
    if !skip_default_dir
        && let Some(va) = voice_assignment {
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
        if !body_starts_with_tag(&body, &combined) {
            prefix_tags.push(format!("[{combined}]"));
        }
    } else if !eff_emotion.is_empty() {
        if !body_starts_with_tag(&body, &eff_emotion) {
            prefix_tags.push(format!("[{eff_emotion}]"));
        }
    } else if !fallback_carry.is_empty() && !intensity.is_expressive_vocalization() {
        prefix_tags.push(format!("[{fallback_carry}]"));
    }

    // 若属于叫喊/呻吟且前缀与正文均未包含明确的声学动作标签，补一条兜底动作标签
    if intensity == VocalIntensity::Scream
        && prefix_tags.is_empty()
        && !body.trim_start().starts_with('[')
    {
        prefix_tags.push("[screaming]".to_string());
    } else if intensity == VocalIntensity::Groan
        && prefix_tags.is_empty()
        && !body.trim_start().starts_with('[')
    {
        prefix_tags.push("[groaning]".to_string());
    }

    let eff_max_tags = if intensity.is_expressive_vocalization() {
        max_tags.max(3)
    } else {
        max_tags
    };
    prefix_tags.truncate(eff_max_tags);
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
        vocal_intensity: intensity.as_str().to_string(),
        effective_model: fish_model.to_string(),
        effective_temperature: None,
        effective_speed: None,
        effective_normalize: None,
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
    let mut group_intensity = VocalIntensity::Normal;

    for (idx, seg) in segments.iter().enumerate() {
        let seg_intensity = infer_vocal_intensity(seg);
        group_intensity = group_intensity.merge_priority(seg_intensity);
        let mut body = select_segment_body(seg, strip_dialogue_quotes, seg_intensity);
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
        if !seg.sfx_before.is_empty()
            && valid_sfx.contains(&seg.sfx_before)
            && !body_starts_with_tag(&body, &seg.sfx_before)
        {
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

        let skip_default_dir = seg_intensity != VocalIntensity::Normal;
        let mut dir_parts: Vec<&str> = Vec::new();
        if idx == 0 && !skip_default_dir && !default_dir.is_empty() {
            dir_parts.push(default_dir);
        }
        if !seg_dir.is_empty() {
            dir_parts.push(seg_dir);
        }

        let cue = if !dir_parts.is_empty() {
            dir_parts.join("，").replace(['[', ']'], "")
        } else if !seg_em.is_empty() {
            seg_em
        } else if idx == 0 && !carry_em.is_empty() && !seg_intensity.is_expressive_vocalization() {
            carry_em
        } else {
            String::new()
        };

        if !cue.is_empty() && cue != prev_cue && !body_starts_with_tag(&body, &cue) {
            seg_tags.push(format!("[{cue}]"));
            prev_cue = cue;
        }

        let eff_max_tags = if seg_intensity.is_expressive_vocalization() {
            max_tags.max(3)
        } else {
            max_tags
        };
        seg_tags.truncate(eff_max_tags);
        let seg_text = if seg_tags.is_empty() {
            body
        } else {
            format!("{} {body}", seg_tags.join(" ")).trim().to_string()
        };

        if !pieces.is_empty() {
            let prev_seg = &segments[idx - 1];
            let prev_pause = prev_seg.pause_after_ms;
            if is_short_vocalization_lead(prev_seg) && prev_pause < 350 {
                pieces.push(" ".to_string());
            } else if prev_pause >= 500 {
                pieces.push("\n[long-break]\n".to_string());
            } else if prev_pause >= 220 {
                pieces.push(" [break] ".to_string());
            } else {
                pieces.push(" ".to_string());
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
        vocal_intensity: group_intensity.as_str().to_string(),
        effective_model: fish_model.to_string(),
        effective_temperature: None,
        effective_speed: None,
        effective_normalize: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use novelvoice_infra::PortablePaths;
    use std::path::PathBuf;

    fn load_catalog() -> ResourceCatalog {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let paths = PortablePaths::resolve(Some(&root), Some(&root.join("data")));
        ResourceCatalog::load(paths).unwrap()
    }

    #[test]
    fn vocalization_renders_tts_script_skips_calm_default_direction_and_expands_bare_repeats() {
        let cat = load_catalog();
        let va = VoiceAssignment {
            character_id: "c1".to_string(),
            reference_id: "ref_1".to_string(),
            default_direction: "沉稳温和".to_string(),
            speed: 1.0,
            ..Default::default()
        };

        // 1. 显式 tts_script 优先，且跳过角色「沉稳温和」默认指令，不重复叠 [screaming]
        let seg_script = Segment {
            id: "c1-p001-s01".to_string(),
            seg_type: SegmentType::Dialogue,
            raw_text: "“啊啊啊！”".to_string(),
            annotated_text: "“啊啊啊！”".to_string(),
            tts_script: "[screaming] 啊——！[gasping] 呃啊——！".to_string(),
            vocal_intensity: "scream".to_string(),
            sfx_before: "screaming".to_string(),
            direction: "撕心裂肺惨叫".to_string(),
            ..Default::default()
        };
        let rendered = render_segment_for_fish(&seg_script, "s3-pro-free", &cat, Some(&va), &[], true, 3, "");
        assert!(!rendered.text.contains("沉稳温和"));
        assert!(rendered.text.contains("[撕心裂肺惨叫]"));
        assert!(rendered.text.contains("[screaming] 啊——！[gasping] 呃啊——！"));
        assert_eq!(rendered.vocal_intensity, "scream");

        // 2. 老章节无 tts_script 时，纯叠字惨叫自动展开为带吸气的两段爆发，而有语义台词绝不改字
        let seg_bare = Segment {
            id: "c1-p001-s02".to_string(),
            seg_type: SegmentType::Dialogue,
            raw_text: "“啊啊啊啊！”".to_string(),
            annotated_text: "“啊啊啊啊！”".to_string(),
            sfx_before: "screaming".to_string(),
            ..Default::default()
        };
        let rendered_bare = render_segment_for_fish(&seg_bare, "s3-pro-free", &cat, Some(&va), &[], true, 3, "");
        assert!(rendered_bare.text.contains("[gasping]"));
        assert!(!rendered_bare.text.contains("沉稳温和"));

        let seg_semantic = Segment {
            id: "c1-p001-s03".to_string(),
            seg_type: SegmentType::Dialogue,
            raw_text: "“救命啊！”".to_string(),
            annotated_text: "“救命啊！”".to_string(),
            vocal_intensity: "scream".to_string(),
            ..Default::default()
        };
        let rendered_sem = render_segment_for_fish(&seg_semantic, "s3-pro-free", &cat, Some(&va), &[], true, 3, "");
        assert!(rendered_sem.text.contains("救命啊！"));
    }

    #[test]
    fn dynamic_tts_params_boost_expressive_vocalizations_and_opt_in_drama_routing() {
        let cat = load_catalog();
        let mut cfg = FishSettings::default();
        let groan_seg = Segment {
            id: "c1-p002-s01".to_string(),
            seg_type: SegmentType::Dialogue,
            raw_text: "“呃……唔……”".to_string(),
            vocal_intensity: "groan".to_string(),
            ..Default::default()
        };
        assert!(is_short_vocalization_lead(&groan_seg));

        // 默认不静默切付费 drama-3，开启温度提升 + normalize=false；免费模型不支持自定义 prosody，语速与音量归一化为默认值
        let p_default = resolve_tts_params_for_segments(
            std::slice::from_ref(&groan_seg),
            "s3-pro-free",
            1.15,
            2.0,
            &cfg,
            &cat,
        );
        assert_eq!(p_default.model_id, "s3-pro-free");
        assert!(!p_default.routed_to_drama);
        assert!(p_default.boosted);
        assert!(p_default.temperature >= 0.88);
        assert!(!p_default.normalize);
        assert!((p_default.speed - 1.0).abs() < 1e-6);
        assert!((p_default.volume_db - 0.0).abs() < 1e-6);

        // 付费模型（如 s3-pro）保留自定义语速/音量及呻吟减速增强
        let p_paid = resolve_tts_params_for_segments(
            std::slice::from_ref(&groan_seg),
            "s3-pro",
            1.0,
            2.0,
            &cfg,
            &cat,
        );
        assert_eq!(p_paid.model_id, "s3-pro");
        assert!(p_paid.speed < 0.95);
        assert!((p_paid.volume_db - 2.0).abs() < 1e-6);

        // 用户主动开启按需路由后切至 drama-3，同时保留减速增强
        cfg.route_vocalization_to_drama = true;
        let p_drama = resolve_tts_params_for_segments(
            std::slice::from_ref(&groan_seg),
            "s3-pro-free",
            1.0,
            0.0,
            &cfg,
            &cat,
        );
        assert_eq!(p_drama.model_id, "drama-3");
        assert!(p_drama.routed_to_drama);
        assert!(p_drama.speed < 0.95);
    }
}
